//! A tracker-independent parent for the harness process. Its lifetime, not CLI
//! traffic or an MCP connection, keeps the session's claims leased.

use std::os::unix::process::ExitStatusExt;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};
use trk_core::error::{Code, Error, Result};
use trk_core::model::ActorId;
use trk_core::{Ctx, Store};

use crate::Global;
use crate::env::Env;

mod presentation;

/// Store the index of the latest signal, not a platform-dependent signed number.
pub(crate) struct Signals {
    latest: Arc<AtomicUsize>,
    handlers: Vec<signal_hook::SigId>,
    forwarded: Option<Instant>,
}

impl Signals {
    const WATCHED: [Signal; 3] = [Signal::INT, Signal::TERM, Signal::HUP];

    pub(crate) fn register() -> std::io::Result<Self> {
        let mut signals = Self {
            latest: Arc::new(AtomicUsize::new(Self::WATCHED.len())),
            handlers: Vec::with_capacity(Self::WATCHED.len()),
            forwarded: None,
        };
        for (index, signal) in Self::WATCHED.into_iter().enumerate() {
            signals.handlers.push(signal_hook::flag::register_usize(
                signal.as_raw(),
                Arc::clone(&signals.latest),
                index,
            )?);
        }
        Ok(signals)
    }

    fn pending(&self) -> Option<Signal> {
        if crate::fixture_lifetime::ended() {
            return Some(Signal::TERM);
        }
        Self::WATCHED
            .get(self.latest.load(Ordering::Relaxed))
            .copied()
    }

    /// Best effort: the child can exit between `try_wait` and forwarding.
    /// Preserve the terminal process group and escalate only after the grace period.
    pub(crate) fn escalate(
        &mut self,
        child: &std::process::Child,
        grace: Duration,
    ) -> Option<Signal> {
        let signal = self.pending()?;
        let since = self.forwarded.get_or_insert_with(|| {
            let _ = kill_process(Pid::from_child(child), signal);
            Instant::now()
        });
        (since.elapsed() >= grace).then_some(signal)
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        for handler in self.handlers.drain(..) {
            signal_hook::low_level::unregister(handler);
        }
    }
}

