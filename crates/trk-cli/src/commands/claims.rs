use trk_core::error::Result;

use crate::Cmd;
use crate::env::Env;
use crate::render::Out;

use super::{show_one, with_open};
use trk_core::ops::ClaimOpts;

pub(super) fn run(env: &Env, cmd: Cmd) -> Result<Out> {
    match cmd {
        Cmd::Claim {
            id,
            lease,
            worktree,
            force,
        } => {
            let actor = env.actor()?.to_string();
            let lease = lease
                .map(|l| trk_core::config::parse_duration(&l))
                .transpose()?;
            let explicit = worktree.map(|p| {
                std::fs::canonicalize(&p)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .to_string()
            });
            with_open(env, |s| {
                s.write(&actor, false, |c| {
                    let id = c.resolve_id(&id)?;
                    let worktree = match (explicit, &env.loc.git) {
                        (None, Some(_)) => c
                            .issue(&id)?
                            .repository_id
                            .map(|repo| c.repository(&repo))
                            .transpose()?
                            .and_then(|repo| env.here(&repo.checkout))
                            .map(|path| path.to_string_lossy().into_owned()),
                        (path, _) => path,
                    };
                    c.claim(
                        &id,
                        ClaimOpts {
                            lease,
                            force,
                            worktree,
                            host: trk_core::system::hostname().map(str::to_owned),
                            ..Default::default()
                        },
                    )
                    .map(|_| ())
                })?;
                show_one(env, s, &id)
            })
        }
        Cmd::Release { id, force, message } => {
            let actor = env.actor()?.to_string();
            with_open(env, |s| {
                s.write(&actor, false, |c| {
                    c.release_claim(&id, force, message.as_deref())
                })?;
                show_one(env, s, &id)
            })
        }
        Cmd::Renew { id, lease } => {
            let actor = env.actor()?.to_string();
            let lease = lease
                .map(|l| trk_core::config::parse_duration(&l))
                .transpose()?;
            with_open(env, |s| {
                let c = s.write(&actor, false, |c| c.renew(&id, lease))?;
                Ok(Out::Text(
                    format!(
                        "{} lease until {}",
                        c.issue_id,
                        c.lease_until.clone().unwrap_or_else(|| "(no lease)".into())
                    ),
                    serde_json::to_value(&c)?,
                ))
            })
        }
        _ => unreachable!(),
    }
}
