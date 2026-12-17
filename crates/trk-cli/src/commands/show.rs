use trk_app::tracking::queries::{Read, show_ids};
use trk_core::error::Result;

use crate::Cmd;
use crate::env::Env;
use crate::render::Out;

pub(super) fn run(env: &Env, cmd: Cmd) -> Result<Out> {
    match cmd {
        Cmd::Show {
            ids,
            with,
            verbose,
            mentions,
        } => {
            show_ids(&ids)?;
            let items: Vec<_> = crate::server::read(
                env,
                Read::Show {
                    ids,
                    with,
                    verbose,
                    mentions,
                },
            )?;
            match <[_; 1]>::try_from(items) {
                Ok([issue]) => Ok(Out::Issue(issue)),
                Err(items) => Ok(Out::IssueList(items)),
            }
        }
        _ => unreachable!(),
    }
}
