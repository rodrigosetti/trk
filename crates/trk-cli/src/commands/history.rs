use trk_core::error::Result;

use crate::Cmd;
use crate::env::Env;
use crate::render::Out;

use super::{read_value, with_open};
use serde_json::json;

pub(super) fn run(env: &Env, cmd: Cmd) -> Result<Out> {
    match cmd {
        Cmd::Note { id, text, amends } => {
            let actor = env.actor()?.to_string();
            let body = match text.as_deref() {
                None | Some("-") => read_value("@-")?,
                Some(t) => t.to_string(),
            };
            with_open(env, |s| {
                let seq = s.write(&actor, false, |c| c.note(&id, &body, amends))?;
                Ok(Out::Text(format!("note #{seq} added"), json!({"seq": seq})))
            })
        }
        Cmd::Log { id } => {
            let store = env.store()?;
            let events = store.read(None, |c| trk_app::activity(c, id.as_deref()))?;
            Ok(Out::Log {
                issue: id.unwrap_or_else(|| "All events".to_string()),
                events: events
                    .into_iter()
                    .map(|e| serde_json::to_value(e).unwrap_or_default())
                    .collect(),
            })
        }
        _ => unreachable!(),
    }
}
