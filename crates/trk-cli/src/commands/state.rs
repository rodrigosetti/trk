use trk_core::error::Result;

use crate::Cmd;
use crate::env::Env;
use crate::render::Out;

use super::{SHOWN, read_value, show_one, with_open};
use trk_core::model::OnPass;
use trk_core::ops::WaitOpts;

pub(super) fn run(env: &Env, cmd: Cmd) -> Result<Out> {
    match cmd {
        Cmd::Close {
            id,
            abandoned,
            message,
            force,
            dry_run,
        } => {
            let actor = env.actor()?.to_string();
            let out = with_open(env, |s| {
                s.write(&actor, dry_run, |c| {
                    let reason = if abandoned { "abandoned" } else { "done" };
                    c.close(&id, reason, message.as_deref(), force)?;
                    c.show(&id, SHOWN)
                })
                .map(Out::Issue)
            })?;
            if !dry_run {
                let _ = crate::run::mark_closed_issue(env, &id);
            }
            Ok(out)
        }
        Cmd::Wait {
            id,
            condition,
            gate,
            params,
            script_file,
            on_pass,
            every,
            reason,
            force,
            dry_run,
        } => {
            let actor = env.actor()?.to_string();
            if condition.is_none() && gate.is_none() && (on_pass.is_some() || every.is_some()) {
                return Err(trk_core::error::bad_args(
                    "manual waits reject --on-pass and --every; use only --reason",
                ));
            }
            if let Some(gate) = gate {
                if force {
                    return Err(trk_core::error::bad_args(
                        "named gates do not accept --force",
                    ));
                }
                let gate = crate::gates::accept(
                    env,
                    &id,
                    &gate,
                    params,
                    script_file.as_deref(),
                    on_pass.as_deref(),
                    every.as_deref(),
                )?;
                return with_open(env, |s| {
                    s.write(&actor, dry_run, |c| {
                        c.wait_gated(&id, reason.as_deref().unwrap_or_default(), gate)?;
                        c.show(&id, SHOWN)
                    })
                    .map(Out::Issue)
                });
            }
            let opts = WaitOpts {
                check: condition.as_deref().map(read_value).transpose()?,
                on_pass: match on_pass.as_deref().unwrap_or("close") {
                    "wake" => OnPass::Wake,
                    "close" => OnPass::Close,
                    _ => unreachable!("clap validates --on-pass"),
                },
                interval: every
                    .map(|e| trk_core::config::parse_duration(&e))
                    .transpose()?,
                reason,
                force,
            };
            with_open(env, |s| {
                s.write(&actor, dry_run, |c| {
                    c.wait(&id, opts)?;
                    c.show(&id, SHOWN)
                })
                .map(Out::Issue)
            })
        }
        Cmd::Reopen { id, message } => {
            let actor = env.actor()?.to_string();
            with_open(env, |s| {
                s.write(&actor, false, |c| c.reopen(&id, message.as_deref()))?;
                show_one(env, s, &id)
            })
        }
        _ => unreachable!(),
    }
}
