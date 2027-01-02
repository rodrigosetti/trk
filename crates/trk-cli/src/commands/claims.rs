use trk_app::tracking::lifecycle::{Change, Worktree};
use trk_core::{Code, Error, Result};

use crate::Cmd;
use crate::env::Env;
use crate::render::{Out, Renderer};
use crate::server::write;

use super::receipt::{Receipt, lease as lease_outcome};

pub(super) fn run(env: &Env, cmd: Cmd, renderer: &Renderer) -> Result<Out> {
    env.actor()?;
    match cmd {
        Cmd::Claim {
            id,
            lease,
            worktree,
            force,
            full,
        } => {
            let worktree = match worktree {
                Some(path) => Some(Worktree::Explicit(
                    trk_core::repository::worktree_path(&std::path::absolute(path)?)?
                        .into_os_string()
                        .into_string()
                        .map_err(|_| trk_core::error::bad_args("worktree path must be UTF-8"))?,
                )),
                None => env.loc.git.as_ref().map(|git| Worktree::Implicit {
                    primary: git.primary.to_string_lossy().into_owned(),
                    toplevel: git.toplevel.to_string_lossy().into_owned(),
                }),
            };
            let issue = write(
                env,
                Change::Claim {
                    id,
                    lease,
                    worktree,
                    force,
                },
                false,
            )?;
            let outcome = lease_outcome(&issue["claim"]).into_owned();
            Ok(Receipt { renderer, full }.issue(issue, "Claimed", &outcome))
        }
        Cmd::Release {
            id,
            force,
            message,
            full,
        } => write(env, Change::Release { id, force, message }, false)
            .map(|issue| Receipt { renderer, full }.issue(issue, "Released", "open")),
        Cmd::Renew { id, lease, full } => {
            let claim = write(
                env,
                Change::Renew {
                    id: id.clone(),
                    lease,
                },
                false,
            )?;
            if claim["issue_id"].as_str().is_none() {
                return Err(Error::new(
                    Code::Internal,
                    "renewal response missing issue ID",
                ));
            }
            let outcome = lease_outcome(&claim).into_owned();
            let action = if claim["lease_until"].is_null() {
                "No renewal needed for"
            } else {
                "Renewed"
            };
            Ok(Receipt { renderer, full }.related(env, claim, &id, action, &outcome))
        }
        _ => unreachable!(),
    }
}
