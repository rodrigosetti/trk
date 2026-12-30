//! Serialized read models shared by CLI and JSON presentation boundaries.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{BlockerMode, Claim, Edge, Event, Link, OnPass, State};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaimView {
    pub actor: String,
    pub on_behalf_of: Option<String>,
    pub claimed_at: String,
    pub lease_until: Option<String>,
    pub worktree: Option<String>,
    pub host: Option<String>,
    pub agent: Option<String>,
    pub terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<crate::identity::RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority_generation: Option<crate::identity::AuthorityGeneration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<RestorationResult>,
}

impl From<Claim> for ClaimView {
    fn from(claim: Claim) -> Self {
        Self {
            actor: claim.actor,
            on_behalf_of: claim.on_behalf_of,
            claimed_at: claim.claimed_at,
            lease_until: claim.lease_until,
            worktree: claim.worktree,
            host: claim.host,
            agent: claim.agent,
            terminal: claim.terminal,
            launcher: claim.launcher,
            run_id: claim.run_id,
            authority_generation: claim.authority_generation,
            cause: None,
            result: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaimHistory {
    #[serde(flatten)]
    pub claim: ClaimView,
    pub released_at: Option<String>,
    pub release_reason: Option<String>,
}

/// Exact durable evidence behind a restored claim, never an ancestor's result.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RestorationResult {
    Gate(crate::waits::GateResultRecord),
}

#[derive(Debug, Clone)]
pub struct WaitingView {
    /// Immutable acceptance identity and payload; execution fields below are
    /// retained for Rust presentation callers, not serialized for manual waits.
    pub accepted: Option<crate::waits::AcceptedWait>,
    pub result: Option<crate::waits::GateResultRecord>,
    pub resumption: Option<String>,
    pub reason: Option<String>,
    pub on_pass: OnPass,
    pub interval: Option<i64>,
    pub next_check_at: Option<String>,
    pub last_check_at: Option<String>,
    pub cwd: Option<String>,
    pub due: bool,
    pub phase: Option<crate::dashboard::CheckPhase>,
    pub queue_position: Option<usize>,
    pub admission: Option<crate::scheduler::Admission>,
    pub eta_at: Option<String>,
    pub started_at: Option<String>,
    pub estimated_duration_ms: Option<u64>,
}

impl Serialize for WaitingView {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Execution<'a> {
            reason: &'a Option<String>,
            #[serde(rename = "next_run_at")]
            next_check_at: &'a Option<String>,
            #[serde(rename = "last_run_at")]
            last_check_at: &'a Option<String>,
            due: bool,
            phase: Option<crate::dashboard::CheckPhase>,
            queue_position: Option<usize>,
            admission: &'a Option<crate::scheduler::Admission>,
            eta_at: &'a Option<String>,
            started_at: &'a Option<String>,
            estimated_duration_ms: Option<u64>,
        }
        #[derive(Serialize)]
        struct Projection<'a> {
            #[serde(flatten)]
            accepted: &'a crate::waits::AcceptedWait,
            #[serde(flatten)]
            execution: Option<Execution<'a>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            result: Option<&'a crate::waits::GateResultRecord>,
            #[serde(skip_serializing_if = "Option::is_none")]
            resumption: Option<&'a str>,
        }
        let accepted = self.accepted.as_ref().ok_or_else(|| {
            <S::Error as serde::ser::Error>::custom("waiting projection lacks an accepted wait")
        })?;
        Projection {
            accepted,
            resumption: self.resumption.as_deref(),
            result: matches!(&accepted.payload, crate::waits::WaitPayload::Gated { .. })
                .then_some(self.result.as_ref())
                .flatten(),
            execution: (!matches!(&accepted.payload, crate::waits::WaitPayload::Manual)).then_some(
                Execution {
                    reason: &self.reason,
                    next_check_at: &self.next_check_at,
                    last_check_at: &self.last_check_at,
                    due: self.due,
                    phase: self.phase,
                    queue_position: self.queue_position,
                    admission: &self.admission,
                    eta_at: &self.eta_at,
                    started_at: &self.started_at,
                    estimated_duration_ms: self.estimated_duration_ms,
                },
            ),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for WaitingView {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        fn take<T: serde::de::DeserializeOwned + Default, E: serde::de::Error>(
            fields: &mut serde_json::Map<String, Value>,
            name: &str,
        ) -> std::result::Result<T, E> {
            fields
                .remove(name)
                .map(serde_json::from_value)
                .transpose()
                .map(std::option::Option::unwrap_or_default)
                .map_err(E::custom)
        }
        let mut value = Value::deserialize(deserializer)?;
        let accepted = crate::waits::AcceptedWait::deserialize(&value)
            .map_err(<D::Error as serde::de::Error>::custom)?;
        let fields = value
            .as_object_mut()
            .ok_or_else(|| <D::Error as serde::de::Error>::custom("expected a waiting object"))?;
        Ok(Self {
            reason: Some(accepted.pending_work.clone()),
            on_pass: take::<_, D::Error>(fields, "on_pass")?,
            interval: take::<_, D::Error>(fields, "interval")?,
            next_check_at: take::<_, D::Error>(fields, "next_run_at")?,
            last_check_at: take::<_, D::Error>(fields, "last_run_at")?,
            cwd: take::<_, D::Error>(fields, "cwd")?,
            due: take::<_, D::Error>(fields, "due")?,
            phase: take::<_, D::Error>(fields, "phase")?,
            queue_position: take::<_, D::Error>(fields, "queue_position")?,
            admission: take::<_, D::Error>(fields, "admission")?,
            eta_at: take::<_, D::Error>(fields, "eta_at")?,
            started_at: take::<_, D::Error>(fields, "started_at")?,
            estimated_duration_ms: take::<_, D::Error>(fields, "estimated_duration_ms")?,
            result: take::<_, D::Error>(fields, "result")?,
            resumption: take::<_, D::Error>(fields, "resumption")?,
            accepted: Some(accepted),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dependencies {
    pub blocked_by: Vec<Edge>,
    pub blocks: Vec<Edge>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Unblocks {
    pub id: String,
    pub priority: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Progress {
    pub total: usize,
    /// Incoming blockers closed as done, excluding abandoned; retains the JSON key `closed`.
    pub closed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Derived {
    pub ready: bool,
    pub blocked_by: Vec<String>,
    pub due: bool,
    /// Outgoing edges to non-closed higher-priority issues, not guaranteed readiness changes.
    pub unblocks_higher_priority: Vec<Unblocks>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<Progress>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueView {
    pub id: String,
    pub repository: Option<crate::repository::Repository>,
    pub title: String,
    pub description: String,
    pub content: crate::content::IssueContent,
    pub state: State,
    pub priority: String,
    pub difficulty: Option<String>,
    #[serde(rename = "type")]
    pub issue_type: String,
    #[serde(default)]
    pub blocker_mode: BlockerMode,
    pub epic: Option<String>,
    #[serde(default)]
    pub tags: std::collections::BTreeSet<String>,
    pub close_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_count: Option<u32>,
    pub waiting: Option<WaitingView>,
    /// Latest accepted wait's observation, retained after completion or failed delivery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_result: Option<crate::waits::GateResultRecord>,
    pub claim: Option<ClaimView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deps: Option<Dependencies>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
    pub derived: Derived,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub closed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<Vec<Event>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claims: Option<Vec<ClaimHistory>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs: Option<Vec<crate::run::RunRecord>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunView {
    #[serde(flatten)]
    pub claim: ClaimView,
    pub issue: String,
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<WaitingView>,
    pub title: String,
    pub harness: Option<String>,
    pub meta: Value,
}
