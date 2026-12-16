use trk_app::tracking::queries::{Listing, Read};
use trk_core::error::Result;
use trk_core::repository::Checkout;

use crate::Cmd;
use crate::env::Env;
use crate::render::Out;

pub(super) fn run(env: &Env, cmd: Cmd) -> Result<Out> {
    let ready = matches!(cmd, Cmd::Ready { .. });
    let (Cmd::List {
        repo,
        query,
        fields,
        sort,
        limit,
    }
    | Cmd::Ready {
        repo,
        query,
        fields,
        sort,
        limit,
    }) = cmd
    else {
        unreachable!();
    };
    let request = Read::List {
        checkout: repo.as_deref().map(Checkout::discover).transpose()?,
        query: query.join(" "),
        fields,
        sort,
        limit,
        ready,
    };
    let Listing { items, fields } = crate::server::read(env, request)?;
    Ok(Out::Issues { items, fields })
}
