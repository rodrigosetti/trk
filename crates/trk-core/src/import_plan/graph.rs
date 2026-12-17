use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use rusqlite::Connection;
use serde::Serialize;

use super::{Source, Translation};
use crate::{Code, Error, Result, mentions::historical_references};

#[derive(Serialize)]
pub struct Edge {
    pub(super) source: String,
    pub(super) src: String,
    pub(super) dst: String,
    pub(super) blocker: Option<String>,
    pub(super) blocked: Option<String>,
}

#[derive(Serialize)]
pub struct Reference {
    pub(super) source: String,
    pub(super) event: String,
    pub(super) field: &'static str,
    pub(super) old_key: String,
    pub(super) destination_key: Option<String>,
}

/// Only compare to explicit roots and the destination ledger. A mention may
/// point at a removed checkout; it never grants permission to open a path.
fn normalized(root: &Path, path: &str) -> PathBuf {
    let mut target = PathBuf::new();
    for component in root.join(path).components() {
        match component {
            Component::ParentDir => {
                target.pop();
            }
            Component::CurDir => (),
            c => target.push(c),
        }
    }
    target
}

type Roots = BTreeMap<PathBuf, BTreeSet<String>>;

fn resolve(plan: &mut Translation, roots: &Roots, s: &Source<'_>, key: &str) -> Option<String> {
    let (token, old) = match key.split_once(':') {
        Some(("." | "./", old)) => (s.token, old),
        Some((qualifier, old)) => {
            let candidates = roots.get(&normalized(s.root, qualifier))?;
            if candidates.len() != 1 {
                return None;
            }
            let target = candidates.first()?;
            plan.mappings
                .get_mut(s.token)?
                .entry("source_path".into())
                .or_default()
                .insert(qualifier.into(), target.clone());
            (target.as_str(), old)
        }
        None => (s.token, key),
    };
    plan.mappings.get(token)?.get("issue")?.get(old).cloned()
}

#[derive(Default)]
pub(super) struct Graph {
    outgoing: BTreeMap<String, Vec<String>>,
    incoming: BTreeMap<String, usize>,
}

impl Graph {
    pub(super) fn new(db: &Connection) -> Result<Self> {
        let mut graph = Self::default();
        for pair in db
            .prepare("SELECT src,dst FROM dep")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        {
            let (src, dst) = pair?;
            graph.add(src, dst);
        }
        Ok(graph)
    }

    fn add(&mut self, src: String, dst: String) {
        self.incoming.entry(src.clone()).or_default();
        *self.incoming.entry(dst.clone()).or_default() += 1;
        self.outgoing.entry(src).or_default().push(dst);
    }

