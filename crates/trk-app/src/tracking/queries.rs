//! Tracking reads. A single observation is a snapshot, never a durable wait.
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use trk_core::error::bad_args;
use trk_core::model::{BlockerMode, State, parse_ts};
use trk_core::repository::Checkout;
use trk_core::view::{IssueView, Progress, With};
use trk_core::{Code, Ctx, Error, Result};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Read {
    List {
        checkout: Option<Checkout>,
        query: String,
        fields: Option<Vec<String>>,
        sort: Option<String>,
        limit: Option<usize>,
        ready: bool,
    },
    Show {
        ids: Vec<String>,
        with: String,
        verbose: bool,
        mentions: bool,
    },
    Observe {
        target: String,
        observer: Option<String>,
    },
    Log {
        id: Option<String>,
    },
    Runs {
        id: String,
    },
    Whoami {
        checkout: Option<Checkout>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        compact: bool,
    },
    Fields {
        checkout: Option<Checkout>,
        issue_type: Option<String>,
        verbose: bool,
    },
    Tags {},
    Complete {
        prefix: String,
    },
    Graph {
        id: Option<String>,
        query: Option<String>,
        depth: Option<usize>,
        dependents: bool,
    },
}

#[derive(Serialize, Deserialize)]
pub struct Listing<T> {
    pub items: Vec<T>,
    pub fields: Option<Vec<String>>,
}

/// # Errors
/// Rejects an empty list or any project-qualified issue reference.
pub fn show_ids(ids: &[String]) -> Result<()> {
    if ids.is_empty() {
        return Err(bad_args("show requires an issue ID"));
    }
    if let Some(qualified) = ids.iter().find(|id| id.contains(':')) {
        return Err(bad_args("project-qualified issue references are no longer supported")
            .with_detail("reference", qualified.as_str())
            .with_hint("use a canonical ID, or `trk import lookup OLD_ID --source TOKEN` for imported history"));
    }
    Ok(())
}

/// # Errors
/// Returns an error if the issue, requested mentions or launch history
/// cannot be resolved, read or serialized.
pub fn show(c: &Ctx<'_>, id: &str, with: With, verbose: bool, mentions: bool) -> Result<Value> {
    let mut issue = serde_json::to_value(crate::detail(c, id, with)?)?;
    if let Some(binding) = c.work_binding(id)? {
        issue["work_binding"] = json!(binding);
    }
    if mentions {
        let description =
            c.issue_references(id, issue["description"].as_str().unwrap_or_default())?;
        let mut answers = serde_json::Map::new();
        if let Some(fields) = issue["content"]["answers"].as_object() {
            for (field, text) in fields {
                let found = c.issue_references(id, text.as_str().unwrap_or_default())?;
                if !found.is_empty() {
                    answers.insert(field.clone(), json!(found));
                }
            }
        }
        let mut notes = Vec::new();
        if let Some(rows) = issue["notes"].as_array() {
            for note in rows {
                let found = c.issue_references(id, note["body"].as_str().unwrap_or_default())?;
                if !found.is_empty() {
                    notes.push(json!({"seq": note["seq"], "mentions": found}));
                }
            }
        }
        issue["mentions"] = json!({"description": description, "answers": answers, "notes": notes});
    }
    if !verbose && let Some(content) = issue["content"].as_object_mut() {
        content.remove("origin");
    }
    let id = issue["id"].as_str().unwrap_or(id);
    let events = c.log(id)?;
    let mut started_claims = BTreeMap::new();
    let mut started_runs = BTreeSet::new();
    if !verbose {
        for event in &events {
            if event.payload["changes"].get("claim.terminal").is_some()
                && let Some(claim) = event.payload["claim"].as_i64()
            {
                started_claims.insert(claim, event.seq);
            }
        }
        for run in c.run_history(id)? {
            if matches!(run.phase.as_str(), "started" | "waiting")
                || run.outcome.as_deref() == Some("session_ended")
            {
                started_runs.insert(String::from(run.id));
            }
        }
    }
    let mut launches = Vec::new();
    for mut event in events {
        let Some(plan) = event.payload.get_mut("launch_plan").map(Value::take) else {
            continue;
        };
        let mut launch =
            json!({"claim": event.payload["claim"], "at": event.at, "actor": event.actor});
        if verbose {
            launch["plan"] = plan;
        } else {
            let run_id = plan["run_id"]
                .as_str()
                .or_else(|| plan["identity"]["run_id"].as_str());
            // A saved plan is preparation, not proof that the launcher ran.
            let started = event.payload["claim"]
                .as_i64()
                .and_then(|claim| started_claims.get(&claim))
                .is_some_and(|seq| *seq > event.seq)
                || run_id.is_some_and(|id| started_runs.contains(id));
            launch["status"] = json!(if started { "started" } else { "prepared" });
            if let Some(binding) = plan.get("work_binding") {
                launch["work_binding"] = binding.clone();
            }
            launch["agent"] = plan["agent"]["reference"]["identity"]["name"].clone();
            launch["model"] = plan["model"].clone();
            if let Some(run_id) = run_id {
                launch["run_id"] = json!(run_id);
            }
        }
        launches.push(launch);
    }
    if !launches.is_empty() {
        issue["launches"] = Value::Array(launches);
    }
    Ok(issue)
}

