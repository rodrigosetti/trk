//! Domain types for rows in the data tables.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Code, Error, Result};
use crate::identity::{AuthorityGeneration, IssueId, RunId};

/// RFC 3339 UTC with second precision: `2026-11-18T18:02:11Z`.
#[must_use]
pub fn fmt_ts(ts: jiff::Timestamp) -> String {
    ts.round(jiff::Unit::Second)
        .unwrap_or(ts)
        .strftime("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

#[must_use]
pub fn parse_ts(s: &str) -> Option<jiff::Timestamp> {
    s.parse().ok()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActorId {
    Human { email: String },
    Agent { harness: String, session: String },
}

impl ActorId {
    /// `human:<email>` or `agent:<harness>:<session-id>`. The kind ends at the
    /// first colon; for agents the harness ends at the second; the rest is the
    /// session id, kept verbatim.
    ///
    /// # Errors
    /// Rejects unknown actor kinds, empty identity components and invalid harness names.
    pub fn parse(s: &str) -> Result<ActorId> {
        let bad = |why: &str| {
            Error::new(Code::BadArgs, format!("invalid actor '{s}': {why}"))
                .with_hint("actors are human:<email> or agent:<harness>:<session-id>")
        };
        let (kind, rest) = s.split_once(':').ok_or_else(|| bad("missing kind"))?;
        match kind {
            "human" => {
                if rest.is_empty() {
                    return Err(bad("empty email"));
                }
                Ok(ActorId::Human {
                    email: rest.to_string(),
                })
            }
            "agent" => {
                let (harness, session) = rest
                    .split_once(':')
                    .ok_or_else(|| bad("missing session id"))?;
                if harness.is_empty()
                    || !harness.starts_with(|c: char| c.is_ascii_lowercase())
                    || !harness
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                {
                    return Err(bad("harness must match [a-z][a-z0-9-]*"));
                }
                if session.is_empty() {
                    return Err(bad("empty session id"));
                }
                Ok(ActorId::Agent {
                    harness: harness.to_string(),
                    session: session.to_string(),
                })
            }
            _ => Err(bad("kind must be 'human' or 'agent'")),
        }
    }

    #[must_use]
    pub fn is_agent(&self) -> bool {
        matches!(self, ActorId::Agent { .. })
    }

    #[must_use]
    pub fn harness(&self) -> Option<&str> {
        match self {
            ActorId::Agent { harness, .. } => Some(harness),
            ActorId::Human { .. } => None,
        }
    }
}

impl std::fmt::Display for ActorId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ActorId::Human { email } => write!(f, "human:{email}"),
            ActorId::Agent { harness, session } => write!(f, "agent:{harness}:{session}"),
        }
    }
}

/// The four states of an issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Open,
    Claimed,
    Waiting,
    Closed,
}

impl State {
    pub const ALL: [State; 4] = [State::Open, State::Claimed, State::Waiting, State::Closed];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            State::Open => "open",
            State::Claimed => "claimed",
            State::Waiting => "waiting",
            State::Closed => "closed",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<State> {
        State::ALL.into_iter().find(|x| x.as_str() == s)
    }
}

impl std::fmt::Display for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How incoming blockers must be completed before an issue is unblocked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlockerMode {
    #[default]
    All,
    Any,
}

impl BlockerMode {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Any => "any",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "all" => Some(Self::All),
            "any" => Some(Self::Any),
            _ => None,
        }
    }

    pub fn is_satisfied(self, blockers: &[Edge]) -> bool {
        blockers.is_empty()
            || match self {
                Self::All => blockers.iter().all(Edge::is_done),
                Self::Any => blockers.iter().any(Edge::is_done),
            }
    }
}

pub const PRIORITIES: [&str; 4] = ["P0", "P1", "P2", "P3"];
pub const DEFAULT_PRIORITY: &str = "P2";
pub const CLOSE_REASONS: [&str; 2] = ["done", "abandoned"];

/// Compatibility value used only in queue-run telemetry for a pending gate.
pub const CHECK_RETRY_EXIT: i32 = 75;

/// What a satisfied named gate does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnPass {
    #[default]
    Close,
    Wake,
}

