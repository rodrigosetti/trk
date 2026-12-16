use trk_core::error::Result;

use crate::Cmd;
use crate::env::Env;
use crate::render::Out;

use super::read_value;

pub(super) fn run(env: &Env, cmd: Cmd) -> Result<Out> {
    match cmd {
        Cmd::Note { id, text, amends } => {
            env.actor()?;
            let body = match text {
                Some(text) if text != "-" => text,
                _ => read_value("@-")?,
            };
            let data = crate::server::write(
                env,
                trk_app::tracking::Change::Note { id, body, amends },
                false,
            )?;
            Ok(Out::Text(format!("note #{} added", data["seq"]), data))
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
