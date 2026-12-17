//! Session intent and authority. The host supplies terminal I/O and gate admission;
//! neither the caller's environment nor a terminal address is an API credential.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use trk_core::error::bad_args;
use trk_core::identity::{AuthorityGeneration, IssueId, RunId};
use trk_core::model::{Claim, State};
use trk_core::operation::Outcome;
use trk_core::ops::WaitOpts;
use trk_core::run::RunAuthority;
use trk_core::{Code, Ctx, Error, Result, Store};
use uuid::Uuid;

use crate::launch::Launch;
use crate::operations::Principal;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Launch(Launch),
    Send {
        issue: IssueId,
        run_id: RunId,
        generation: AuthorityGeneration,
        message: String,
    },
    Resume {
        issue: IssueId,
        run_id: RunId,
        generation: AuthorityGeneration,
        wait_id: String,
        message: String,
        #[serde(default)]
        allow_pass_wake: bool,
    },
    Wait(Wait),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Wait {
    pub issue: String,
    pub revision: String,
    pub reason: String,
    pub gate: Option<String>,
    #[serde(default)]
    pub params: BTreeMap<String, Value>,
    pub on_pass: Option<Pass>,
    pub every: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Pass {
    Wake,
    Close,
}

fn denied() -> Error {
    Error::new(
        Code::NotPermitted,
        "session action outside current authority",
    )
}

#[must_use]
pub fn can_wait(principal: &Principal, issue: &str, state: State, claim: Option<&Claim>) -> bool {
    match principal {
        Principal::Human { actor } => {
            state == State::Waiting || claim.is_some_and(|c| c.actor == *actor)
        }
        Principal::Managed(m) => {
            m.issue.as_str() == issue && claim.is_some_and(|c| c.id == m.claim)
        }
        Principal::Reader => false,
    }
}

impl Action {
    /// # Errors
    /// Rejects readers and managed principals acting outside a wait on their own issue.
    pub fn actor<'a>(&self, principal: &'a Principal) -> Result<&'a str> {
        match (principal, self) {
            (Principal::Human { actor }, _) => Ok(actor),
            (Principal::Managed(m), Self::Wait(wait)) if m.issue.as_str() == wait.issue => {
                Ok(&m.actor)
            }
            _ => Err(denied()),
        }
    }

    /// Never re-select by issue after validating a browser's run selection.
    ///
    /// # Errors
    /// Rejects actions other than send or resume, stale run selections, and
    /// resumes that no longer match the accepted wait. Propagates store errors.
    pub fn target(&self, c: &Ctx) -> Result<Claim> {
        let (issue, run_id, generation) = match self {
            Self::Send {
                issue,
                run_id,
                generation,
                ..
            }
            | Self::Resume {
                issue,
                run_id,
                generation,
                ..
            } => (issue, run_id, *generation),
            _ => return Err(bad_args("not a session target")),
        };
        let (claim, _) = current(c, issue, run_id, generation)?;
        if let Self::Resume { wait_id, .. } = self
            && (claim.released_at.is_none()
                || c.accepted_wait(issue)?
                    .is_none_or(|w| w.wait_id != *wait_id))
        {
            return Err(denied());
        }
        Ok(claim)
    }

    /// Commit a wait atomically with its receipt, or durably reserve exactly
    /// one external call. Never hold the write lock across launcher I/O.
    ///
    /// # Errors
    /// Returns an error for stale authority, invalid targets or payloads,
    /// denied gates, conflicting request IDs, or failed store operations.
    pub fn reserve(
        &self,
        store: &mut Store,
        principal: &Principal,
        id: Uuid,
        active: impl Fn() -> bool,
        admit_gate: impl FnOnce(&Ctx, &str) -> Result<()>,
    ) -> Result<Outcome<()>> {
        let actor = self.actor(principal)?;
        store.opts.run_authority = match principal {
            Principal::Managed(m) => Some(RunAuthority {
                run_id: m.run_id.clone(),
                generation: Some(m.generation),
            }),
            _ => None,
        };
        store.operation(
            actor,
            id,
            &self.binding(principal),
            |c| {
                if !active() {
                    return Err(denied());
                }
                principal.validate(c)
            },
            |c| {
                match self {
                    Self::Wait(wait) => {
                        crate::issues::checked_issue(c, &wait.issue, &wait.revision)?;
                        if wait.gate.is_some() {
                            admit_gate(c, &wait.reason)?;
                        } else {
                            if wait.every.is_some()
                                || wait.on_pass.is_some()
                                || !wait.params.is_empty()
                            {
                                return Err(bad_args("manual waits reject gate parameters"));
                            }
                            c.wait(
                                &wait.issue,
                                WaitOpts {
                                    reason: Some(wait.reason.clone()),
                                    force: false,
                                },
                            )?;
                        }
                        return Ok(Outcome::Recorded(json!({"id": wait.issue})));
                    }
                    Self::Send { message, .. } | Self::Resume { message, .. }
                        if message.trim().is_empty() =>
                    {
                        return Err(bad_args("message required"));
                    }
                    Self::Launch(_) => (),
                    _ => {
                        self.target(c)?;
                    }
                }
                Ok(Outcome::Dispatch(()))
            },
        )
    }

    #[must_use]
    pub fn binding<'a>(&'a self, principal: &'a Principal) -> impl Serialize + 'a {
        ("v1/session-actions", principal, self)
    }
}

/// Check an exact active or waiting attempt, without probing or dispatching.
///
/// # Errors
/// Returns an error if the claim or run cannot be read, no longer matches
/// the requested generation and session, or is managed by an external host.
pub fn current(
    c: &Ctx,
    issue: &IssueId,
    run_id: &RunId,
    generation: AuthorityGeneration,
) -> Result<(Claim, trk_core::run::RunRecord)> {
    let claim = c.session_claim(issue)?.ok_or_else(denied)?;
    if claim.run_id.as_ref() != Some(run_id) || claim.authority_generation != Some(generation) {
        return Err(denied());
    }
    let record = c.run_record(run_id)?;
    if &record.issue_id != issue
        || record.actor != claim.actor
        || record.ended_at.is_some()
        || record.authority_generation != generation
        || record.terminal != claim.terminal
        || record.launcher != claim.launcher
        || record.omp.is_some()
        || c.host_managed(run_id)?
        || record.harness.as_deref() == Some("pi-host")
    {
        return Err(denied());
    }
    if claim.released_at.is_some() {
        if record.phase != "waiting" || claim.release_reason.as_deref() != Some("waiting") {
            return Err(denied());
        }
    } else if c.managed(run_id, generation)?.claim != claim.id {
        return Err(denied());
    }
    Ok((claim, record))
}
