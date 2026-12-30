//! In-memory admission fence. Server shutdown never changes saved intent.
use std::cell::RefCell;
use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::{Body, HttpBody};
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use uuid::Uuid;

pub(super) const DRAINING_HEADER: &str = "trk-draining";

pub(super) const IDENTITY: &str = "/api/v1/server";
pub(super) const STOP: &str = "/api/v1/server/stop";
pub(super) const FORCE: &str = "/api/v1/server/stop/force";
pub(super) const CONTINUATION_HEADER: &str = "Trk-Continuation";
pub(crate) const CONTINUATION_ENV: &str = "_TRK_SERVER_CONTINUATION";

struct LauncherScope {
    drain: Drain,
    continuation: Option<Continuation>,
}

thread_local! {
    static LAUNCHER_SCOPE: RefCell<Option<LauncherScope>> = const { RefCell::new(None) };
}

pub(crate) fn launcher_continuation(command: &mut Command) {
    LAUNCHER_SCOPE.with_borrow_mut(|scope| {
        if let Some(scope) = scope {
            let child = scope
                .continuation
                .get_or_insert_with(|| scope.drain.continuation());
            command.env(CONTINUATION_ENV, child.token.to_string());
        }
    });
}

#[derive(Clone)]
pub(crate) struct Drain(Arc<StateInner>);

struct StateInner {
    stopping: watch::Sender<bool>,
    interrupt: Arc<AtomicUsize>,
    requests: AtomicUsize,
    jobs: AtomicUsize,
    worker: Mutex<Option<String>>,
    gates: Mutex<Option<Vec<String>>>,
    gate_reservation: tokio::sync::Mutex<()>,
    continuations: Mutex<HashMap<Uuid, watch::Receiver<bool>>>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Progress {
    pub pid: u32,
    pub force: bool,
    pub requests: usize,
    pub jobs: usize,
    pub worker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gates: Option<Vec<String>>,
}

impl std::fmt::Display for Progress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(gates) = &self.gates {
            write!(f, "{} active gate(s)", gates.len())?;
            for (i, gate) in gates.iter().enumerate() {
                write!(f, "{}{gate}", if i == 0 { ": " } else { ", " })?;
            }
        } else {
            f.write_str("active gates unavailable")?;
        }
        write!(
            f,
            "; {} request(s), {} store job(s)",
            self.requests, self.jobs
        )?;
        if let Some(worker) = &self.worker {
            write!(f, "; worker {worker} (admission)")?;
        }
        Ok(())
    }
}

impl Drain {
    pub(super) fn new() -> Self {
        Self(Arc::new(StateInner {
            stopping: watch::Sender::new(false),
            interrupt: Arc::default(),
            requests: AtomicUsize::new(0),
            jobs: AtomicUsize::new(0),
            worker: Mutex::new(None),
            gates: Mutex::new(Some(Vec::new())),
            gate_reservation: tokio::sync::Mutex::new(()),
            continuations: Mutex::new(HashMap::new()),
        }))
    }

    pub(super) fn watch(&self) -> watch::Receiver<bool> {
        self.0.stopping.subscribe()
    }

    pub(crate) fn interrupt(&self) -> Arc<AtomicUsize> {
        self.0.interrupt.clone()
    }

    pub(super) fn stop(&self, force: bool) {
        self.0.stopping.send_if_modified(|stopping| {
            let changed = !std::mem::replace(stopping, true);
            if force {
                self.0
                    .interrupt
                    .store(libc::SIGTERM as usize, Ordering::Relaxed);
            }
            changed
        });
    }

    pub(crate) fn stopping(&self) -> bool {
        *self.0.stopping.borrow()
    }

    /// The scheduler takes this inside its write transaction and holds it
    /// through commit. No wait for SQLite's writer lock holds up the stop ack.
    pub(crate) fn reserve_gate(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.0.gate_reservation.blocking_lock()
    }

    pub(super) async fn wait_for_gate_reservation(&self) {
        drop(self.0.gate_reservation.lock().await);
    }

    pub(super) fn continuation(&self) -> Continuation {
        let token = Uuid::new_v4();
        let (retire, alive) = watch::channel(false);
        self.0
            .continuations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(token, alive);
        Continuation {
            drain: self.clone(),
            token,
            _retire: retire,
        }
    }

    pub(crate) fn with_launcher<T>(&self, run: impl FnOnce() -> T) -> T {
        struct Restore(Option<LauncherScope>);
        impl Drop for Restore {
            fn drop(&mut self) {
                LAUNCHER_SCOPE.replace(self.0.take());
            }
        }
        let _restore = Restore(LAUNCHER_SCOPE.replace(Some(LauncherScope {
            drain: self.clone(),
            continuation: None,
        })));
        run()
    }

    pub(crate) fn launcher_scope_draining() -> bool {
        LAUNCHER_SCOPE
            .with_borrow(|scope| scope.as_ref().is_some_and(|scope| scope.drain.stopping()))
    }

