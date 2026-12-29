use serde::Deserialize;
use trk_app::tracking::issues::Change;
use trk_core::error::Result;

use crate::Cmd;
use crate::env::Env;
use crate::render::{Out, Renderer};
use crate::{DepArgs, DepCmd, server};

use super::receipt::Receipt;

pub(super) fn run(env: &Env, cmd: Cmd, renderer: &Renderer) -> Result<Out> {
    env.actor()?;
    match cmd {
        Cmd::Dep {
            cmd: DepCmd::Add(args),
        } => dependency(env, args, true, renderer),
        Cmd::Dep {
            cmd: DepCmd::Remove(args),
        } => dependency(env, args, false, renderer),
        Cmd::Link {
            id,
            url,
            label,
            full,
        } => {
            let change = Change::Link {
                id: id.clone(),
                url: url.clone(),
                label,
            };
            let data = server::write(env, change, false)?;
            let changed = bool::deserialize(&data["changed"])?;
            let outcome = if changed {
                url.trim().to_owned()
            } else {
                format!("{} already present", url.trim())
            };
            let action = if changed { "Linked" } else { "Kept link on" };
            Ok(Receipt { renderer, full }.related(env, data, &id, action, &outcome))
        }
        Cmd::Unlink { id, url, full } => {
            let change = Change::Unlink {
                id: id.clone(),
                url: url.clone(),
            };
            let data = server::write(env, change, false)?;
            Ok(Receipt { renderer, full }.related(env, data, &id, "Unlinked", url.trim()))
        }
        _ => unreachable!(),
    }
}

fn dependency(env: &Env, args: DepArgs, add: bool, renderer: &Renderer) -> Result<Out> {
    let full = args.full;
    let outgoing = args.blocks.is_some();
    let (blocker, dependent) = args.endpoints()?;
    let change = if add {
        Change::DepAdd {
            blocker,
            blocked: dependent,
        }
    } else {
        Change::DepRemove {
            blocker,
            blocked: dependent,
        }
    };
    let data = server::write(env, change, false)?;
    let added = !add || bool::deserialize(&data["added"])?;
    let receipt = Receipt { renderer, full };
    if !receipt.pretty() {
        return Ok(Out::Data(data));
    }
    let (key, direction, other) = if outgoing {
        ("blocker", "blocks", "blocked")
    } else {
        ("blocked", "blocked by", "blocker")
    };
    let id = data[key].as_str().unwrap_or_default().to_owned();
    let other = data[other].as_str().unwrap_or_default();
    let action = if !add {
        "Removed dependency for"
    } else if added {
        "Added dependency for"
    } else {
        "Kept dependency for"
    };
    let existing = if added { "" } else { "; already present" };
    let outcome = format!("{direction} #{other}{existing}");
    Ok(receipt.related(env, data, &id, action, &outcome))
}
