//! Claim and issue transitions. The host resolves gate policy before taking the
//! write lock; only the resulting admission can install a gated wait.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use trk_core::config_v2::gates::{GateOnPass, ScriptSubmission};
use trk_core::error::bad_args;
use trk_core::ops::{ClaimOpts, WaitOpts};
use trk_core::view::With;
use trk_core::{Ctx, Result};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Read {
    Gates { id: String },
    GateOrigin { id: String, name: String },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Worktree {
    Explicit(String),
    Implicit { primary: String, toplevel: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateOrigin {
    pub revision: i64,
    pub claim: Option<i64>,
    pub definition: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptInput {
    pub origin: GateOrigin,
    pub input: ScriptSubmission,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gate {
    pub name: String,
    /// Keep input order and duplicates until the selected contract validates them.
    #[serde(default)]
    pub params: Vec<(String, Value)>,
    pub script: Option<Box<ScriptInput>>,
    pub on_pass: Option<GateOnPass>,
    pub every: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Claim {
        id: String,
        lease: Option<String>,
        worktree: Option<Worktree>,
        force: bool,
    },
    Renew {
        id: String,
        lease: Option<String>,
    },
    Release {
        id: String,
        force: bool,
        message: Option<String>,
    },
    Wait {
        id: String,
        gate: Option<Gate>,
        reason: Option<String>,
        force: bool,
    },
    Close {
        id: String,
        abandoned: bool,
        message: Option<String>,
        force: bool,
    },
    Reopen {
        id: String,
        message: Option<String>,
    },
}

impl Change {
    /// # Errors
    /// Returns an error for invalid lease durations, denied gates, or
    /// transitions that violate issue state or claim authority. Propagates
    /// store errors while applying and displaying the transition.
    pub fn apply(
        self,
        c: &Ctx<'_>,
        shown: With,
        admit: impl FnOnce(&str) -> Result<()>,
    ) -> Result<Value> {
        let duration = |lease: Option<String>| {
            let duration = lease
                .as_deref()
                .map(trk_core::config::parse_duration)
                .transpose()?;
            if let Some(d) = duration {
                c.now
                    .checked_add(d)
                    .map_err(|_| bad_args("lease expiration is out of range"))?;
            }
            Ok::<_, trk_core::Error>(duration)
        };
        let id = match self {
            Self::Claim {
                id,
                lease,
                worktree,
                force,
            } => {
                let lease = duration(lease)?;
                let worktree = match worktree {
                    Some(Worktree::Explicit(path)) => Some(path),
                    Some(Worktree::Implicit { primary, toplevel }) => c
                        .issue(&c.resolve_id(&id)?)?
                        .repository_id
                        .map(|repo| c.repository(&repo))
                        .transpose()?
                        .filter(|repo| {
                            repo.checkout.primary_root == primary
                                && repo.checkout.check_metadata().is_ok()
                        })
                        .map(|_| toplevel),
                    None => None,
                };
                c.claim(
                    &id,
                    ClaimOpts {
                        lease,
                        force,
                        worktree,
                        host: trk_core::system::hostname().map(str::to_owned),
                        ..Default::default()
                    },
                )?;
                id
            }
            Self::Renew { id, lease } => {
                return Ok(serde_json::to_value(c.renew(&id, duration(lease)?)?)?);
            }
            Self::Release { id, force, message } => {
                c.release_claim(&id, force, message.as_deref())?;
                id
            }
            Self::Wait {
                id,
                gate,
                reason,
                force,
            } => {
                if gate.is_some() {
                    if force {
                        return Err(bad_args("named gates do not accept --force"));
                    }
                    admit(reason.as_deref().unwrap_or_default())?;
                } else {
                    c.wait(&id, WaitOpts { reason, force })?;
                }
                id
            }
            Self::Close {
                id,
                abandoned,
                message,
                force,
            } => {
                let reason = if abandoned { "abandoned" } else { "done" };
                c.close(&id, reason, message.as_deref(), force)?;
                id
            }
            Self::Reopen { id, message } => {
                c.reopen(&id, message.as_deref())?;
                id
            }
        };
        c.show(&id, shown)
    }
}