    pub(super) fn active_continuation(
        &self,
        headers: &axum::http::HeaderMap,
    ) -> Option<watch::Receiver<bool>> {
        let token: Uuid = super::auth::single(headers, CONTINUATION_HEADER)
            .ok()??
            .parse()
            .ok()?;
        self.0
            .continuations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&token)
            .cloned()
    }

    fn dependent(&self, req: &Request, browser: bool) -> Option<watch::Receiver<bool>> {
        if browser
            || req.method() != Method::POST
            || !matches!(
                req.uri().path(),
                "/api/v1/tracking/session" | "/api/v1/tracking/read" | "/api/v1/tracking/write"
            )
        {
            return None;
        }
        self.active_continuation(req.headers())
    }

    pub(super) fn admit_worker(&self, name: &str) -> bool {
        let stopping = self.0.stopping.borrow();
        if *stopping {
            return false;
        }
        *self
            .0
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(name.to_owned());
        true
    }

    pub(super) fn worker_finished(&self) {
        *self
            .0
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    pub(super) fn request(&self) -> Work {
        Work::new(self, true)
    }

    pub(super) fn settled(&self, fixture_ended: bool) -> bool {
        self.0.requests.load(Ordering::Relaxed) == 0
            && self.0.jobs.load(Ordering::Relaxed) == 0
            && (fixture_ended
                || self
                    .0
                    .worker
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_none())
    }

    pub(super) fn job(&self) -> Work {
        Work::new(self, false)
    }

    pub(super) fn background_job(&self) -> Option<Work> {
        let stopping = self.0.stopping.borrow();
        (!*stopping).then(|| self.job())
    }

    pub(crate) fn set_gates(&self, gates: Option<Vec<String>>) {
        *self
            .0
            .gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = gates;
    }

    pub(super) fn progress(&self) -> Progress {
        Progress {
            pid: std::process::id(),
            force: self.0.interrupt.load(Ordering::Relaxed) != 0,
            requests: self.0.requests.load(Ordering::Relaxed),
            jobs: self.0.jobs.load(Ordering::Relaxed),
            gates: self
                .0
                .gates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            worker: self
                .0
                .worker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        }
    }
}

/// An already admitted, server-owned task may need its host launcher to make
/// a dependent tracking call. This authorizes intake only, never attribution
/// or a private grant. Retiring the task also cancels incomplete uploads.
pub(super) struct Continuation {
    drain: Drain,
    token: Uuid,
    _retire: watch::Sender<bool>,
}

impl Continuation {
    pub(super) fn token(&self) -> Uuid {
        self.token
    }
}

impl Drop for Continuation {
    fn drop(&mut self) {
        self.drain
            .0
            .continuations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.token);
    }
}

pub(super) struct Work {
    drain: Drain,
    request: bool,
}

impl Work {
    fn new(drain: &Drain, request: bool) -> Self {
        let work = Self {
            drain: drain.clone(),
            request,
        };
        work.counter().fetch_add(1, Ordering::Relaxed);
        work
    }

    pub(super) fn with_launcher<T>(&self, run: impl FnOnce() -> T) -> T {
        self.drain.with_launcher(run)
    }

    fn counter(&self) -> &AtomicUsize {
        if self.request {
            &self.drain.0.requests
        } else {
            &self.drain.0.jobs
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        self.counter().fetch_sub(1, Ordering::Relaxed);
    }
}

pub(super) async fn intake(
    State((drain, browser)): State<(Drain, bool)>,
    req: Request,
    next: Next,
) -> Response {
    if !browser
        && matches!(
            (req.method(), req.uri().path()),
            (&Method::GET, IDENTITY) | (&Method::POST, STOP | FORCE)
        )
    {
        return next.run(req).await;
    }
    let dependent = drain.dependent(&req, browser);
    if drain.stopping() && dependent.is_none() {
        return (StatusCode::SERVICE_UNAVAILABLE, [(DRAINING_HEADER, "1")]).into_response();
    }
    let _work = drain.request();
    let (mut parts, body) = req.into_parts();
    parts.extensions.insert(drain.clone());
    // An incomplete upload has not started application work. Don't let it
    // keep the owner alive, or mistake a truncated upload for a complete one.
    let body = if body.is_end_stream() {
        body
    } else {
        Body::from_stream(stream::unfold(
            Some((
                body.into_data_stream(),
                dependent.unwrap_or_else(|| drain.watch()),
            )),
            |state| async {
                let (mut body, mut shutdown) = state?;
                let item = tokio::select! {
                    biased;
                    _ = shutdown.wait_for(|stop| *stop) => return Some((
                        Err(axum::Error::new(std::io::Error::other("server is shutting down"))), None,
                    )),
                    item = body.next() => item?,
                };
                Some((item, Some((body, shutdown))))
            },
        ))
    };
    next.run(Request::from_parts(parts, body)).await
}
