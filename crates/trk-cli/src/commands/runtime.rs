//! Host-side dispatch for installation operations. Preview is selected by the
//! operation, never inferred from the client's output or terminal settings.
use serde_json::{Value, json};
use trk_app::tracking::runtime::{Action, Cleanup, Launch, Projection, Query};
use trk_core::Store;
use trk_core::error::{Result, bad_args};

use crate::env::Env;
use crate::render::{Out, Renderer};
use crate::worker::{self, Operation};
use crate::{check, dashboard, gc, run};

fn project(out: Out) -> Projection {
    let (data, text, silent) = match out {
        Out::Text(text, data) => (data, Some(text), false),
        Out::Data(data) => (data, None, false),
        Out::Silent(data) => (data, None, true),
        _ => unreachable!("runtime operations do not return issue or log views"),
    };
    Projection { data, text, silent }
}

// Explicit overrides must be compatible before even a terminal ticket is
// reserved. Use the same probe-free planner as preview. Batch attempts have
// independent outcomes; one invalid override must not veto the other issues.
pub(super) fn preflight(env: &Env, store: &Store, action: &Action) -> Result<()> {
    if let Action::Launch(spec) = action
        && spec.limit.unwrap_or(1) == 1
        && (spec.agent.is_some() || spec.harness.is_some() || spec.model.is_some())
    {
        launch(
            env,
            store,
            Launch {
                full: false,
                ..spec.clone()
            },
            true,
        )?;
    }
    Ok(())
}

fn launch(env: &Env, store: &Store, spec: Launch, dry_run: bool) -> Result<Out> {
    if spec.note.is_some() && spec.id.is_none() {
        return Err(bad_args("a launch note requires an issue ID"));
    }
    run::run(
        env,
        store,
        &run::RunArgs {
            id: spec.id,
            note: spec.note,
            query: spec.query,
            limit: spec.limit,
            agent: spec.agent,
            harness: spec.harness,
            model: spec.model,
            foreground: spec.foreground,
            print: spec.print,
            dry_run,
            full: spec.full,
        },
    )
}

fn cleanup(env: &Env, spec: &Cleanup, dry_run: bool) -> Result<Out> {
    gc::run(
        env,
        &spec.ids,
        dry_run,
        spec.abandoned,
        spec.older_than.as_deref(),
        spec.legacy_hc,
    )
}

pub(crate) fn automation(env: &Env) -> Result<Value> {
    let store = Store::open_read_only(&env.loc.home.db, env.installation_opts()?)?;
    store.read(None, |c| {
        let queue = c.queue()?;
        let enabled = c.worker_settings()?.iter().filter(|w| w.enabled).count();
        Ok(json!({
            "queue": {"enabled": queue.setting.enabled, "status": queue.status},
            "workers_enabled": enabled,
        }))
    })
}

pub(super) fn query(env: &Env, q: Query, standalone: bool) -> Result<Projection> {
    let out = match q {
        Query::Sessions {} => run::sessions(env),
        Query::Preview(spec) => {
            // Offline previews must not create source sidecars. A running
            // server already owns the WAL; let SQLite read through its writers.
            let (_snapshot, store) = if standalone {
                env.snapshot_store()?
            } else {
                let snapshot = tempfile::tempdir()?;
                let database = snapshot.path().join(crate::env::DB_NAME);
                super::show_snapshot::backup(&env.loc.home.db, &database)?;
                let store = Store::open_read_only(&database, env.store_opts()?)?;
                (snapshot, store)
            };
            launch(env, &store, spec, true)
        }
        Query::QueueList {} => check::list(env),
        Query::QueueSchedule {} => check::schedule(env),
        Query::QueueLocks {} => check::locks(env),
        Query::QueueStatus {} => check::lifecycle::status(env),
        Query::Workers { repo } => worker::command(env, repo.as_deref(), Operation::List),
        Query::WorkerStatus { repo, name } => {
            worker::command(env, repo.as_deref(), Operation::Status { name })
        }
        Query::Destination { repo, name } => worker::command(
            env,
            repo.as_deref(),
            Operation::Destination {
                name,
                rebind: false,
            },
        ),
        Query::Selection { repo, name } => worker::command(
            env,
            repo.as_deref(),
            Operation::Tick {
                name,
                dry_run: true,
            },
        ),
        Query::CleanupPlan(spec) => cleanup(env, &spec, true),
        Query::RepositoryId { checkout } => {
            let store = Store::open_read_only(&env.loc.home.db, env.store_opts()?)?;
            let id = store.read(None, |c| c.repository_id(&checkout))?;
            Ok(Out::Data(serde_json::to_value(id)?))
        }
        Query::Dashboard {
            checkout,
            wait_change,
            timeout,
        } => {
            if timeout.is_some() && wait_change.is_none() {
                return Err(bad_args("--timeout requires --wait-change"));
            }
            dashboard::dashboard(
                env,
                checkout.as_ref(),
                wait_change.as_deref(),
                timeout.as_deref(),
            )
        }
        Query::ImportLookup { old_id, source } => {
            let store = crate::env::read_installation()?;
            let issue = store.read(None, |c| {
                c.lookup_imported_issue(&old_id, source.as_deref())
            })?;
            Ok(Out::Text(issue.id.clone(), serde_json::to_value(issue)?))
        }
        Query::Automation {} => automation(env).map(Out::Data),
    }?;
    Ok(project(out))
}

pub(super) fn action(
    env: &Env,
    a: Action,
    completed: Vec<check::CheckView>,
    r: &Renderer,
) -> Result<Projection> {
    let out = match a {
        Action::Launch(spec) => launch(env, &env.store()?, spec, false),
        Action::Attach { id, run } => run::attach_run(env, &id, run.as_deref()),
        Action::Send { id, text } => run::send(env, &id, &text),
        Action::Reap {} => run::reap(env),
        Action::Cleanup(spec) => cleanup(env, &spec, false),
        Action::StartQueue { pause, no_gc } => check::lifecycle::start(env, &pause, no_gc),
        Action::StopQueue { force } => check::lifecycle::stop(
            env,
            force,
            matches!(r.format, crate::render::Format::Pretty),
        ),
        Action::ReviveQueue {} => {
            check::lifecycle::revive(env)?;
            Ok(Out::Silent(Value::Null))
        }
        Action::UnlockQueue {} => check::unlock(env),
        Action::Check {
            id,
            all,
            watch,
            dry_run,
            no_gc,
        } => check::lifecycle::run(
            env,
            check::CheckArgs {
                id,
                all,
                watch: watch.map(|pause| (!pause.is_empty()).then_some(pause)),
                dry_run,
                no_gc,
            },
            completed,
            r,
        ),
        Action::StartWorkers {
            repo,
            names,
            query,
            slots,
        } => worker::command(
            env,
            repo.as_deref(),
            Operation::Start {
                names,
                query,
                slots,
            },
        ),
        Action::StopWorkers { repo, names, all } => {
            worker::command(env, repo.as_deref(), Operation::Stop { names, all })
        }
        Action::Tick { repo, name } => worker::command(
            env,
            repo.as_deref(),
            Operation::Tick {
                name,
                dry_run: false,
            },
        ),
        Action::Rebind { repo, name } => worker::command(
            env,
            repo.as_deref(),
            Operation::Destination { name, rebind: true },
        ),
        Action::Forget { repo, name } => {
            worker::command(env, repo.as_deref(), Operation::Forget { name })
        }
    }?;
    Ok(project(out))
}
