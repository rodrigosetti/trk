//! Domain types for rows in the data tables.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Code, Error, Result};

/// RFC 3339 UTC with second precision: `2026-11-18T18:02:11Z`.
pub fn fmt_ts(ts: jiff::Timestamp) -> String {
    ts.round(jiff::Unit::Second)
        .unwrap_or(ts)
        .strftime("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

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

    pub fn is_agent(&self) -> bool {
        matches!(self, ActorId::Agent { .. })
    }

    pub fn harness(&self) -> Option<&str> {
        match self {
            ActorId::Agent { harness, .. } => Some(harness),
            _ => None,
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

    pub fn as_str(self) -> &'static str {
        match self {
            State::Open => "open",
            State::Claimed => "claimed",
            State::Waiting => "waiting",
            State::Closed => "closed",
        }
    }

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
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Any => "any",
        }
    }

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

/// Exit code of a waiting condition that means "retry"
/// (`EX_TEMPFAIL`). Exit 0 follows the wait's `OnPass` action.
pub const CHECK_RETRY_EXIT: i32 = 75;

/// What a successful wait with a condition does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnPass {
    #[default]
    Close,
    Wake,
}

impl OnPass {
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
    pub waiting_check: Option<String>,
    #[serde(default)]
    pub waiting_on_pass: OnPass,
    /// Seconds between condition runs.
    pub check_interval: Option<i64>,
    pub next_check_at: Option<String>,
    pub last_check_at: Option<String>,
    pub last_check_exit: Option<i64>,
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
    pub issue_id: String,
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
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority_generation: Option<i64>,
    pub released_at: Option<String>,
    pub release_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Event {
    pub seq: i64,
    pub issue_id: Option<String>,
    pub actor: String,
    pub at: String,
    #[serde(serialize_with = "serialize_event_op")]
    pub op: String,
    #[serde(serialize_with = "serialize_event_payload")]
    pub payload: Value,
}

fn serialize_event_op<S: serde::Serializer>(op: &str, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(if op == "check" { "condition" } else { op })
}

fn serialize_event_payload<S: serde::Serializer>(
    payload: &Value,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    CanonicalEventPayload(payload).serialize(serializer)
}

struct CanonicalEventPayload<'a>(&'a Value);

impl Serialize for CanonicalEventPayload<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let Some(object) = self.0.as_object() else {
            return self.0.serialize(serializer);
        };
        let mut map = serializer.serialize_map(None)?;
        for (key, value) in object {
            let canonical = match key.as_str() {
                "check" => "condition",
                "by_check" => "by_condition",
                "check_unlock" => "queue_unlock",
                "check_wake_failed" => "condition_wake_failed",
                key => key,
            };
            if canonical != key.as_str() && object.contains_key(canonical) {
                continue;
            }
            if key == "pass_woken" {
                map.serialize_entry(canonical, &CanonicalEventPayload(value))?;
            } else {
                map.serialize_entry(canonical, value)?;
            }
        }
        map.end()
    }
}

/// The other end of a `blocks` edge.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Edge {
    pub id: String,
    pub title: String,
    pub state: State,
    pub priority: String,
    pub epic: Option<String>,
    #[serde(default)]
    pub close_reason: Option<String>,
}

impl Edge {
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

    #[test]
    fn historical_events_serialize_with_canonical_condition_vocabulary() {
        let event = Event {
            seq: 1,
            issue_id: Some("trk-1".into()),
            actor: "human:a@example.com".into(),
            at: "2026-11-20T10:00:00Z".into(),
            op: "check".into(),
            payload: serde_json::json!({
                "check": "exit 0",
                "by_check": true,
                "pass_woken": {"check": "exit 0", "reason": "review pending"},
                "wake": {
                    "status": "send_unavailable",
                    "detail": "The launcher has no delivery route.",
                    "next_action": "trk run trk-1",
                },
                "result": "pass_reopened",
            }),
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["op"], "condition");
        assert_eq!(value["payload"]["condition"], "exit 0");
        assert_eq!(value["payload"]["by_condition"], true);
        assert_eq!(value["payload"]["pass_woken"]["condition"], "exit 0");
        assert!(value["payload"].get("check").is_none());
        assert!(value["payload"].get("by_check").is_none());
        assert!(value["payload"]["pass_woken"].get("check").is_none());
        assert_eq!(value["payload"]["wake"], event.payload["wake"]);
        assert_eq!(value["payload"]["result"], "pass_reopened");
    }
}