fn owned_claims(c: &Ctx<'_>, actor: &str, run_id: Option<&str>) -> Result<Vec<String>> {
    let mut statement = c.conn.prepare(
        "SELECT issue_id FROM claim WHERE actor = ?1 AND released_at IS NULL
         AND (?2 IS NULL OR run_id IS NULL OR run_id = ?2)",
    )?;
    let rows = statement.query_map(rusqlite::params![actor, run_id], |row| row.get(0))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

enum Renewal {
    Current,
    Recovered,
    Lost,
}

fn renew(
    store: &mut Store,
    actor: &str,
    issue: &str,
    run_id: Option<&str>,
    env: &Env,
) -> Result<Renewal> {
    store.write(actor, false, |c| {
        let mut result = Renewal::Current;
        if let Some(run_id) = run_id {
            let Some(latest) = c.latest_claim(issue)? else {
                return Ok(Renewal::Lost);
            };
            if latest.run_id.as_deref() != Some(run_id) || latest.actor != actor {
                return Ok(Renewal::Lost);
            }
            let run = c.run_record(run_id)?;
            if matches!(
                run.outcome.as_deref(),
                Some("reopened" | "stolen" | "session_ended")
            ) {
                return Ok(Renewal::Lost);
            }
            if latest.release_reason.as_deref() == Some("expired")
                && run.outcome.as_deref() == Some("expired")
            {
                if let (Some(slots), Some(worker)) =
                    (crate::worker::original_slots(env, &run)?, run.worker)
                {
                    // A long-lived supervisor may predate a lowered installation limit.
                    let opts = trk_core::StoreOpts {
                        worker_capacity: slots.installation,
                        ..c.opts.clone()
                    };
                    let current = Ctx {
                        opts: &opts,
                        actor: c.actor.clone(),
                        ..*c
                    };
                    let workers = [(worker, slots.worker)].into();
                    current.recover_claim(issue, &workers)?;
                } else {
                    c.recover_claim(issue, &std::collections::BTreeMap::new())?;
                }
                result = Renewal::Recovered;
            }
            // Waiting and deliberate lifecycle actions are not ownership loss.
            // Their normal wake/resume path retains this run and may advance its
            // claim generation before the next renewal.
        }
        for owned in owned_claims(c, actor, run_id)? {
            if c.active_claim(&owned)?
                .is_some_and(|claim| claim.lease_until.is_some())
            {
                c.renew(&owned, None)?;
            }
        }
        Ok(result)
    })
}

fn release(store: &mut Store, actor: &str, run_id: Option<&str>, reason: &str) -> Result<()> {
    store.write(actor, false, |c| {
        for issue in owned_claims(c, actor, run_id)? {
            if c.active_claim(&issue)?
                .is_some_and(|claim| claim.run_id.is_some())
            {
                c.event(Some(&issue), "note", serde_json::json!({"body": reason}))?;
            }
        }
        c.run_session_ended()?;
        for issue in owned_claims(c, actor, run_id)? {
            c.release_claim(&issue, false, Some(reason))?;
        }
        Ok(())
    })
}

fn bind_session(
    store: &mut Store,
    actor: &str,
    issue: &str,
) -> Result<(
    Option<trk_core::rex::RexRun>,
    Option<trk_core::identity::RunId>,
)> {
    let bootstrap = store.read(Some(actor), |c| {
        c.active_claim(issue)?
            .and_then(|claim| claim.run_id)
            .map(|run_id| c.rex_run(&run_id))
            .transpose()
            .map(Option::flatten)
    })?;
    let binding = if let Some(rex) = &bootstrap {
        crate::rex::verify_bootstrap(rex)?;
        if std::env::var("TRK_RUN_ID").ok().as_deref() != Some(rex.run_id.as_str()) {
            return Err(Error::new(
                Code::NotPermitted,
                "Rex bootstrap requires its bound TRK_RUN_ID",
            ));
        }
        if std::fs::canonicalize(std::env::current_dir()?)? != std::path::Path::new(&rex.cwd) {
            return Err(Error::new(
                Code::NotPermitted,
                format!(
                    "Rex bootstrap cwd mismatch: expected {}; refusing fallback cwd",
                    rex.cwd
                ),
            ));
        }
        let block = std::env::var("REX_BLOCK").map_err(|_| {
            Error::new(
                Code::NotPermitted,
                "Rex bootstrap requires actual REX_BLOCK",
            )
        })?;
        Some((&rex.run_id, block))
    } else {
        None
    };
    store.write(actor, false, |c| {
        let claim = c.active_claim(issue)?;
        if claim.as_ref().is_none_or(|claim| claim.actor != actor) {
            return Err(Error::new(
                Code::NotPermitted,
                "session does not own its assigned issue",
            )
            .with_issue(issue));
        }
        let run_id = claim.and_then(|claim| claim.run_id);
        let rex_run = run_id
            .as_deref()
            .map(|id| c.rex_run(id))
            .transpose()?
            .flatten();
        if let Some(rex) = &rex_run {
            let Some((_, block)) = binding.as_ref().filter(|(bound, _)| *bound == &rex.run_id)
            else {
                return Err(Error::new(
                    Code::NotPermitted,
                    "Rex bootstrap identity changed during preflight",
                ));
            };
            // A repeated bootstrap, including one in the same restored block,
            // must never start another harness after registration.
            c.rex_register(&rex.run_id, block)?;
        } else if let Some(run_id) = &run_id
            && c.run_record(run_id)?.phase == "reserved"
        {
            c.run_phase(run_id, "launching")?;
        }
        if let Some(run_id) = &run_id {
            c.bind_run_session(run_id)?;
        }
        c.renew(issue, None)?;
        Ok((rex_run, run_id))
    })
}

pub(crate) fn supervise(global: &Global, issue: &str, actor: &str, argv: &[String]) -> Result<i32> {
    if !ActorId::parse(actor)?.is_agent() {
        return Err(Error::new(
            Code::NotPermitted,
            "session supervision requires an agent actor",
        ));
    }
    let mut global = global.clone();
    global.actor = Some(actor.to_owned());
    let env = Env::new(&global)?;
    // Startup only: renewal reloads configuration while retaining its Store.
    crate::commands::show_snapshot::check_upgrade(&env.loc.home.db)?;
    let mut store = env.store()?;
    let (rex_run, run_id) = bind_session(&mut store, actor, issue)?;
    // Keep the launch's identity in this supervisor, never adopt a later actor
    // claim. Wakes/recovery advance generations within this same run.
    if let Some(run_id) = &run_id {
        store.opts.run_authority = Some(trk_core::run::RunAuthority {
            run_id: run_id.clone(),
            generation: None,
        });
    }
    let mut presentation = presentation::Presentation::new(rex_run.as_ref());

    let mut signals = Signals::register()?;
    let mut child = Command::new(&argv[0]);
    child.env_remove(crate::server::drain::CONTINUATION_ENV);
    crate::env::clear_git_context(&mut child);
    let mut child = match child.args(&argv[1..]).spawn() {
        Ok(child) => child,
        Err(error) => {
            store.write(actor, false, |c| {
                if let Some(run_id) = c.active_claim(issue)?.and_then(|claim| claim.run_id) {
                    c.run_launch_failed(&run_id, &format!("session launch failed: {error}"))?;
                }
                Ok(())
            })?;
            release(
                &mut store,
                actor,
                run_id.as_deref(),
                &format!("session launch failed: {error}"),
            )?;
            if let Some(presentation) = &mut presentation {
                presentation.refresh(&store, Some(true));
            }
            eprintln!("trk: cannot start {}: {error}", argv[0]);
            return Ok(127);
        }
    };
    if let Some(run_id) = &run_id {
        // Registration without a successful spawn stays uncertain. If this
        // commit fails, stop our child rather than running without supervision.
        let started = store.write(actor, false, |c| {
            if rex_run.is_some() {
                c.rex_started(run_id)
            } else {
                c.run_phase(run_id, "started").map(|_| ())
            }
        });
        if let Err(error) = started {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    }
    let interval = Duration::from_secs_f64(env.agent_lease()?.as_secs_f64() / 3.0)
        .clamp(Duration::from_millis(50), Duration::from_secs(300));
    let mut next_renewal = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            release(
                &mut store,
                actor,
                run_id.as_deref(),
                &format!("session exited ({status})"),
            )?;
            if let Some(presentation) = &mut presentation {
                presentation.refresh(
                    &store,
                    Some(!status.success() && signals.pending().is_none()),
                );
            }
            return Ok(status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or(1)));
        }
        if let Some(sig) = signals.escalate(&child, Duration::from_secs(1)) {
            child.kill()?;
            let status = child.wait()?;
            release(
                &mut store,
                actor,
                run_id.as_deref(),
                &format!("session exited ({status})"),
            )?;
            // Interruptions are cancellation, not a failed piece of work.
            if let Some(presentation) = &mut presentation {
                presentation.refresh(&store, Some(false));
            }
            return Ok(128 + sig.as_raw());
        }
        if Instant::now() >= next_renewal {
            match renew(&mut store, actor, issue, run_id.as_deref(), &env) {
                Ok(Renewal::Current) => {}
                Ok(Renewal::Recovered) => {
                    eprintln!(
                        "trk: recovered expired lease for {issue} in its original managed session"
                    );
                }
                Ok(Renewal::Lost) => {
                    eprintln!(
                        "trk: ownership of {issue} ended or moved to another claim; stopping the original harness without reclaiming"
                    );
                    let _ = child.kill();
                    let _ = child.wait();
                    release(
                        &mut store,
                        actor,
                        run_id.as_deref(),
                        "session stopped after ownership loss",
                    )?;
                    if let Some(presentation) = &mut presentation {
                        presentation.refresh(&store, Some(false));
                    }
                    return Ok(1);
                }
                Err(error) => {
                    // Database errors and refused recovery are not proof that a
                    // replacement owns the issue. Report and retry on the next tick.
                    eprintln!("trk: session lease renewal failed: {error}");
                }
            }
            next_renewal = Instant::now() + interval;
        }
        if let Some(presentation) = &mut presentation {
            presentation.refresh(&store, None);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
