//! In-memory admission fence. Server shutdown never changes saved intent.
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

pub(super) const IDENTITY: &str = "/api/v1/server";
pub(super) const STOP: &str = "/api/v1/server/stop";
pub(super) const FORCE: &str = "/api/v1/server/stop/force";

#[derive(Clone)]
pub(super) struct Drain(Arc<StateInner>);

struct StateInner {
    stopping: watch::Sender<bool>,
    interrupt: Arc<AtomicUsize>,
    requests: AtomicUsize,
    jobs: AtomicUsize,
    worker: Mutex<Option<String>>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Progress {
    pub pid: u32,
    pub force: bool,
    pub requests: usize,
    pub jobs: usize,
    pub worker: Option<String>,
}

impl Drain {
    pub(super) fn new() -> Self {
        Self(Arc::new(StateInner {
            stopping: watch::Sender::new(false),
            interrupt: Arc::default(),
            requests: AtomicUsize::new(0),
            jobs: AtomicUsize::new(0),
            worker: Mutex::new(None),
        }))
    }

    pub(super) fn watch(&self) -> watch::Receiver<bool> {
        self.0.stopping.subscribe()
    }

    pub(super) fn interrupt(&self) -> Arc<AtomicUsize> {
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

    pub(super) fn stopping(&self) -> bool {
        *self.0.stopping.borrow()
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

    pub(super) fn progress(&self) -> Progress {
        Progress {
            pid: std::process::id(),
            force: self.0.interrupt.load(Ordering::Relaxed) != 0,
            requests: self.0.requests.load(Ordering::Relaxed),
            jobs: self.0.jobs.load(Ordering::Relaxed),
            worker: self
                .0
                .worker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        }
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
    if drain.stopping() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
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
            Some((body.into_data_stream(), drain.watch())),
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
