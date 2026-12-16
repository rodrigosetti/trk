use trk_app::tracking::lifecycle::{Change, Worktree};
use trk_core::{Code, Error, Result};

use crate::Cmd;
use crate::env::Env;
use crate::render::Out;
use crate::server::write;

pub(super) fn run(env: &Env, cmd: Cmd) -> Result<Out> {
    env.actor()?;
    match cmd {
        Cmd::Claim {
            id,
            lease,
            worktree,
            force,
        } => {
            let worktree = match worktree {
                Some(path) => Some(Worktree::Explicit(
                    std::fs::canonicalize(&path)
                        .unwrap_or(path)
                        .to_string_lossy()
                        .into_owned(),
                )),
                None => env.loc.git.as_ref().map(|git| Worktree::Implicit {
                    primary: git.primary.to_string_lossy().into_owned(),
                    toplevel: git.toplevel.to_string_lossy().into_owned(),
                }),
            };
            write(
                env,
                Change::Claim {
                    id,
                    lease,
                    worktree,
                    force,
                },
                false,
            )
            .map(Out::Issue)
        }
        Cmd::Release { id, force, message } => {
            write(env, Change::Release { id, force, message }, false).map(Out::Issue)
        }
        Cmd::Renew { id, lease } => {
            let claim = write(env, Change::Renew { id, lease }, false)?;
            let id = claim["issue_id"]
                .as_str()
                .ok_or_else(|| Error::new(Code::Internal, "renewal response missing issue ID"))?;
            let until = claim["lease_until"].as_str().unwrap_or("(no lease)");
            Ok(Out::Text(format!("{id} lease until {until}"), claim))
        }
        _ => unreachable!(),
    }
}
