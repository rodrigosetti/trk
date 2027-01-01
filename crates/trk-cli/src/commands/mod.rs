mod agents;
mod claims;
mod create;
mod edit;
mod epic;
mod fields;
mod history;
pub(crate) mod import;
mod install;
mod issues;
mod lifecycle;
mod list;
mod observe;
mod project;
mod queries;
mod receipt;
mod relations;
mod repo;
mod runtime;
mod show;
pub(crate) mod show_snapshot;
mod state;
pub(crate) mod tracking;
mod upgrade;

pub(super) use runtime::automation;
use std::io::Read;

use trk_app::tracking::runtime::{Action, Cleanup, Launch, Query};
use trk_core::error::{Result, bad_args};
use trk_core::repository::Checkout;
use trk_core::view::With;

use crate::env::Env;
use crate::render::{Format, Out, Renderer};
use crate::{Cmd, Global, ImportCmd, QueueCmd, WorkerCmd, check, dashboard, run, server};

fn blocker_mode(mode: &str) -> Result<trk_core::model::BlockerMode> {
    trk_core::model::BlockerMode::parse(mode)
        .ok_or_else(|| bad_args("--blocker-mode must be all or any"))
}

/// A value given as text, `@file`, or `@-` for stdin.
fn read_value(v: &str) -> Result<String> {
    if let Some(p) = v.strip_prefix('@') {
        if p == "-" {
            let mut s = String::new();
            std::io::stdin().read_to_string(&mut s)?;
            return Ok(s.trim_end_matches('\n').to_string());
        }
        return std::fs::read_to_string(p)
            .map(|s| s.trim_end_matches('\n').to_string())
            .map_err(|e| bad_args(format!("cannot read {p}: {e}")));
    }
    Ok(v.to_string())
}

const SHOWN: With = With {
    deps: true,
    notes: false,
    events: false,
    claims: false,
};

pub(super) fn dispatch(
    g: &Global,
    cmd: Cmd,
    completed: &[check::CheckView],
    r: &Renderer,
) -> Result<Out> {
    if matches!(cmd, Cmd::Install { .. }) {
        return install::run(g, cmd);
    }
    if let Cmd::Import { cmd } = &cmd {
        return match cmd {
            ImportCmd::Plan {
                sources,
                output,
                legacy_binary,
                publication_review,
            } => import::plan(
                sources,
                output,
                legacy_binary,
                publication_review.as_deref(),
            ),
            ImportCmd::Lookup { old_id, source } => server::query(
                &Env::installation(g)?,
                Query::ImportLookup {
                    old_id: old_id.clone(),
                    source: source.clone(),
                },
                false,
            )
            .map(server::output),
            ImportCmd::Apply { plan }
            | ImportCmd::Verify { plan }
            | ImportCmd::Activate { plan }
            | ImportCmd::Rollback { plan }
            | ImportCmd::Keep { plan } => import::run(g, cmd, plan),
        };
    }
    if let Cmd::Upgrade {
        bundle,
        from,
        minimal,
        candidate,
        apply,
        accept,
    } = &cmd
    {
        if let Some(path) = apply {
            return upgrade::apply(g, path, accept.as_deref());
        }
        return upgrade::run(
            g,
            bundle.as_deref(),
            from.as_deref(),
            *minimal,
            candidate.as_deref(),
        );
    }
    // Diagnosis and shutdown must work even with broken config or storage.
    match cmd {
        Cmd::Server {
            cmd: crate::ServerCmd::Logs,
        } => return crate::server::logs(),
        Cmd::Server {
            cmd: crate::ServerCmd::Stop { force },
        } => return crate::server::stop(force, r),
        _ => {}
    }
    let readonly = matches!(
        &cmd,
        Cmd::Tag { .. }
            | Cmd::Observe { .. }
            | Cmd::Repo {
                cmd: crate::RepoCmd::List
            }
    );
    let checkout = match &cmd {
        Cmd::Agent {
            repo: Some(_),
            cmd: crate::AgentCmd::Preview { issue: Some(_), .. },
        } => return Err(bad_args("--issue uses its stored repository; omit --repo")),
        Cmd::Create { repo, .. }
        | Cmd::Edit { repo, .. }
        | Cmd::Fields { repo, .. }
        | Cmd::Whoami { repo, .. }
        | Cmd::Agent { repo, .. } => repo.as_deref().map(Checkout::discover).transpose()?,
        _ => None,
    };
    let env = if matches!(
        cmd,
        Cmd::Queue { .. }
            | Cmd::Wait { .. }
            | Cmd::Gates { .. }
            | Cmd::Adopt { .. }
            | Cmd::Server { .. }
            | Cmd::Dashboard { .. }
            | Cmd::Run { .. }
            | Cmd::Sessions
            | Cmd::Worker { .. }
            | Cmd::Gc { .. }
            | Cmd::Attach { .. }
            | Cmd::Send { .. }
            | Cmd::Reap
            | Cmd::Whoami {
                compact: true,
                repo: None,
            }
    ) {
        Env::installation(g)?
    } else if readonly {
        Env::new_readonly(g)?
    } else if let Some(checkout) = &checkout {
        Env::new_with_repository(g, checkout)?
    } else {
        Env::new(g)?
    };
    execute(g, cmd, completed, r, env, checkout)
}

