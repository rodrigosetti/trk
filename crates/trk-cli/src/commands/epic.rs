use serde_json::json;
use trk_core::error::Result;

use super::read_value;
use crate::EpicCmd;
use crate::env::Env;
use crate::render::{Out, Renderer};

pub(super) fn run(env: &Env, cmd: EpicCmd, r: &Renderer) -> Result<Out> {
    let mut store = env.store()?;
    if let EpicCmd::List { all, repo, query } = cmd {
        let checkout = repo
            .as_deref()
            .map(trk_core::repository::Checkout::discover)
            .transpose()?;
        let query = crate::query::resolve(env, &query.join(" "), None, None, None, false)?;
        let epics = store.read(env.actor.as_deref(), |c| {
            c.epics_matching(
                all,
                &query.query,
                query.sort.as_deref(),
                query.limit,
                checkout.as_ref(),
            )
        })?;
        return Ok(Out::Text(r.epics(&epics), json!(epics)));
    }
    let actor = env.actor()?.to_string();
    let epic = match cmd {
        EpicCmd::Create { name, description } => {
            let description = description
                .as_deref()
                .map(read_value)
                .transpose()?
                .unwrap_or_default();
            store.write(&actor, false, |c| c.create_epic(&name, &description))?
        }
        EpicCmd::Edit { name, description } => {
            let description = read_value(&description)?;
            store.write(&actor, false, |c| c.edit_epic(&name, &description))?
        }
        EpicCmd::Rename { old, new } => {
            store.write(&actor, false, |c| c.rename_epic(&old, &new))?
        }
        EpicCmd::Archive { name } => store.write(&actor, false, |c| c.archive_epic(&name))?,
        EpicCmd::List { .. } => unreachable!(),
    };
    Ok(Out::Data(json!(epic)))
}
