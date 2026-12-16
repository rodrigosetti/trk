mod agents;
mod claims;
mod create;
mod edit;
mod epic;
mod fields;
mod herdr;
mod history;
pub(crate) mod import;
mod install;
mod list;
mod observe;
mod project;
mod relations;
mod repo;
mod show;
pub(crate) mod show_snapshot;
mod state;
mod upgrade;

use std::io::Read;

use trk_core::error::{Result, bad_args};
use trk_core::repository::Checkout;
use trk_core::view::With;

use crate::env::Env;
use crate::render::{Format, Out, Renderer};
use crate::{Cmd, Global, HerdrCmd, ImportCmd, QueueCmd, check, dashboard, gc, herdr_ui, run};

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

fn with_open<T>(env: &Env, f: impl FnOnce(&mut trk_core::Store) -> Result<T>) -> Result<T> {
    let mut s = env.store()?;
    f(&mut s)
}

const SHOWN: With = With {
    deps: true,
    notes: false,
    events: false,
    claims: false,
};

fn show_one(env: &Env, store: &trk_core::Store, id: &str) -> Result<Out> {
    let actor = env.actor.clone();
    Ok(Out::Issue(
        store.read(actor.as_deref(), |c| c.show(id, SHOWN))?,
    ))
}

pub(super) fn dispatch(
    g: &Global,
    cmd: Cmd,
    completed: Vec<check::CheckView>,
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
            ImportCmd::Lookup { old_id, source } => {
                let store = crate::env::read_installation()?;
                let issue =
                    store.read(None, |c| c.lookup_imported_issue(old_id, source.as_deref()))?;
                Ok(Out::Text(issue.id.clone(), serde_json::to_value(issue)?))
            }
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
            cmd: crate::ServerCmd::Stop,
        } => return crate::server::stop(),
        _ => {}
    }
    // The mod is machine-wide: installing and removing it need no project.
    let cmd = match cmd {
        Cmd::Herdr {
            cmd: HerdrCmd::Install { if_installed },
        } => {
            return herdr_ui::install(
                &herdr_ui::app_home(),
                herdr_ui::InstallOpts { if_installed },
            );
        }
        Cmd::Herdr {
            cmd: HerdrCmd::Uninstall { force },
        } => return herdr_ui::uninstall(&herdr_ui::app_home(), force),
        cmd => cmd,
    };
    let readonly = matches!(
        &cmd,
        Cmd::Gates { .. }
            | Cmd::Tag { .. }
            | Cmd::Observe { .. }
            | Cmd::Repo {
                cmd: crate::RepoCmd::List
            }
            | Cmd::Worker {
                cmd: crate::WorkerCmd::Destination { rebind: false, .. },
                ..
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
        | Cmd::Whoami { repo }
        | Cmd::Agent { repo, .. } => repo.as_deref().map(Checkout::discover).transpose()?,
        _ => None,
    };
    let env = if matches!(
        cmd,
        Cmd::Queue { .. } | Cmd::Wait { .. } | Cmd::Gates { .. } | Cmd::Server { .. }
    ) || (matches!(
        cmd,
        Cmd::Dashboard {
            terminal: false,
            ..
        }
    ) && r.format == Format::Pretty)
    {
        Env::installation(g)?
    } else if readonly {
        Env::new_readonly(g)?
    } else if let Some(checkout) = &checkout {
        Env::new_with_repository(g, checkout)?
    } else {
        Env::new(g)?
    };
    if !readonly {
        // This dispatch is called only by main, before source SQLite connections.
        // Runtime configuration reloads must not take these process-wide file locks.
        show_snapshot::check_upgrade(&env.loc.home.db).map_err(|error| {
            if matches!(cmd, Cmd::Server { .. } | Cmd::Dashboard { .. })
                && matches!(error.code(), trk_core::Code::UnsupportedDatabase | trk_core::Code::NewerDatabase)
            {
                error.with_hint("Check TRK_HOME. Use the matching binary to run `trk server stop` and `trk backup /path/to/copy.db`; preserve the entire home. For project storage use `trk import plan --help` offline. Do not downgrade or edit the schema.")
            } else {
                error
            }
        })?;
    }
    match cmd {
        Cmd::Install { .. } | Cmd::Upgrade { .. } | Cmd::Graph(_) | Cmd::Import { .. } => {
            unreachable!()
        }
        Cmd::Repo { cmd } => repo::run(&env, cmd),
        Cmd::Herdr {
            cmd: HerdrCmd::Open { split, space },
        } => herdr::open(&env, split, space),
        Cmd::Herdr { .. } => unreachable!(),
        Cmd::List { .. } | Cmd::Ready { .. } => list::run(&env, cmd),
        Cmd::Show { .. } => show::run(&env, cmd),
        Cmd::Observe {
            target,
            timeout,
            observer,
        } => observe::run(&env, &target, &timeout, observer.as_deref()),
        Cmd::Create { .. } => create::run(&env, cmd, checkout),
        Cmd::Edit { .. } => edit::run(&env, cmd, checkout),
        Cmd::Fields {
            repo: _,
            issue_type,
            verbose,
        } => {
            if let Some(checkout) = &checkout {
                env.store()?.read(None, |c| c.repository_id(checkout))?;
            }
            fields::run(&env, issue_type.as_deref(), verbose)
        }
        Cmd::Gates { issue } => crate::gates::run(&env, &issue),
        Cmd::Epic { cmd } => epic::run(&env, cmd, r),
        Cmd::Tag {
            cmd: crate::TagCmd::List,
        } => {
            let tags: Vec<_> = env
                .user
                .tags
                .iter()
                .map(|(name, description)| {
                    serde_json::json!({ "name": name, "description": description })
                })
                .collect();
            Ok(Out::Text(r.tags(&env.user.tags), serde_json::json!(tags)))
        }
        Cmd::Claim { .. } | Cmd::Release { .. } | Cmd::Renew { .. } => claims::run(&env, cmd),
        Cmd::Close { .. } | Cmd::Wait { .. } | Cmd::Reopen { .. } => state::run(&env, cmd),
        Cmd::Note { .. } | Cmd::Log { .. } => history::run(&env, cmd),
        Cmd::Dep { .. } | Cmd::Link { .. } | Cmd::Unlink { .. } => relations::run(&env, cmd),
        Cmd::Resume {
            id,
            message,
            message_option,
            chat_reply,
            allow_pass_wake,
            start_if_gone,
            expect_wait_id,
        } => {
            let message = message.or(message_option).expect("clap requires a message");
            if chat_reply {
                crate::chat_resume::resume(&env, &id, &message)
            } else {
                run::resume(
                    &env,
                    &id,
                    &message,
                    allow_pass_wake,
                    start_if_gone,
                    expect_wait_id.as_deref(),
                )
            }
        }
        Cmd::Queue {
            cmd: None | Some(QueueCmd::List),
        } => check::list(&env),
        Cmd::Queue {
            cmd: Some(QueueCmd::Schedule),
        } => check::schedule(&env, r),
        Cmd::Queue {
            cmd: Some(QueueCmd::Start { pause, no_gc }),
        } => check::lifecycle::start(&env, &pause, no_gc),
        Cmd::Queue {
            cmd: Some(QueueCmd::Supervise),
        } => check::supervisor::run(&env),
        Cmd::Queue {
            cmd: Some(QueueCmd::Stop),
        } => check::lifecycle::stop(&env),
        Cmd::Queue {
            cmd: Some(QueueCmd::Status),
        } => check::lifecycle::status(&env),
        Cmd::Queue {
            cmd: Some(QueueCmd::Log { follow, lines }),
        } => check::lifecycle::log(&env, follow, lines),
        Cmd::Queue {
            cmd:
                Some(QueueCmd::Run {
                    id,
                    all,
                    watch,
                    dry_run,
                    no_gc,
                }),
        } => check::lifecycle::run(
            &env,
            check::CheckArgs {
                id,
                all,
                watch,
                dry_run,
                no_gc,
            },
            completed,
            r,
        ),
        Cmd::Queue {
            cmd: Some(QueueCmd::Unlock),
        } => check::unlock(&env),
        Cmd::Gc {
            ids,
            dry_run,
            abandoned,
            older_than,
            legacy_hc,
        } => gc::run(
            &env,
            ids,
            dry_run,
            abandoned,
            older_than.as_deref(),
            legacy_hc,
        ),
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
        } => run::run(
            &env,
            run::RunArgs {
                id,
                query,
                limit,
                agent,
                harness,
                model,
                foreground,
                print,
                note,
                dry_run,
                full,
            },
        ),
        Cmd::Worker { repo, cmd } => crate::worker::command(&env, repo.as_deref(), cmd),
        Cmd::Sessions => run::sessions(&env),
        Cmd::Runs { id } => run::history(&env, &id),
        Cmd::Server { cmd } => crate::server::command(env, r, cmd),
        Cmd::Dashboard {
            repo,
            terminal,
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
            if !terminal && r.format == Format::Pretty {
                if revive_queue {
                    check::lifecycle::revive(&env)?;
                }
                return crate::server::dashboard(env, r, checkout.as_ref(), no_open, tailscale);
            }
            dashboard::dashboard(
                &env,
                checkout.as_ref(),
                r.format != Format::Pretty,
                wait_change.as_deref(),
                timeout.as_deref(),
                revive_queue,
            )
        }
        Cmd::Attach { id, run } => run::attach_run(&env, &id, run.as_deref()),
        Cmd::Send { id, text } => run::send(&env, &id, &text),
        Cmd::Reap => run::reap(&env),
        Cmd::Session { .. } => unreachable!(),
        Cmd::Agent { cmd, .. } => agents::agent_cmd(&env, cmd),
        Cmd::Whoami { .. } => project::whoami(&env, checkout.as_ref()),
        Cmd::Backup { path } => project::backup(&env, &path),
    }
}
