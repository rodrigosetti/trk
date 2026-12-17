use crate::issues::IssueChange;
use serde::{Deserialize, Serialize};
use serde_json::json;
use trk_core::identity::{AuthorityGeneration, RunId};
use trk_core::operation::{Managed, Outcome};
use trk_core::repository::Checkout;
use trk_core::run::RunAuthority;
use trk_core::{Code, Ctx, Error, Result, Store, StoreOpts};
use uuid::Uuid;

/// Never deserialize a principal. The home owner pairs locally; only that
/// principal may delegate to a currently active managed execution.
#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Principal {
    Reader,
    Human { actor: String },
    Managed(Managed),
}

impl Principal {
    #[must_use]
    pub fn paired(email: Option<&str>) -> Self {
        match email.filter(|s| !s.trim().is_empty()) {
            Some(email) => Self::Human {
                actor: format!("human:{email}"),
            },
            None => Self::Reader,
        }
    }

    /// # Errors
    /// Returns an error if the managed principal no longer matches the
    /// active run and claim, or if their state cannot be read.
    pub fn validate(&self, c: &Ctx) -> Result<()> {
        if let Self::Managed(m) = self
            && c.managed(&m.run_id, m.generation)? != *m
        {
            return Err(denied());
        }
        Ok(())
    }
}

fn denied() -> Error {
    Error::new(Code::NotPermitted, "operation outside session scope")
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Note {
        issue: String,
        body: String,
        amends: Option<i64>,
    },
    Renew {
        issue: String,
    },
    CreateEpic {
        name: String,
        description: String,
    },
    EditEpic {
        name: String,
        revision: String,
        new_name: String,
        description: String,
    },
    ArchiveEpic {
        name: String,
        revision: String,
    },
    Delegate {
        run_id: RunId,
        generation: AuthorityGeneration,
    },
    #[serde(untagged)]
    Issue(Box<IssueChange>),
}

impl Operation {
    /// The store is dedicated to API writes. Set authority for *every* call;
    /// neither the host environment nor a previous request supplies defaults.
    ///
    /// # Errors
    /// Rejects unauthorized or expired sessions and conflicting uses of a
    /// request ID. Propagates catalog, operation and transaction errors.
    pub fn execute(
        self,
        store: &mut Store,
        principal: &Principal,
        id: Uuid,
        load: impl FnOnce(Option<&Checkout>) -> Result<StoreOpts>,
        check_session: impl Fn() -> Result<()>,
    ) -> Result<Outcome<Managed>> {
        let (actor, authority) = match principal {
            Principal::Human { actor } => (actor, None),
            Principal::Managed(m) => {
                // All active roles may maintain notes across the graph. Lease
                // control is narrower: never infer scope from a shared actor.
                match &self {
                    Self::Note { .. } => (),
                    Self::Renew { issue } if issue == m.issue.as_str() => (),
                    _ => return Err(denied()),
                }
                (
                    &m.actor,
                    Some(RunAuthority {
                        run_id: m.run_id.clone(),
                        generation: Some(m.generation),
                    }),
                )
            }
            Principal::Reader => return Err(denied()),
        };
        check_session()?;
        store.opts.run_authority = authority;
        // Resolve Git and manifests outside the write lock, but only after
        // scope checks. A failed lookup must not mask a committed receipt.
        let catalog = match &self {
            Self::Issue(change) => change.resolve(store, load),
            _ => Ok(None),
        };
        store.operation(
            actor,
            id,
            &("v1", principal, &self),
            |c| {
                check_session()?;
                principal.validate(c)
            },
            |c| match &self {
                Self::Issue(change) => {
                    let id = change.apply(c, catalog?.as_ref())?;
                    Ok(Outcome::Recorded(json!({"id": id})))
                }
                Self::Note {
                    issue,
                    body,
                    amends,
                } => Ok(Outcome::Recorded(json!({
                    "seq": c.note(issue, body, *amends)?
                }))),
                Self::Renew { issue } => Ok(Outcome::Recorded(json!({
                    "lease_until": c.renew(issue, None)?.lease_until
                }))),
                Self::CreateEpic { name, description } => {
                    let epic = c.create_epic(name, description)?;
                    Ok(Outcome::Recorded(json!({"name": epic.name})))
                }
                Self::EditEpic {
                    name,
                    revision,
                    new_name,
                    description,
                } => {
                    let epic = c.edit_epic_checked(name, revision, new_name, description)?;
                    Ok(Outcome::Recorded(json!({"name": epic.name})))
                }
                Self::ArchiveEpic { name, revision } => {
                    let epic = c.archive_epic_checked(name, revision)?;
                    Ok(Outcome::Recorded(json!({"name": epic.name})))
                }
                // Deliver credentials *after* the reservation commits. A
                // retry cannot mint a second token or retrieve the first.
                Self::Delegate { run_id, generation } => {
                    Ok(Outcome::Dispatch(c.managed(run_id, *generation)?))
                }
            },
        )
    }
}
