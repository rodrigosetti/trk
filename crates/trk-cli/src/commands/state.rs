use trk_app::tracking::lifecycle::Change;
use trk_core::{Code, Error, Result};

use crate::Cmd;
use crate::env::Env;
use crate::render::Out;
use crate::server::write;

pub(super) fn run(env: &Env, cmd: Cmd) -> Result<Out> {
    env.actor()?;
    match cmd {
        Cmd::Close {
            id,
            abandoned,
            message,
            force,
            dry_run,
        } => {
            let reason = if abandoned { "abandoned" } else { "done" };
            let out = write(
                env,
                Change::Close {
                    id,
                    abandoned,
                    message,
                    force,
                },
                dry_run,
            )?;
            let id = out["id"]
                .as_str()
                .ok_or_else(|| Error::new(Code::Internal, "close response missing issue ID"))?;
            let action = if dry_run { "Would close" } else { "Closed" };
            Ok(Out::Text(format!("{action} {id} as {reason}."), out))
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
            if gate.is_none() && (on_pass.is_some() || every.is_some()) {
                return Err(trk_core::error::bad_args(
                    "manual waits reject --on-pass and --every; use only --reason",
                ));
            }
            let gate = if let Some(gate) = gate {
                if force {
                    return Err(trk_core::error::bad_args(
                        "named gates do not accept --force",
                    ));
                }
                Some(crate::gates::submission(
                    env,
                    &id,
                    gate,
                    params,
                    script_file.as_deref(),
                    on_pass.as_deref(),
                    every,
                )?)
            } else {
                None
            };
            write(
                env,
                Change::Wait {
                    id,
                    gate,
                    reason,
                    force,
                },
                dry_run,
            )
            .map(Out::Issue)
        }
        Cmd::Reopen { id, message } => {
            write(env, Change::Reopen { id, message }, false).map(Out::Issue)
        }
        _ => unreachable!(),
    }
}
