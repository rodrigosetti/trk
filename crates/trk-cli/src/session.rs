//! A tracker-independent parent for the harness process. Its lifetime, not CLI
//! traffic or an MCP connection, keeps the session's claims leased.

use std::os::unix::process::CommandExt;
use std::os::unix::process::ExitStatusExt;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use trk_core::error::{Code, Error, Result};
use trk_core::inbox::{HostSupervisorAction, HostSupervisorResult};
use trk_core::model::ActorId;
use trk_core::{Ctx, Store};

use crate::Global;
use crate::env::Env;

struct Signals(Vec<signal_hook::SigId>);

impl Drop for Signals {
    fn drop(&mut self) {
        for handler in self.0.drain(..) {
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
    worker_slots: impl FnOnce() -> Result<std::collections::BTreeMap<String, usize>>,
) -> Result<Renewal> {
    if let Some(run) = run_id
        && store.read(Some(actor), |c| c.host_managed(run))?
    {
        return match store.host_supervise(
            actor,
            run,
            HostSupervisorAction::Renew {
                worker_slots: &worker_slots()?,
            },
        )? {
            HostSupervisorResult::Current => Ok(Renewal::Current),
            HostSupervisorResult::Recovered => Ok(Renewal::Recovered),
            HostSupervisorResult::Lost => Ok(Renewal::Lost),
            _ => unreachable!("renewal action result"),
        };
    }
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
                c.recover_claim(issue, &worker_slots()?)?;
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
    if let Some(run) = run_id
        && store.read(Some(actor), |c| c.host_managed(run))?
    {
        store.host_supervise(actor, run, HostSupervisorAction::End { reason })?;
        return Ok(());
    }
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

pub fn supervise(global: &Global, issue: &str, actor: &str, argv: &[String]) -> Result<i32> {
    if !ActorId::parse(actor)?.is_agent() {
        return Err(Error::new(
            Code::NotPermitted,
            "session supervision requires an agent actor",
        ));
    }
    let mut global = global.clone();
    global.actor = Some(actor.to_owned());
    let env = Env::new(&global)?;
    let mut store = env.store()?;
    let bootstrap = store.read(Some(actor), |c| {
        c.active_claim(issue)?
            .and_then(|claim| claim.run_id)
            .map(|run_id| c.rex_run(&run_id))
            .transpose()
            .map(Option::flatten)
    })?;
    let block = if let Some(rex) = &bootstrap {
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
        if store
            .read(Some(actor), |c| c.omp_binding(&rex.run_id))?
            .is_some()
        {
            store.omp_launch(
                actor,
                &rex.run_id,
                trk_core::omp::OmpLaunch::RegisterRex { block_id: &block },
            )?;
            // Native omp must be the direct process for Rex's restore trust.
            // Admission neither grants instance authority nor renews the lease.
            drop(store);
            return Err(Command::new(&argv[0]).args(&argv[1..]).exec().into());
        }
        Some(block)
    } else {
        None
    };
    let (rex_run, run_id) = store.write(actor, false, |c| {
        let claim = c.active_claim(issue)?;
        if !claim.as_ref().is_some_and(|claim| claim.actor == actor) {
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
            if bootstrap.as_ref().map(|bound| &bound.run_id) != Some(&rex.run_id) {
                return Err(Error::new(
                    Code::NotPermitted,
                    "Rex bootstrap identity changed during preflight",
                ));
            }
            // A repeated bootstrap, including one in the same restored block,
            // must never start another harness after registration.
            c.rex_register(&rex.run_id, block.as_deref().expect("validated Rex block"))?;
        } else if let Some(run_id) = &run_id {
            if c.run_record(run_id)?.phase == "reserved" {
                c.run_phase(run_id, "launching")?;
            }
            c.run_phase(run_id, "started")?;
        }
        if let Some(run_id) = &run_id {
            c.bind_run_session(run_id)?;
        }
        c.renew(issue, None)?;
        Ok((rex_run, run_id))
    })?;
    // Keep the launch's identity in this supervisor, never adopt a later actor
    // claim. Wakes/recovery advance generations within this same run.
    if let Some(run_id) = &run_id {
        store.opts.run_authority = Some(trk_core::run::RunAuthority {
            run_id: run_id.clone(),
            generation: None,
        });
    }
    let hosted = run_id
        .as_deref()
        .map(|id| store.read(Some(actor), |c| c.host_managed(id)))
        .transpose()?
        .unwrap_or(false);

    let signal = Arc::new(AtomicUsize::new(0));
    let mut handlers = Signals(Vec::with_capacity(3));
    for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        handlers.0.push(signal_hook::flag::register_usize(
            sig,
            Arc::clone(&signal),
            sig as usize,
        )?);
    }
    let mut child = match Command::new(&argv[0]).args(&argv[1..]).spawn() {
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
            eprintln!("trk: cannot start {}: {error}", argv[0]);
            return Ok(127);
        }
    };
    if let Some(rex) = &rex_run {
        // Registration without a successful spawn stays uncertain. If this
        // commit fails, stop our child rather than running without supervision.
        let started = if hosted {
            store
                .host_supervise(actor, &rex.run_id, HostSupervisorAction::Started)
                .map(|_| ())
        } else {
            store.write(actor, false, |c| c.rex_started(&rex.run_id))
        };
        if let Err(error) = started {
            if hosted {
                store.host_supervise(
                    actor,
                    &rex.run_id,
                    HostSupervisorAction::Revoke {
                        reason: "supervisor start registration failed",
                    },
                )?;
            }
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    }
    let interval = Duration::from_secs_f64(env.agent_lease()?.as_secs_f64() / 3.0)
        .clamp(Duration::from_millis(50), Duration::from_secs(300));
    let mut next_renewal = Instant::now();
    let mut interrupted = None;
    loop {
        if let Some(status) = child.try_wait()? {
            if hosted && status.code() == Some(75) && interrupted.is_none() {
                // The qualified host uses 75 after owner revocation and local
                // settlement. Fresh process/instance; no old grant is replayed.
                child = Command::new(&argv[0]).args(&argv[1..]).spawn()?;
                continue;
            }
            release(
                &mut store,
                actor,
                run_id.as_deref(),
                &format!("session exited ({status})"),
            )?;
            return Ok(status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or(1)));
        }
        let sig = signal.load(Ordering::Relaxed);
        if sig != 0 && interrupted.is_none() {
            if hosted && let Some(run) = run_id.as_deref() {
                store.host_supervise(
                    actor,
                    run,
                    HostSupervisorAction::Revoke {
                        reason: "supervisor interruption",
                    },
                )?;
            }
            unsafe { libc::kill(child.id() as libc::pid_t, sig as libc::c_int) };
            interrupted = Some(Instant::now());
        }
        if interrupted.is_some_and(|at| at.elapsed() >= Duration::from_secs(1)) {
            child.kill()?;
            let status = child.wait()?;
            release(
                &mut store,
                actor,
                run_id.as_deref(),
                &format!("session exited ({status})"),
            )?;
            return Ok(128 + sig as i32);
        }
        if Instant::now() >= next_renewal {
            match renew(&mut store, actor, issue, run_id.as_deref(), || {
                Ok(Env::new(&global)?
                    .user
                    .workers
                    .into_iter()
                    .map(|(name, worker)| (name, worker.slots.get()))
                    .collect())
            }) {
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
                    if hosted && let Some(run) = run_id.as_deref() {
                        store.host_supervise(
                            actor,
                            run,
                            HostSupervisorAction::Revoke {
                                reason: "supervisor observed ownership loss",
                            },
                        )?;
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    release(
                        &mut store,
                        actor,
                        run_id.as_deref(),
                        "session stopped after ownership loss",
                    )?;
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
        std::thread::sleep(Duration::from_millis(50));
    }
}
