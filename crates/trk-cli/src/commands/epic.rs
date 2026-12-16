use serde_json::json;
use trk_app::tracking::issues::{Change, Read};
use trk_core::error::Result;
use trk_core::model::Epic;

use super::read_value;
use crate::EpicCmd;
use crate::env::Env;
use crate::render::{Out, Renderer};
use crate::server;

pub(super) fn run(env: &Env, cmd: EpicCmd, r: &Renderer) -> Result<Out> {
    if let EpicCmd::List { all, repo, query } = cmd {
        let checkout = repo
            .as_deref()
            .map(trk_core::repository::Checkout::discover)
            .transpose()?;
        let query = crate::query::resolve(env, &query.join(" "), None, None, None, false)?;
        let epics: Vec<Epic> = server::read(
            env,
            Read::Epics {
                all,
                query: query.query,
                sort: query.sort,
                limit: query.limit,
                repository: checkout,
            },
        )?;
        return Ok(Out::Text(r.epics(&epics), json!(epics)));
    }
    env.actor()?;
    let change = match cmd {
        EpicCmd::Create { name, description } => {
            let description = description
                .as_deref()
                .map(read_value)
                .transpose()?
                .unwrap_or_default();
            Change::EpicCreate { name, description }
        }
        EpicCmd::Edit { name, description } => {
            let description = read_value(&description)?;
            Change::EpicEdit { name, description }
        }
        EpicCmd::Rename { old, new } => Change::EpicRename { old, new },
        EpicCmd::Archive { name } => Change::EpicArchive { name },
        EpicCmd::List { .. } => unreachable!(),
    };
    server::write(env, change, false).map(Out::Data)
}