impl OnPass {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Close => "close",
            Self::Wake => "wake",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Issue {
    pub id: String,
    #[serde(default)]
    pub repository_id: Option<String>,
    pub state: State,
    pub title: String,
    pub description: String,
    pub content: crate::content::IssueContent,
    pub priority: String,
    pub difficulty: Option<String>,
    #[serde(rename = "type")]
    pub issue_type: String,
    #[serde(default)]
    pub tags: BTreeSet<String>,
    #[serde(default)]
    pub blocker_mode: BlockerMode,
    pub close_reason: Option<String>,
    pub waiting_reason: Option<String>,
    #[serde(default)]
    pub waiting_on_pass: OnPass,
    /// Seconds between condition runs.
    pub check_interval: Option<i64>,
    pub next_check_at: Option<String>,
    pub last_check_at: Option<String>,
    pub wait_cwd: Option<String>,
    /// Failed-condition wakes since the last fresh claim.
    pub wake_count: u32,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub closed_at: Option<String>,
    pub epic: Option<String>,
}

impl Issue {
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.state == State::Closed
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Epic {
    pub name: String,
    pub description: String,
    pub created_by: String,
    pub created_at: String,
    pub archived_at: Option<String>,
    /// All member issues, including closed issues.
    pub issue_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Claim {
    pub id: i64,
    pub issue_id: IssueId,
    pub actor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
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
    pub run_id: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority_generation: Option<AuthorityGeneration>,
    pub released_at: Option<String>,
    pub release_reason: Option<String>,
}

impl Claim {
    /// The accepted claim predates release. Its route and authority must still
    /// match the durable claim that ended for this wait.
    #[must_use]
    pub fn matches_waiting_session(&self, accepted: &Self) -> bool {
        self.released_at.is_some()
            && self.release_reason.as_deref() == Some("waiting")
            && self.id == accepted.id
            && self.issue_id == accepted.issue_id
            && self.actor == accepted.actor
            && self.run_id == accepted.run_id
            && self.authority_generation == accepted.authority_generation
            && self.host == accepted.host
            && self.terminal == accepted.terminal
            && self.launcher == accepted.launcher
            && self.worktree == accepted.worktree
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Event {
    pub seq: i64,
    pub issue_id: Option<String>,
    pub actor: String,
    pub at: String,
    pub op: String,
    pub payload: Value,
}

/// The other end of a `blocks` edge.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Edge {
    pub id: String,
    #[serde(default)]
    pub repository: Option<crate::repository::Repository>,
    pub title: String,
    pub state: State,
    pub priority: String,
    pub epic: Option<String>,
    #[serde(default)]
    pub close_reason: Option<String>,
}

impl Edge {
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.state == State::Closed && self.close_reason.as_deref() == Some("done")
    }
}

/// A pointer from an issue to something outside trk: a pull request, a
/// preview, a document. trk stores and shows it; it never reads the target.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Link {
    pub url: String,
    /// Short display text, e.g. `PR #12`; the URL is shown without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl Link {
    /// What a row shows: the label, or the URL without its scheme.
    #[must_use]
    pub fn text(&self) -> &str {
        self.label.as_deref().unwrap_or_else(|| {
            self.url
                .split_once("://")
                .map_or(self.url.as_str(), |(_, rest)| rest)
        })
    }
}

/// Longest link label, in characters: it has to fit in a dashboard row.
pub const LINK_LABEL_MAX: usize = 40;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actor_ids() {
        assert_eq!(
            ActorId::parse("agent:claude-code:12938192381").unwrap(),
            ActorId::Agent {
                harness: "claude-code".into(),
                session: "12938192381".into()
            }
        );
        assert_eq!(
            ActorId::parse("agent:omp:a:b:c").unwrap(),
            ActorId::Agent {
                harness: "omp".into(),
                session: "a:b:c".into()
            }
        );
        assert!(ActorId::parse("human:").is_err());
        assert!(ActorId::parse("robot:x").is_err());
        assert!(ActorId::parse("agent:Claude:1").is_err());
        assert_eq!(
            ActorId::parse("human:r@x.com").unwrap().to_string(),
            "human:r@x.com"
        );
    }
}