// A graph needs neither issue bodies nor the complete execution history.
#[derive(Serialize, Deserialize)]
pub struct GraphNode {
    pub title: String,
    #[serde(rename = "type")]
    pub issue_type: String,
    pub state: State,
    pub close_reason: Option<String>,
    pub blocker_mode: BlockerMode,
    pub ready: bool,
    pub progress: Option<Progress>,
    pub blocked_by: Vec<String>,
    pub prerequisites: Vec<String>,
}

/// Traverse prerequisite or dependent edges from the selected issues.
///
/// # Errors
/// Returns an error if a visited issue cannot be loaded or any view lacks
/// dependency data. Request dependencies for both the seeds and `shown`.
pub fn graph(
    c: &Ctx<'_>,
    seeds: Vec<IssueView>,
    depth: usize,
    dependents: bool,
    shown: With,
) -> Result<BTreeMap<String, GraphNode>> {
    let mut nodes = BTreeMap::new();
    let mut pending: VecDeque<(String, usize)> = VecDeque::new();
    let mut seeds = seeds.into_iter();
    loop {
        // Insert all seeds before expanding; first visit always has the shortest hop count.
        let (issue, hop) = if let Some(issue) = seeds.next() {
            (issue, 0)
        } else if let Some((id, hop)) = pending.pop_front() {
            if nodes.contains_key(&id) {
                continue;
            }
            (c.issue_view(&c.issue(&id)?, shown)?, hop)
        } else {
            break;
        };
        let deps = issue
            .deps
            .ok_or_else(|| bad_args("graph requires issue views with dependencies"))?;
        let prerequisites: Vec<_> = deps.blocked_by.into_iter().map(|edge| edge.id).collect();
        if hop < depth {
            if dependents {
                pending.extend(deps.blocks.into_iter().map(|edge| (edge.id, hop + 1)));
            } else {
                pending.extend(prerequisites.iter().map(|id| (id.clone(), hop + 1)));
            }
        }
        nodes.insert(
            issue.id,
            GraphNode {
                title: issue.title,
                issue_type: issue.issue_type,
                state: issue.state,
                close_reason: issue.close_reason,
                blocker_mode: issue.blocker_mode,
                ready: issue.derived.ready,
                progress: issue.derived.progress,
                blocked_by: issue.derived.blocked_by,
                prerequisites,
            },
        );
    }
    Ok(nodes)
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub struct ObserverClaim {
    issue: trk_core::identity::IssueId,
    id: i64,
    generation: trk_core::identity::AuthorityGeneration,
}

#[derive(Serialize, Deserialize)]
pub struct Observation {
    pub claim: Option<ObserverClaim>,
    pub revision: Option<i64>,
}

/// # Errors
/// Rejects empty or project-qualified target and observer IDs.
pub fn observation_ids(target: &str, observer: Option<&str>) -> Result<()> {
    for id in [Some(target), observer].into_iter().flatten() {
        if id.is_empty() || id.contains(':') {
            return Err(bad_args(
                "observe requires an exact issue ID from this installation, not a path-qualified ID",
            ));
        }
    }
    Ok(())
}

#[must_use]
pub fn outcome(issue: &str, value: &str) -> Error {
    Error::new(
        Code::InvalidState,
        format!("observation of {issue}: {value}"),
    )
    .with_issue(issue)
    .with_detail("outcome", value)
}

fn managed_claim(c: &Ctx<'_>) -> Result<Option<ObserverClaim>> {
    let Some(authority) = &c.opts.run_authority else {
        return Ok(None);
    };
    let run = c.run_record(&authority.run_id)?;
    let fail = || {
        Error::new(
            Code::NotPermitted,
            "observation requires the original current run claim",
        )
    };
    if c.actor
        .as_ref()
        .is_none_or(|actor| actor.to_string() != run.actor)
        || run.ended_at.is_some()
        || authority
            .generation
            .is_some_and(|g| g != run.authority_generation)
    {
        return Err(fail());
    }
    let claim = c.active_claim(&run.issue_id)?.ok_or_else(fail)?;
    let current: bool = c.conn.query_row(
        "SELECT current_claim = ?2 FROM run WHERE id = ?1",
        (&run.id, claim.id),
        |r| r.get(0),
    )?;
    if !current
        || claim.actor != run.actor
        || claim.run_id.as_ref() != Some(&run.id)
        || claim.authority_generation != Some(run.authority_generation)
        || claim
            .lease_until
            .as_deref()
            .is_some_and(|until| parse_ts(until).is_none_or(|until| until <= c.now))
    {
        return Err(fail());
    }
    Ok(Some(ObserverClaim {
        issue: run.issue_id,
        id: claim.id,
        generation: run.authority_generation,
    }))
}

impl Observation {
    /// # Errors
    /// Rejects missing issues, stale managed claims, observer mismatches,
    /// dependency cycles and abandoned targets. Propagates store errors.
    pub fn read(c: &Ctx<'_>, target: &str, observer: Option<&str>) -> Result<Self> {
        observation_ids(target, observer)?;
        let issue = c.issue(target)?; // Exact lookup, never resolve a prefix.
        let claim = managed_claim(c)?;
        if let (Some(observer), Some(managed)) = (observer, &claim)
            && observer != managed.issue.as_str()
        {
            return Err(Error::new(
                Code::NotPermitted,
                "observer does not match the inherited run",
            ));
        }
        if let Some(observer) = observer.or_else(|| claim.as_ref().map(|m| m.issue.as_str())) {
            c.issue(observer)?;
            let cycle: bool = c.conn.query_row(
                "WITH RECURSIVE reach(id) AS (
                    SELECT ?1 UNION SELECT d.dst FROM dep d JOIN reach r ON d.src = r.id
                 ) SELECT EXISTS(SELECT 1 FROM reach WHERE id = ?2)",
                [observer, target],
                |r| r.get(0),
            )?;
            if cycle {
                return Err(Error::new(
                    Code::Cycle,
                    "cannot observe self or a target depending on the observer",
                ));
            }
        }
        let revision = if issue.state != State::Closed {
            None
        } else if issue.close_reason.as_deref() != Some("done") {
            return Err(outcome(target, "abandoned"));
        } else {
            Some(c.issue_revision(target)?)
        };
        Ok(Self { claim, revision })
    }
}
