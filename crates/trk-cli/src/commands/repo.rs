use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use trk_core::error::{Code, Error, Result, bad_args};
use trk_core::repository::{Checkout, Repository};

use crate::RepoCmd;
use crate::env::Env;
use crate::render::Out;

pub(super) fn run(env: &Env, cmd: RepoCmd) -> Result<Out> {
    match cmd {
        RepoCmd::List => {
            let repositories: Vec<Repository> =
                crate::server::read(env, trk_app::tracking::Read::Repositories {})?;
            let text = if repositories.is_empty() {
                "No recorded checkouts.\n".into()
            } else {
                repositories.iter().map(inventory_line).collect()
            };
            Ok(Out::Text(text, serde_json::to_value(repositories)?))
        }
        RepoCmd::Move { old_path, new_path } => {
            let old = missing_root(&old_path)?
                .into_os_string()
                .into_string()
                .map_err(|_| bad_args("checkout paths must be UTF-8"))?;
            let new = Checkout::discover(&new_path)?;
            let repository: Repository = serde_json::from_value(crate::server::write(
                env,
                trk_app::tracking::Change::MoveRepository { old, new },
                false,
            )?)?;
            Ok(Out::Text(
                inventory_line(&repository),
                serde_json::to_value(repository)?,
            ))
        }
    }
}

fn inventory_line(repo: &Repository) -> String {
    let root = &repo.checkout.primary_root;
    let label = repo
        .label
        .as_deref()
        .or_else(|| Path::new(root).file_name()?.to_str());
    format!("{}  {}  {root}\n", repo.id, label.unwrap_or(root))
}

pub(super) fn missing_root(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    match fs::symlink_metadata(&path) {
        Ok(_) => {
            return Err(Error::new(
                Code::InvalidState,
                format!("old checkout path still exists: {}", path.display()),
            )
            .with_hint("move the original checkout first and use its recorded primary path"));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    // Canonicalize the existing prefix even when an entire parent directory was
    // moved. A dangling symlink is not evidence of the old canonical target.
    let mut prefix = path.as_path();
    loop {
        match fs::canonicalize(prefix) {
            Ok(canonical) => {
                let suffix = path
                    .strip_prefix(prefix)
                    .map_err(|_| bad_args("invalid checkout path prefix"))?;
                return Ok(canonical.join(suffix));
            }
            Err(error) if error.kind() == ErrorKind::NotFound && prefix.file_name().is_some() => {
                match fs::symlink_metadata(prefix) {
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                    Ok(_) => {
                        return Err(bad_args(
                            "use the recorded primary checkout path, not a broken symlink",
                        ));
                    }
                }
                prefix = prefix
                    .parent()
                    .ok_or_else(|| bad_args("missing checkout parent"))?;
            }
            Err(error) => return Err(error.into()),
        }
    }
}