fn execute(
    g: &Global,
    cmd: Cmd,
    completed: &[check::CheckView],
    r: &Renderer,
    env: Env,
    checkout: Option<Checkout>,
) -> Result<Out> {
    let query = |q| server::query(&env, q, r.color).map(server::output);
    let action = |a| server::action(&env, a, r.color, completed);
    match cmd {
        Cmd::Install { .. } | Cmd::Upgrade { .. } | Cmd::Graph(_) | Cmd::Import { .. } => {
            unreachable!()
        }
        Cmd::Repo { cmd } => repo::run(&env, cmd),
        Cmd::List { .. } | Cmd::Ready { .. } => list::run(&env, cmd),
        Cmd::Show { .. } => show::run(&env, cmd),
        Cmd::Observe {
            target,
            timeout,
            observer,
        } => observe::run(&env, &target, &timeout, observer.as_deref()),
        Cmd::Create { .. } => create::run(&env, cmd, checkout, r),
        Cmd::Edit { .. } => edit::run(&env, cmd, checkout, r),
        Cmd::Fields {
            repo: _,
            issue_type,
            verbose,
        } => fields::run(&env, checkout, issue_type, verbose),
        // Local maintenance, like import: never autostart automation for adoption.
        Cmd::Adopt {
            issue,
            target,
            branch,
            base,
            dry_run,
        } => crate::adopt::run(
            &env,
            &issue,
            target.as_deref(),
            branch.as_deref(),
            base.as_deref(),
            dry_run,
        ),
        Cmd::Gates { issue } => crate::gates::run(&env, &issue),
        Cmd::Epic { cmd } => epic::run(&env, cmd, r),
        Cmd::Tag {
            cmd: crate::TagCmd::List,
        } => queries::tags(&env, r),
        Cmd::Claim { .. } | Cmd::Release { .. } | Cmd::Renew { .. } => claims::run(&env, cmd, r),
        Cmd::Close { .. } | Cmd::Wait { .. } | Cmd::Reopen { .. } => state::run(&env, cmd, r),
        Cmd::Note { .. } | Cmd::Log { .. } => history::run(&env, cmd, r),
        Cmd::Dep { .. } | Cmd::Link { .. } | Cmd::Unlink { .. } => relations::run(&env, cmd, r),
        Cmd::Resume { .. } => tracking::resume(&env, cmd, r),
        Cmd::Queue { cmd } => queue(&env, cmd.unwrap_or(QueueCmd::List), r, completed),
        Cmd::Gc {
            ids,
            dry_run,
            abandoned,
            older_than,
            legacy_hc,
        } => {
            let cleanup = Cleanup {
                ids,
                abandoned,
                older_than,
                legacy_hc,
            };
            if dry_run {
                query(Query::CleanupPlan(cleanup))
            } else {
                action(Action::Cleanup(cleanup))
            }
        }
        Cmd::Run {
            note,
            id,
            query,
            limit,
            agent,
            harness,
            model,
            foreground,
            print,
            dry_run,
            full,
        } => {
            let launch = Launch {
                id,
                query,
                limit,
                agent,
                harness,
                model,
                foreground,
                print,
                note,
                full,
            };
            if dry_run {
                server::query(&env, Query::Preview(launch), r.color).map(server::output)
            } else {
                action(Action::Launch(launch))
            }
        }
        Cmd::Worker { repo, cmd } => worker(&env, repo, cmd, r, completed),
        Cmd::Sessions => query(Query::Sessions {}),
        Cmd::Runs { id } => run::history(&env, &id),
        Cmd::Server { cmd } => crate::server::command(env, r, &cmd),
        Cmd::Dashboard {
            repo,
            no_open,
            tailscale,
            wait_change,
            timeout,
            revive_queue,
        } => {
            if wait_change.is_some() && !g.json {
                return Err(bad_args("--wait-change requires --json"));
            }
            if timeout.is_some() && wait_change.is_none() {
                return Err(bad_args("--timeout requires --wait-change"));
            }
            if tailscale && r.format != Format::Pretty {
                return Err(bad_args("--tailscale requires pretty output"));
            }
            if no_open && r.format != Format::Pretty {
                return Err(bad_args("--no-open requires pretty output"));
            }
            let checkout = repo.as_deref().map(Checkout::discover).transpose()?;
            if revive_queue {
                if let Some(timeout) = &timeout {
                    trk_core::config::parse_duration(timeout)?;
                }
                action(Action::ReviveQueue {})?;
            }
            if r.format == Format::Pretty {
                return server::dashboard(env, r, checkout.as_ref(), no_open, tailscale);
            }
            dashboard::client(&env, checkout, wait_change, timeout.as_deref())
        }
        Cmd::Attach { id, run } => action(Action::Attach { id, run }),
        Cmd::Send { id, text } => action(Action::Send { id, text }),
        Cmd::Reap => action(Action::Reap {}),
        Cmd::Session { .. } => unreachable!(),
        Cmd::Agent { cmd, .. } => agents::agent_cmd(&env, cmd, checkout),
        Cmd::Whoami { compact, .. } => project::whoami(&env, checkout, compact),
        Cmd::Backup { path } => {
            show_snapshot::check_upgrade(&env.loc.home.db)?;
            project::backup(&env, &path)
        }
    }
}

