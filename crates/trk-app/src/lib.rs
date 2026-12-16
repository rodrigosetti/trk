//! Application operations for the command line and local HTTP service.

pub mod issues;
pub mod launch;
pub mod navigation;
pub mod operations;
pub mod sessions;
pub mod tracking;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::Value;
use trk_core::dashboard::{Dashboard, Session};
use trk_core::model::Event;
use trk_core::repository::Checkout;
use trk_core::view::{IssueView, With};
use trk_core::worker::WorkerStatus;
use trk_core::{Ctx, Result, Store};

pub const ACTIVITY: usize = 30;
pub const POLL: Duration = Duration::from_millis(250);
pub const REFRESH: Duration = Duration::from_secs(2);

/// Launcher and worker observations supplied by the host, not by the requester.
pub trait Observations {
    fn workers(&self, c: &Ctx<'_>) -> Result<Vec<WorkerStatus>>;
    fn diagnostics(&self, c: &Ctx<'_>, id: &str) -> Result<Value>;
    fn alive(&self, session: &Session, terminal: &str) -> Result<Option<bool>>;
}

pub fn snapshot(
    store: &Store,
    host: &impl Observations,
    checkout: Option<&Checkout>,
) -> Result<Dashboard> {
    store.read(None, |c| {
        let workers = host.workers(c)?;
        let worker_runs: HashMap<_, _> = workers
            .iter()
            .flat_map(|worker| &worker.attempts)
            .filter_map(|attempt| Some((attempt["run_id"].as_str()?, &attempt["diagnostics"])))
            .collect();
        let mut dashboard = c.dashboard_with_sessions(ACTIVITY, checkout, &|session| {
            if let Some(run_id) = &session.run_id {
                let status = match worker_runs.get(run_id.as_str()) {
                    Some(status) => (*status).clone(),
                    None => host.diagnostics(c, run_id)?,
                };
                session.alive = status["terminal_presence"].as_bool();
                session.diagnostics = Some(status);
            } else if session.actor.starts_with("agent:")
                && let Some(terminal) = session.terminal.as_deref().filter(|s| !s.trim().is_empty())
            {
                session.alive = host.alive(session, terminal)?;
            }
            Ok(())
        })?;
        if !workers.is_empty() {
            dashboard.workers = workers;
            dashboard.etag = dashboard.content_etag()?;
        }
        Ok(dashboard)
    })
}

pub fn detail(c: &Ctx<'_>, id: &str, with: With) -> Result<IssueView> {
    c.issue_view(&c.issue(&c.resolve_id(id)?)?, with)
}

pub fn activity(c: &Ctx<'_>, id: Option<&str>) -> Result<Vec<Event>> {
    match id {
        Some(id) => c.log(id),
        None => c.all_events(),
    }
}

pub fn data_version(store: &Store) -> Result<i64> {
    Ok(store
        .conn()
        .query_row("PRAGMA data_version", [], |r| r.get(0))?)
}

/// A cursor belongs to one long-lived connection. Time also changes liveness
/// and waiting projections, even when no other connection has committed.
#[derive(Default)]
pub struct Changes {
    last: Option<(i64, Instant)>,
}

impl Changes {
    pub fn due(&self, store: &Store) -> Result<bool> {
        let Some((version, at)) = self.last else {
            return Ok(true);
        };
        Ok(at.elapsed() >= REFRESH || data_version(store)? != version)
    }

    pub fn refresh<T>(&mut self, store: &Store, read: impl FnOnce() -> Result<T>) -> Result<T> {
        // Never acknowledge a concurrent commit made during the read, or a failed read.
        let version = data_version(store)?;
        let value = read()?;
        self.last = Some((version, Instant::now()));
        Ok(value)
    }
}
