//! Host-side catalog selection for tracking requests. Never resolve a checkout
//! from the service's cwd or trust a client's claimed Git identity.
use serde_json::{Value, json};
use trk_app::tracking::issues::{
    Change, CreateEditor, EditEditor, EditorCatalog, Read, checked_repository, stored,
};
use trk_core::repository::Checkout;
use trk_core::{Ctx, Result, Store};

use super::SHOWN;
use crate::env::Env;

fn explicit(env: &Env, checkout: &Checkout) -> Result<Env> {
    checkout.require_available()?;
    env.for_repository(checkout)
}

pub(super) fn select(env: &Env, store: &Store, change: &Change) -> Result<Option<Env>> {
    match change {
        Change::Create { new } => new
            .repository
            .as_ref()
            .map(|repo| explicit(env, repo))
            .transpose(),
        Change::Edit { edit, .. } if edit.repository.is_some() => {
            // Detach selects the installation catalog. Never consult the old
            // checkout on an explicit move, even if it's now unavailable.
            edit.repository
                .as_ref()
                .and_then(Option::as_ref)
                .map(|repo| explicit(env, repo))
                .transpose()
        }
        Change::Edit {
            id,
            expected_repository: Some(expected),
            ..
        } => {
            let current = store.read(None, |c| checked_repository(c, id, expected.as_deref()))?;
            match current {
                Some(repo) => env.for_stored_checkout(&repo.checkout),
                None => Ok(None),
            }
        }
        _ => Ok(None),
    }
}

pub(super) fn read(env: &Env, store: &Store, request: Read) -> Result<Value> {
    match request {
        Read::MutationIssue { id, full } => store.read(None, |c| {
            if full {
                c.show(&id, super::SHOWN)
            } else {
                let issue = c.issue(&id)?;
                Ok(json!({"id": issue.id, "title": issue.title}))
            }
        }),
        Read::CreateEditor {
            repository,
            issue_type,
        } => {
            let selected = repository
                .as_ref()
                .map(|repo| explicit(env, repo)?.installation_opts())
                .transpose()?;
            let opts = selected.as_ref().unwrap_or(&store.opts);
            let issue_type = opts
                .filing_type(issue_type.as_deref(), repository.is_some())?
                .to_owned();
            let label = match &repository {
                Some(repo) => store.read(None, |c| {
                    let Some(id) = c.repository_id(repo)? else {
                        return Ok(None);
                    };
                    Ok(c.repository(&id)?.label)
                })?,
                None => None,
            };
            Ok(json!(CreateEditor {
                issue_type,
                label,
                catalog: EditorCatalog::new(opts, repository.is_some()),
            }))
        }
        Read::EditEditor { id } => {
            let (issue, repository) = store.read(None, |c| stored(c, &id))?;
            let selected = match &repository {
                Some(repo) => env.for_stored_checkout(&repo.checkout)?,
                None => None,
            };
            let opts = selected.as_ref().map(Env::installation_opts).transpose()?;
            let catalog =
                EditorCatalog::new(opts.as_ref().unwrap_or(&store.opts), repository.is_some());
            Ok(json!(EditEditor {
                issue,
                repository,
                catalog
            }))
        }
        Read::EditRepository { id } => store.read(None, |c| Ok(json!(stored(c, &id)?.1))),
        Read::Epics {
            all,
            query,
            sort,
            limit,
            repository,
        } => {
            if let Some(repo) = &repository {
                repo.require_available()?;
            }
            store.read(env.actor.as_deref(), |c| {
                Ok(json!(c.epics_matching(
                    all,
                    &query,
                    sort.as_deref(),
                    limit,
                    repository.as_ref()
                )?))
            })
        }
    }
}

pub(super) fn apply(c: &Ctx<'_>, change: Change) -> Result<Value> {
    change.apply(c, SHOWN)
}
