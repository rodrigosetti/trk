use trk_core::error::Result;

use crate::Cmd;
use crate::env::Env;
use crate::render::Out;

pub(super) fn run(env: &Env, cmd: Cmd) -> Result<Out> {
    match cmd {
        Cmd::List {
            query,
            fields,
            sort,
            limit,
        } => list(env, &query.join(" "), fields, sort, limit, false),
        Cmd::Ready {
            query,
            fields,
            sort,
            limit,
        } => list(env, &query.join(" "), fields, sort, limit, true),
        _ => unreachable!(),
    }
}

fn list(
    env: &Env,
    q: &str,
    fields: Option<Vec<String>>,
    sort: Option<String>,
    limit: Option<usize>,
    ready: bool,
) -> Result<Out> {
    let query = crate::query::resolve(env, q, fields, sort, limit, ready)?;
    let store = env.store()?;
    let items = store.read(env.actor.as_deref(), |c| {
        c.list(&query.query, query.sort.as_deref(), query.limit)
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
