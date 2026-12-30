use trk_core::error::Result;

use crate::Cmd;
use crate::env::Env;
use crate::render::{Out, Renderer};

use super::{read_value, receipt::Receipt};

pub(super) fn run(env: &Env, cmd: Cmd, renderer: &Renderer) -> Result<Out> {
    match cmd {
        Cmd::Note {
            id,
            text,
            amends,
            full,
        } => {
            env.actor()?;
            let body = match text {
                Some(text) if text != "-" => text,
                _ => read_value("@-")?,
            };
            let data = crate::server::write(
                env,
                trk_app::tracking::Change::Note {
                    id: id.clone(),
                    body,
                    amends,
                },
                false,
            )?;
            let outcome = match amends {
                Some(previous) => format!("note #{} amends note #{previous}", data["seq"]),
                None => format!("note #{}", data["seq"]),
            };
            Ok(Receipt { renderer, full }.related(env, data, &id, "Noted", &outcome))
        }
        Cmd::Log { id } => {
            let events = crate::server::read(
                env,
                trk_app::tracking::queries::Read::Log { id: id.clone() },
            )?;
            Ok(Out::Log {
                issue: id.unwrap_or_else(|| "All events".to_string()),
                events,
            })
        }
        _ => unreachable!(),
    }
}
