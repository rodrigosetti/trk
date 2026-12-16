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
            let mut items: Vec<_> = crate::server::read(
                env,
                Read::Show {
                    ids,
                    with,
                    verbose,
                    mentions,
                },
            )?;
            if items.len() == 1 {
                Ok(Out::Issue(items.pop().unwrap()))
            } else {
                Ok(Out::IssueList(items))
            }
        }
        _ => unreachable!(),
    }
}
