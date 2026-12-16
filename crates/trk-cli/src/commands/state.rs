use trk_core::error::Result;

use crate::Cmd;
use crate::env::Env;
use crate::render::Out;

use super::{SHOWN, show_one, with_open};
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
            let reason = if abandoned { "abandoned" } else { "done" };
            let out = with_open(env, |s| {
                s.write(&actor, dry_run, |c| {
                    c.close(&id, reason, message.as_deref(), force)?;
                    c.show(&id, SHOWN)
                })
            })?;
            if !dry_run {
                let _ = crate::run::mark_closed_issue(env, &id);
            }
            let action = if dry_run { "Would close" } else { "Closed" };
            Ok(Out::Text(
                format!(
                    "{action} {} as {reason}.",
                    out["id"].as_str().unwrap_or(&id)
                ),
                out,
            ))
        }
        Cmd::Wait {
            id,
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
            if gate.is_none() && (on_pass.is_some() || every.is_some()) {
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
                let (gate, selected) = crate::gates::accept(
                    env,
                    &id,
                    &gate,
                    crate::gates::Parameters::Cli(params),
                    script_file.as_deref(),
                    on_pass.as_deref(),
                    every.as_deref(),
                )?;
                return with_open(selected.as_ref().unwrap_or(env), |s| {
                    s.write(&actor, dry_run, |c| {
                        gate.write(c, reason.as_deref().unwrap_or_default())?;
                        c.show(&id, SHOWN)
                    })
                    .map(Out::Issue)
                });
            }
            let opts = WaitOpts { reason, force };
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