    pub(super) fn translate(
        &mut self,
        sources: &[&Source<'_>],
        plan: &mut Translation,
    ) -> Result<()> {
        let mut roots = Roots::new();
        for (token, keys) in &plan.mappings {
            if let Some(paths) = keys.get("source_root") {
                for root in paths.keys() {
                    roots.entry(root.into()).or_default().insert(token.clone());
                }
            }
        }
        for s in sources {
            if matches!(plan.status[s.token], "already_imported" | "diverged") {
                continue;
            }
            for row in
                s.db.prepare("SELECT src,dst FROM dep ORDER BY src,dst")?
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            {
                let (src, dst) = row?;
                let blocker = resolve(plan, &roots, s, &src);
                let dependent = resolve(plan, &roots, s, &dst);
                if let (Some(a), Some(b)) = (&blocker, &dependent) {
                    self.add(a.clone(), b.clone());
                } else {
                    plan.blockers.push(format!("{}: unresolved dependency {src} -> {dst}; supply or reconcile both endpoints",s.token));
                }
                plan.dependencies.push(Edge {
                    source: s.token.into(),
                    src,
                    dst,
                    blocker,
                    blocked: dependent,
                });
            }
            references(s, plan, &roots)?;
        }
        if !self.acyclic()? {
            plan.blockers
                .push("blocker cycle in combined dependency graph".into());
        }
        Ok(())
    }

    pub(super) fn acyclic(&mut self) -> Result<bool> {
        // Kahn's algorithm includes the populated destination, not merely each
        // source in isolation. Do not recurse on user-controlled graph depth.
        let mut ready: Vec<_> = self
            .incoming
            .iter()
            .filter(|(_, n)| **n == 0)
            .map(|(id, _)| id.clone())
            .collect();
        while let Some(src) = ready.pop() {
            for dst in self.outgoing.remove(&src).into_iter().flatten() {
                let n = self
                    .incoming
                    .get_mut(&dst)
                    .filter(|n| **n > 0)
                    .ok_or_else(|| {
                        Error::new(
                            Code::InvalidState,
                            format!("missing incoming edge for {dst}"),
                        )
                    })?;
                *n -= 1;
                if *n == 0 {
                    ready.push(dst);
                }
            }
        }
        Ok(self.outgoing.is_empty())
    }
}

// The same cause is recorded at restoration, delivery and disposition. The
// revision is the sequence of the last lifecycle event, not a wall clock.
macro_rules! cause {
    ($prefix:literal) => {
        [
            (concat!($prefix, "/event"), "event"),
            (concat!($prefix, "/event_id"), "event"),
            (concat!($prefix, "/wait_revision"), "event"),
            (concat!($prefix, "/pass_wake_authorization"), "event"),
            (concat!($prefix, "/wait_id"), "accepted_wait"),
            (concat!($prefix, "/result_id"), "gate_result"),
            (concat!($prefix, "/previous_run"), "run"),
        ]
    };
}

// Only known structured fields. Never replace numbers or strings in
// arbitrary content, accepted snapshots, receipts or launch instructions.
const LINEAGE: &[(&str, &str)] = &[
    ("claim", "claim"),
    ("previous_claim", "claim"),
    ("resumed_from", "claim"),
    ("replaced_from", "claim"),
    ("pass_wake_authorization", "event"),
    ("run", "run"),
    ("worker_attempt", "worker_attempt"),
    ("gc_session/claim", "claim"),
    ("launch_delivery/run_id", "run"),
    ("run_resources/run_id", "run"),
    ("launch_plan/run_id", "run"),
    ("launch_plan/identity/run_id", "run"),
    ("launch_plan/issue/id", "issue"),
    ("launch_plan/issue/claim/run_id", "run"),
    ("epic", "epic"),
    ("changes/epic/from", "epic"),
    ("changes/epic/to", "epic"),
    ("run_id", "run"),
    ("previous_run", "run"),
    ("wait_id", "accepted_wait"),
    ("result_id", "gate_result"),
    ("wait_delivery/claim", "claim"),
    ("gate_attempt/attempt_id", "gate_attempt"),
    ("gate_attempt/wait_id", "accepted_wait"),
    ("gate_disposition/result_id", "gate_result"),
    ("gate_disposition/claim", "claim"),
    ("resume/claim", "claim"),
    ("resume/previous_claim", "claim"),
    ("resume/previous_run", "run"),
    ("resume/wait_id", "accepted_wait"),
    ("resume/wait_revision", "event"),
    ("pass_wake_authorized/previous_claim", "claim"),
    ("pass_wake_authorized/wait_id", "accepted_wait"),
    ("pass_wake_authorized/wait_revision", "event"),
    ("pass_wake_authorized/resume_event", "event"),
    (
        "pass_wake_authorization_consumed/authorization_event",
        "event",
    ),
    ("pass_wake_authorization_consumed/claim", "claim"),
    ("pass_wake_authorization_consumed/previous_claim", "claim"),
];

fn references(s: &Source<'_>, plan: &mut Translation, roots: &Roots) -> Result<()> {
    let mut stmt =
        s.db.prepare("SELECT seq,op,payload FROM event ORDER BY seq")?;
    let mut rows = stmt.query([])?;
    let archived = plan.mappings[s.token].contains_key("schema25_accepted_wait");
    while let Some(row) = rows.next()? {
        let seq = row.get::<_, i64>(0)?.to_string();
        let op: String = row.get(1)?;
        let payload: serde_json::Value = serde_json::from_str(&row.get::<_, String>(2)?)?;
        let Some(object) = payload.as_object() else {
            plan.blockers
                .push(format!("{}: unknown structured event {seq}", s.token));
            continue;
        };
        if payload.get("repository_id").is_some_and(|v| !v.is_null())
            || payload["changes"].get("repository_id").is_some()
            || object.iter().any(|(field, value)| {
                (value.is_object() || value.is_array())
                    && !matches!(
                        field.as_str(),
                        "changes"
                            | "content"
                            | "tags"
                            | "launch_plan"
                            | "launch_delivery"
                            | "gc_session"
                            | "run_resources"
                            | "queue"
                            | "worker"
                            | "worker_rex_destination"
                            | "queue_unlock"
                            | "wake"
                            | "resume"
                            | "gate_attempt"
                            | "gate_disposition"
                            | "wait_delivery"
                            | "pass_wake_authorized"
                            | "pass_wake_authorization_consumed"
                            | "restoration_cause"
                            | "pass_woken"
                            | "cause"
                    )
            })
        {
            plan.blockers
                .push(format!("{}: unknown structured event {seq}", s.token));
        }
        // Archive inventory binds these to the original release, check/note
        // and (when present) retired wait/result pair.
        let restoration = &payload["restoration_cause"];
        let delivery = &payload["wait_delivery"]["cause"];
        let old_claim = archived
            && op == "claim"
            && matches!(
                restoration["kind"].as_str(),
                Some("condition" | "chat_resume")
            );
        let old_delivery = archived && op == "note" && delivery["kind"] == "condition";
        for (value, historical) in [
            (restoration, old_claim),
            (delivery, old_delivery),
            (&payload["pass_wake_authorization_consumed"]["cause"], false),
            (&payload["cause"], false),
        ] {
            if !value.is_null()
                && !historical
                && !matches!(
                    value["kind"].as_str(),
                    Some("chat_reply" | "human_resume" | "gate_result")
                )
            {
                plan.blockers.push(format!(
                    "{}: unknown restoration cause in event {seq}",
                    s.token
                ));
            }
        }
        let fields: &[(&str, &str)] = match op.as_str() {
            "create" => &[("followup_of", "issue")],
            "dep_add" | "dep_rm" => &[("blocker", "issue"), ("blocked", "issue")],
            "note" => &[("amends", "event")],
            "epic_create" | "epic_archive" => &[("name", "epic")],
            "epic_rename" => &[("from", "epic"), ("to", "epic")],
            _ => &[],
        };
        let causes = [
            cause!("restoration_cause"),
            cause!("wait_delivery/cause"),
            cause!("pass_woken"),
            cause!("pass_wake_authorization_consumed/cause"),
            cause!("cause"),
        ];
        let wake = payload["wake"].is_object().then_some(("revision", "event"));
        for &(field, kind) in fields
            .iter()
            .chain(LINEAGE)
            .chain(causes.iter().flatten())
            .chain(&wake)
        {
            let value = field.split('/').fold(&payload, |v, part| &v[part]);
            if value.is_null() && !matches!(field, "blocker" | "blocked") {
                continue;
            }
            let old_key = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned);
            let historical = (old_claim && field.starts_with("restoration_cause/"))
                || (old_delivery && field.starts_with("wait_delivery/cause/"));
            let destination_key = match kind {
                "accepted_wait" | "gate_result" if historical && value.is_string() => {
                    let archive = if kind == "accepted_wait" {
                        "schema25_accepted_wait"
                    } else {
                        "schema25_legacy_wait_result"
                    };
                    plan.mappings[s.token]
                        .get(archive)
                        .and_then(|keys| keys.get(&old_key))
                        .cloned()
                }
                "issue" if value.is_string() => resolve(plan, roots, s, &old_key),
                "event" if !historical && value.is_i64() && field.ends_with("/wait_revision") => {
                    let keys = &plan.mappings[s.token];
                    keys.get("wait_revision")
                        .and_then(|m| m.get(&old_key))
                        .or_else(|| keys["event"].get(&old_key))
                        .cloned()
                }
                "event" | "claim" if value.is_i64() => {
                    plan.mappings[s.token][kind].get(&old_key).cloned()
                }
                "run" | "accepted_wait" | "gate_attempt" | "gate_result" | "worker_attempt"
                | "epic"
                    if value.is_string() =>
                {
                    plan.mappings[s.token]
                        .get(kind)
                        .and_then(|keys| keys.get(&old_key))
                        .or_else(|| {
                            // Only the historical wait event may name retired
                            // evidence. Never resolve a gate or wake against it.
                            if op == "wait" && field == "wait_id" {
                                plan.mappings[s.token]
                                    .get("schema25_accepted_wait")?
                                    .get(&old_key)
                            } else {
                                None
                            }
                        })
                        .cloned()
                }
                _ => None,
            };
            if destination_key.is_none() {
                plan.blockers.push(format!(
                    "{}: unresolved {field} in event {seq}: {old_key}",
                    s.token
                ));
            }
            plan.references.push(Reference {
                source: s.token.into(),
                event: seq.clone(),
                field,
                old_key,
                destination_key,
            });
        }
    }
    historical_mentions(s, plan, roots)
}

fn historical_mentions(s: &Source<'_>, plan: &mut Translation, roots: &Roots) -> Result<()> {
    let mut missing = BTreeSet::new();
    for sql in [
        "SELECT title FROM issue UNION ALL SELECT description FROM issue",
        "SELECT a.value FROM issue i,json_each(i.content,'$.answers') a WHERE a.type='text'",
        "SELECT json_extract(payload,'$.body') FROM event WHERE op='note' AND json_type(payload,'$.body')='text'",
    ] {
        let mut stmt = s.db.prepare(sql)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let text = row.get::<_, String>(0)?;
            for (path, id) in historical_references(&text) {
                let spelling = format!("{path}:{id}");
                if resolve(plan, roots, s, &spelling).is_none() {
                    missing.insert(spelling);
                }
            }
        }
    }
    for mention in missing {
        plan.decisions.push(format!(
            "{}: unresolved historical mention {mention}; preserve text",
            s.token
        ));
    }
    Ok(())
}