fn queue(env: &Env, cmd: QueueCmd, r: &Renderer, completed: &[check::CheckView]) -> Result<Out> {
    let query = |q| server::query(env, q, r.color).map(server::output);
    let action = |a| server::action(env, a, r.color, completed);
    match cmd {
        QueueCmd::List => query(Query::QueueList {}),
        QueueCmd::Schedule => query(Query::QueueSchedule {}),
        QueueCmd::Locks => query(Query::QueueLocks {}),
        QueueCmd::Start { pause, no_gc } => action(Action::StartQueue { pause, no_gc }),
        QueueCmd::Stop { force } => action(Action::StopQueue { force }),
        QueueCmd::Status => query(Query::QueueStatus {}),
        QueueCmd::Log { follow, lines } => check::lifecycle::log(env, follow, lines),
        QueueCmd::Run {
            id,
            all,
            watch,
            dry_run,
            no_gc,
        } => action(Action::Check {
            id,
            all,
            watch,
            dry_run,
            no_gc,
        }),
        QueueCmd::Unlock => action(Action::UnlockQueue {}),
    }
}

fn worker(
    env: &Env,
    repo: Option<std::path::PathBuf>,
    cmd: WorkerCmd,
    r: &Renderer,
    completed: &[check::CheckView],
) -> Result<Out> {
    let query = |q| server::query(env, q, r.color).map(server::output);
    let action = |a| server::action(env, a, r.color, completed);
    match cmd {
        WorkerCmd::List => query(Query::Workers { repo }),
        WorkerCmd::Start {
            names,
            query,
            slots,
        } => action(Action::StartWorkers {
            repo,
            names,
            query,
            slots,
        }),
        WorkerCmd::Stop { names, all } => action(Action::StopWorkers { repo, names, all }),
        WorkerCmd::Status { name } => query(Query::WorkerStatus { repo, name }),
        WorkerCmd::Destination {
            name,
            rebind: false,
        } => query(Query::Destination { repo, name }),
        WorkerCmd::Destination { name, rebind: true } => action(Action::Rebind { repo, name }),
        WorkerCmd::Forget { name } => action(Action::Forget { repo, name }),
        WorkerCmd::Tick {
            name,
            dry_run: true,
        } => query(Query::Selection { repo, name }),
        WorkerCmd::Tick {
            name,
            dry_run: false,
        } => action(Action::Tick { repo, name }),
        WorkerCmd::Admit { name, resumption } => {
            if repo.is_some() {
                return Err(bad_args("admission uses the saved worker identity"));
            }
            show_snapshot::check_upgrade(&env.loc.home.db)?;
            if let Some(seq) = resumption {
                return check::continue_worker(env, &name, seq);
            }
            crate::worker::admit(env, &name)
        }
    }
}
