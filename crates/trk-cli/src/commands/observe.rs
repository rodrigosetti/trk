//! Ephemeral read-only observation, deliberately separate from durable waits.
use std::os::unix::fs::MetadataExt;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use serde_json::json;
use trk_core::{
    Store,
    error::{Code, Error, Result, bad_args},
    model::State,
    store::Ctx,
};

use crate::{env::Env, render::Out};

struct Cancellation {
    flag: Arc<AtomicBool>,
    handlers: Vec<signal_hook::SigId>,
}

impl Cancellation {
    fn new() -> Result<Self> {
        let mut this = Self {
            flag: Arc::new(AtomicBool::new(false)),
            handlers: Vec::new(),
        };
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            this.handlers
                .push(signal_hook::flag::register(signal, Arc::clone(&this.flag))?);
        }
        Ok(this)
    }
}

impl Drop for Cancellation {
    fn drop(&mut self) {
        for handler in self.handlers.drain(..) {
            signal_hook::low_level::unregister(handler);
        }
    }
}

fn local_id(id: &str) -> Result<()> {
    if id.is_empty() || id.contains(':') {
        return Err(bad_args(
            "observe requires an exact local issue ID; cross-project observation is unsupported",
        ));
    }
    Ok(())
}

fn outcome(issue: &str, value: &str) -> Error {
    Error::new(
        Code::InvalidState,
        format!("observation of {issue}: {value}"),
    )
    .with_issue(issue)
    .with_detail("outcome", value)
}

// Pin the original claim even when the inherited authority omits a generation.
fn managed_claim(c: &Ctx<'_>, actor: Option<&str>) -> Result<Option<(String, i64, i64)>> {
    let Some(authority) = &c.opts.run_authority else {
        return Ok(None);
    };
    let run = c.run_record(&authority.run_id)?;
    let fail = || {
        Error::new(
            Code::NotPermitted,
            "observation requires the original current run claim",
        )
    };
    if Some(run.actor.as_str()) != actor
        || run.ended_at.is_some()
        || authority
            .generation
            .is_some_and(|g| g != run.authority_generation)
    {
        return Err(fail());
    }
    let claim = c.active_claim(&run.issue_id)?.ok_or_else(fail)?;
    let current: bool = c.conn.query_row(
        "SELECT current_claim = ?2 FROM run WHERE id = ?1",
        rusqlite::params![run.id, claim.id],
        |r| r.get(0),
    )?;
    if !current
        || Some(claim.actor.as_str()) != actor
        || claim.run_id.as_deref() != Some(run.id.as_str())
        || claim.authority_generation != Some(run.authority_generation)
        || claim.lease_until.as_deref().is_some_and(|until| {
            until
                .parse::<jiff::Timestamp>()
                .map_or(true, |until| until <= c.now)
        })
    {
        return Err(fail());
    }
    Ok(Some((run.issue_id, claim.id, run.authority_generation)))
}

fn check_dependency(c: &Ctx<'_>, observer: &str, target: &str) -> Result<()> {
    c.issue(observer)?;
    let cycle: bool = c.conn.query_row(
        "WITH RECURSIVE reach(id) AS (
            SELECT ?1 UNION SELECT d.dst FROM dep d JOIN reach r ON d.src = r.id
         ) SELECT EXISTS(SELECT 1 FROM reach WHERE id = ?2)",
        [observer, target],
        |r| r.get(0),
    )?;
    if cycle {
        return Err(Error::new(
            Code::Cycle,
            "cannot observe self or a target depending on the observer",
        ));
    }
    Ok(())
}

pub(super) fn run(env: &Env, target: &str, timeout: &str, observer: Option<&str>) -> Result<Out> {
    let cancellation = Cancellation::new()?;
    let duration =
        trk_core::config_v2::gates::parse_duration(timeout).map_err(|e| bad_args(e.to_string()))?;
    let duration = Duration::from_millis(
        duration
            .as_millis()
            .try_into()
            .map_err(|_| bad_args("timeout is too large"))?,
    );
    let deadline = Instant::now()
        .checked_add(duration)
        .ok_or_else(|| bad_args("timeout is too large"))?;
    local_id(target)?;
    if let Some(observer) = observer {
        local_id(observer)?;
    }
    let database = std::fs::canonicalize(&env.loc.home.db)?;
    let metadata = std::fs::metadata(&database)?;
    let identity = (metadata.dev(), metadata.ino());
    let store = Store::open_read_only(&database, env.store_opts()?)?;
    // Never let a database lock extend the observation's timeout by a busy wait.
    store.read(None, |c| {
        c.conn.busy_timeout(Duration::ZERO)?;
        Ok(())
    })?;
    let original = store.read(env.actor.as_deref(), |c| {
        c.issue(target)?; // Exact lookup, never resolve a prefix.
        let original = managed_claim(c, env.actor.as_deref())?;
        if let (Some(observer), Some((managed, _, _))) = (observer, &original)
            && observer != managed
        {
            return Err(Error::new(
                Code::NotPermitted,
                "observer does not match the inherited run",
            ));
        }
        Ok(original)
    })?;
    let observer = observer.or_else(|| original.as_ref().map(|(id, _, _)| id.as_str()));
    loop {
        if cancellation.flag.load(Ordering::Relaxed) {
            return Err(outcome(target, "cancelled"));
        }
        if Instant::now() >= deadline {
            return Err(outcome(target, "timeout"));
        }
        let metadata =
            std::fs::metadata(&database).map_err(|_| outcome(target, "tracker_changed"))?;
        if identity != (metadata.dev(), metadata.ino())
            || std::fs::canonicalize(&env.loc.home.db)
                .map_err(|_| outcome(target, "tracker_changed"))?
                != database
        {
            return Err(outcome(target, "tracker_changed"));
        }
        let observed = store.read(env.actor.as_deref(), |c| {
            if managed_claim(c, env.actor.as_deref())? != original {
                return Err(Error::new(
                    Code::NotPermitted,
                    "observer claim changed during observation",
                ));
            }
            if let Some(observer) = observer {
                check_dependency(c, observer, target)?;
            }
            let issue = c.issue(target)?;
            if issue.state != State::Closed {
                return Ok(None);
            }
            if issue.close_reason.as_deref() != Some("done") {
                return Err(outcome(target, "abandoned"));
            }
            Ok(Some(json!({
                "issue": target, "tracker": database, "revision": c.issue_revision(target)?,
                "close_reason": "done", "observed_at": jiff::Timestamp::now().to_string()
            })))
        })?;
        // Cancellation/deadline win over a query that completed too late.
        if cancellation.flag.load(Ordering::Relaxed) {
            return Err(outcome(target, "cancelled"));
        }
        if Instant::now() >= deadline {
            return Err(outcome(target, "timeout"));
        }
        if let Some(observed) = observed {
            let metadata =
                std::fs::metadata(&database).map_err(|_| outcome(target, "tracker_changed"))?;
            if identity != (metadata.dev(), metadata.ino())
                || std::fs::canonicalize(&env.loc.home.db)
                    .map_err(|_| outcome(target, "tracker_changed"))?
                    != database
            {
                return Err(outcome(target, "tracker_changed"));
            }
            return Ok(Out::Data(observed));
        }
        std::thread::sleep(
            Duration::from_millis(50).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}
