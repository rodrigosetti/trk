//! Original-session reporting of a direct human chat reply, not human authorization.

use serde_json::json;
use trk_core::error::Result;

use crate::env::Env;
use crate::render::Out;

pub(crate) fn resume(env: &Env, id: &str, message: &str) -> Result<Out> {
    let actor = env.actor()?;
    crate::check::with_queue_lock(env, || {
        let mut store = env.store()?;
        // This is the original agent's report of a reply it already received,
        // not a request to deliver instructions through a terminal.
        let (id, previous, claim) = store.write(actor, false, |c| {
            let id = c.resolve_id(id)?;
            let previous = c.latest_claim(&id)?.map(|claim| claim.id);
            let claim = c.resume_chat(&id, message)?;
            Ok((id, previous, claim))
        })?;
        Ok(Out::Text(
            format!("resumed {id} from the reported human chat reply"),
            json!({"issue": id, "actor": claim.actor, "terminal": claim.terminal,
                   "claim": claim.id, "resumed_from": previous, "message": message,
                   "chat_reply": true, "delivered": false}),
        ))
    })
}
