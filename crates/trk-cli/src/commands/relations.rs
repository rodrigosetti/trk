use serde::Deserialize;
use trk_app::tracking::issues::Change;
use trk_core::error::Result;

use crate::Cmd;
use crate::env::Env;
use crate::render::Out;

use crate::{DepCmd, server};

pub(super) fn run(env: &Env, cmd: Cmd) -> Result<Out> {
    env.actor()?;
    let (mut message, change, changed) = match cmd {
        Cmd::Dep {
            cmd: DepCmd::Add(args),
        } => {
            let (blocker, dependent) = args.endpoints()?;
            (
                format!("{blocker} is a blocker for {dependent}"),
                Change::DepAdd {
                    blocker,
                    blocked: dependent,
                },
                Some("added"),
            )
        }
        Cmd::Dep {
            cmd: DepCmd::Remove(args),
        } => {
            let (blocker, dependent) = args.endpoints()?;
            (
                format!("{blocker} is no longer a blocker for {dependent}"),
                Change::DepRemove {
                    blocker,
                    blocked: dependent,
                },
                None,
            )
        }
        Cmd::Link { id, url, label } => (
            format!("linked {id} to {}", url.trim()),
            Change::Link { id, url, label },
            Some("changed"),
        ),
        Cmd::Unlink { id, url } => (
            format!("unlinked {id} from {}", url.trim()),
            Change::Unlink { id, url },
            None,
        ),
        _ => unreachable!(),
    };
    let result = server::write(env, change, false)?;
    if let Some(key) = changed
        && !bool::deserialize(&result[key])?
    {
        message.push_str(" (already present)");
    }
    Ok(Out::Text(message, result))
}
