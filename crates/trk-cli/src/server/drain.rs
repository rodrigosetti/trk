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
pub(crate) const STOP_ANCESTRY_ENV: &str = "_TRK_SERVER_STOP_ANCESTRY";

const GATE_DETAIL_LIMIT: usize = 32;
const GATE_DETAILS_WIRE_BUDGET: usize = 4096;

struct LauncherScope {
    drain: Drain,
    continuation: Option<Continuation>,
}

thread_local! {
    static LAUNCHER_SCOPE: RefCell<Option<LauncherScope>> = const { RefCell::new(None) };
}

fn scoped_continuation<T>(use_token: impl FnOnce(&Continuation) -> T) -> Option<T> {
    LAUNCHER_SCOPE.with_borrow_mut(|scope| {
        let scope = scope.as_mut()?;
        Some(use_token(
            scope
                .continuation
                .get_or_insert_with(|| scope.drain.continuation()),
        ))
    })
}

pub(crate) fn launcher_continuation(command: &mut Command) {
    let _ = scoped_continuation(|child| child.configure(command));
}

pub(crate) fn stop_ancestry() -> Option<Uuid> {
    scoped_continuation(|child| child.stop_guard)
        .or_else(|| std::env::var(STOP_ANCESTRY_ENV).ok()?.parse().ok())
}

#[derive(Clone)]
pub(crate) struct Drain(Arc<StateInner>);

struct StateInner {
    stopping: watch::Sender<bool>,
    interrupt: Arc<AtomicUsize>,
    requests: AtomicUsize,
    jobs: AtomicUsize,
    worker: Mutex<Option<String>>,
    gates: Mutex<Option<GateProgress>>,
    gate_reservation: tokio::sync::Mutex<()>,
    continuations: Mutex<HashMap<Uuid, Capability>>,
}

#[derive(Default)]
struct GateProgress {
    count: usize,
    details: Vec<String>,
}

enum Capability {
    Tracking(watch::Receiver<bool>),
    StopGuard,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Progress {
    pub pid: u32,
    pub force: bool,
    pub requests: usize,
    pub jobs: usize,
    pub worker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gates: Option<Vec<String>>,
}

impl std::fmt::Display for Progress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(gates) = &self.gates {
            let count = self.gate_count.unwrap_or(gates.len());
            write!(f, "{count} active gate(s)")?;
            for (i, gate) in gates.iter().enumerate() {
                write!(f, "{}{gate}", if i == 0 { ": " } else { ", " })?;
            }
            if count > gates.len() {
                write!(f, " ({} not shown)", count - gates.len())?;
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
            gates: Mutex::new(Some(GateProgress::default())),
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
    /// through commit. No wait for `SQLite`'s writer lock holds up the stop ack.
    pub(crate) fn reserve_gate(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.0.gate_reservation.blocking_lock()
    }

    pub(super) async fn wait_for_gate_reservation(&self) {
        drop(self.0.gate_reservation.lock().await);
    }

    pub(super) fn continuation(&self) -> Continuation {
        let tracking = Uuid::new_v4();
        let stop_guard = Uuid::new_v4();
        let (retire, alive) = watch::channel(false);
        let mut capabilities = self
            .0
            .continuations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        capabilities.insert(tracking, Capability::Tracking(alive));
        capabilities.insert(stop_guard, Capability::StopGuard);
        Continuation {
            drain: self.clone(),
            tracking,
            stop_guard,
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

    pub(super) fn blocks_stop(&self, headers: &axum::http::HeaderMap) -> bool {
        header_token(headers).is_some_and(|token| {
            self.0
                .continuations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&token)
        })
    }

    fn active_continuation(
        &self,
        headers: &axum::http::HeaderMap,
    ) -> Option<watch::Receiver<bool>> {
        let token = header_token(headers)?;
        match self
            .0
            .continuations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&token)?
        {
            Capability::Tracking(alive) => Some(alive.clone()),
            Capability::StopGuard => None,
        }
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
        let gates = gates.map(|mut details| {
            let count = details.len();
            let mut remaining = GATE_DETAILS_WIRE_BUDGET;
            // JSON can escape an input byte as six bytes. Include quotes and
            // separators, leaving room for the rest of the private Hello.
            let kept = details
                .iter()
                .take(GATE_DETAIL_LIMIT)
                .take_while(|gate| {
                    let cost = gate.len().saturating_mul(6).saturating_add(3);
                    let Some(next) = remaining.checked_sub(cost) else {
                        return false;
                    };
                    remaining = next;
                    true
                })
                .count();
            details.truncate(kept);
            GateProgress { count, details }
        });
        *self
            .0
            .gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = gates;
    }

    pub(super) fn progress(&self) -> Progress {
        let (gate_count, gates) = self
            .0
            .gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map_or((None, None), |gates| {
                (Some(gates.count), Some(gates.details.clone()))
            });
        Progress {
            pid: std::process::id(),
            force: self.0.interrupt.load(Ordering::Relaxed) != 0,
            requests: self.0.requests.load(Ordering::Relaxed),
            jobs: self.0.jobs.load(Ordering::Relaxed),
            gate_count,
            gates,
            worker: self
                .0
                .worker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        }
    }
}

fn header_token(headers: &axum::http::HeaderMap) -> Option<Uuid> {
    super::auth::single(headers, CONTINUATION_HEADER)
        .ok()??
        .parse()
        .ok()
}

/// An admitted task's host launcher can make dependent tracking calls.
/// Independent sessions inherit only the stop guard, never intake authority.
pub(super) struct Continuation {
    drain: Drain,
    tracking: Uuid,
    stop_guard: Uuid,
    _retire: watch::Sender<bool>,
}

impl Continuation {
    pub(super) fn configure(&self, command: &mut Command) {
        command
            .env(CONTINUATION_ENV, self.tracking.to_string())
            .env(STOP_ANCESTRY_ENV, self.stop_guard.to_string());
    }
}

impl Drop for Continuation {
    fn drop(&mut self) {
        let mut capabilities = self
            .drain
            .0
            .continuations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        capabilities.remove(&self.tracking);
        capabilities.remove(&self.stop_guard);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surviving_session_stop_guard_expires_with_its_admission() {
        let drain = Drain::new();
        let admission = drain.continuation();
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            CONTINUATION_HEADER,
            admission.stop_guard.to_string().parse().unwrap(),
        );
        assert!(drain.blocks_stop(&headers));
        assert!(drain.active_continuation(&headers).is_none());
        drop(admission);
        assert!(!drain.blocks_stop(&headers));
    }
}
