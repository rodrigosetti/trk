use std::path::Path;

use trk_core::error::Result;
use trk_core::repository::Checkout;

use crate::Cmd;
use crate::env::Env;
use crate::render::Out;

pub(super) fn run(env: &Env, cmd: Cmd) -> Result<Out> {
    match cmd {
        Cmd::List {
            repo,
            query,
            fields,
            sort,
            limit,
        } => list(
            env,
            repo.as_deref(),
            &query.join(" "),
            fields,
            sort,
            limit,
            false,
        ),
        Cmd::Ready {
            repo,
            query,
            fields,
            sort,
            limit,
        } => list(
            env,
            repo.as_deref(),
            &query.join(" "),
            fields,
            sort,
            limit,
            true,
        ),
        _ => unreachable!(),
    }
}

fn list(
    env: &Env,
    repo: Option<&Path>,
    q: &str,
    fields: Option<Vec<String>>,
    sort: Option<String>,
    limit: Option<usize>,
    ready: bool,
) -> Result<Out> {
    let checkout = repo.map(Checkout::discover).transpose()?;
    let query = crate::query::resolve(env, q, fields, sort, limit, ready)?;
    let store = env.store()?;
    let items = store.read(env.actor.as_deref(), |c| {
        c.list_in_repository(
            &query.query,
            query.sort.as_deref(),
            query.limit,
            checkout.as_ref(),
        )
    })?;
    let items = items
        .into_iter()
        .map(serde_json::to_value)
        .collect::<std::result::Result<_, _>>()?;
    Ok(Out::Issues {
        items,
        fields: query.fields,
    })
}
