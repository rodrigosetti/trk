use trk_app::tracking::lifecycle::Change;
use trk_core::{Code, Error, Result};

use crate::Cmd;
use crate::env::Env;
use crate::render::{Out, Renderer};
use crate::server::write;

use super::receipt::Receipt;

pub(super) fn run(env: &Env, cmd: Cmd, renderer: &Renderer) -> Result<Out> {
    env.actor()?;
    match cmd {
        Cmd::Close {
            id,
            abandoned,
            message,
            force,
            dry_run,
            full,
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
            if out["id"].as_str().is_none() {
                return Err(Error::new(
                    Code::Internal,
                    "close response missing issue ID",
                ));
            }
            let action = if dry_run { "Would close" } else { "Closed" };
            Ok(Receipt { renderer, full }.issue(out, action, reason))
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
            full,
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
            let issue = write(
                env,
                Change::Wait {
                    id,
                    gate,
                    reason,
                    force,
                },
                dry_run,
            )?;
            let action = if dry_run {
                "Would wait on"
            } else {
                "Waiting on"
            };
            let outcome = issue["waiting"]["gate"].as_str().map_or_else(
                || "manual decision".to_owned(),
                |name| format!("gate {name}"),
            );
            Ok(Receipt { renderer, full }.issue(issue, action, &outcome))
        }
        Cmd::Reopen { id, message, full } => write(env, Change::Reopen { id, message }, false)
            .map(|issue| Receipt { renderer, full }.issue(issue, "Reopened", "open")),
        _ => unreachable!(),
    }
}
