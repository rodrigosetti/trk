use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use rusqlite::Connection;
use serde::Serialize;

use super::{Source, Translation};
use crate::{Result, mentions::historical_references};

#[derive(Serialize)]
pub struct Edge {
    source: String,
    src: String,
    dst: String,
    blocker: Option<String>,
    blocked: Option<String>,
}

#[derive(Serialize)]
pub struct Reference {
    source: String,
    event: String,
    field: &'static str,
    old_key: String,
    destination_key: Option<String>,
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
                let blocked = resolve(plan, &roots, s, &dst);
                if let (Some(a), Some(b)) = (&blocker, &blocked) {
                    self.add(a.clone(), b.clone());
                } else {
                    plan.blockers.push(format!("{}: unresolved dependency {src} -> {dst}; supply or reconcile both endpoints",s.token));
                }
                plan.dependencies.push(Edge {
                    source: s.token.into(),
                    src,
                    dst,
                    blocker,
                    blocked,
                });
            }
            references(s, plan, &roots)?;
        }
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
                let n = self.incoming.get_mut(&dst).unwrap();
                *n -= 1;
                if *n == 0 {
                    ready.push(dst);
                }
            }
        }
        if !self.outgoing.is_empty() {
            plan.blockers
                .push("blocker cycle in combined dependency graph".into());
        }
        Ok(())
    }
}

fn references(s: &Source<'_>, plan: &mut Translation, roots: &Roots) -> Result<()> {
    let mut stmt =
        s.db.prepare("SELECT seq,op,payload FROM event ORDER BY seq")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let seq = row.get::<_, i64>(0)?.to_string();
        let op: String = row.get(1)?;
        let payload: serde_json::Value = serde_json::from_str(&row.get::<_, String>(2)?)?;
        if !payload.is_object() {
            plan.blockers
                .push(format!("{}: unknown structured event {seq}", s.token));
            continue;
        }
        let fields: &[(&str, &str)] = match op.as_str() {
            "create" => &[("followup_of", "issue")],
            "dep_add" | "dep_rm" => &[("blocker", "issue"), ("blocked", "issue")],
            "note" => &[("amends", "event")],
            _ => &[],
        };
        // Only known structured fields. Never replace numbers or strings in
        // arbitrary content, accepted snapshots, receipts or launch instructions.
        let lineage = [
            ("claim", "claim"),
            ("previous_claim", "claim"),
            ("resumed_from", "claim"),
            ("run_id", "run"),
            ("previous_run", "run"),
            ("wait_id", "accepted_wait"),
            ("result_id", "gate_result"),
            ("wait_delivery/claim", "claim"),
            ("gate_attempt/attempt_id", "gate_attempt"),
            ("gate_attempt/wait_id", "accepted_wait"),
            ("restoration_cause/event", "event"),
            ("restoration_cause/wait_id", "accepted_wait"),
            ("restoration_cause/result_id", "gate_result"),
            ("wait_delivery/cause/event", "event"),
            ("wait_delivery/cause/wait_id", "accepted_wait"),
            ("wait_delivery/cause/result_id", "gate_result"),
        ];
        for &(field, kind) in fields.iter().chain(&lineage) {
            let value = field.split('/').fold(&payload, |v, part| &v[part]);
            if value.is_null() && !matches!(field, "blocker" | "blocked") {
                continue;
            }
            let old_key = value
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| value.to_string());
            let destination_key = match kind {
                "issue" if value.is_string() => resolve(plan, roots, s, &old_key),
                "event" | "claim" if value.is_i64() => {
                    plan.mappings[s.token][kind].get(&old_key).cloned()
                }
                "run" | "accepted_wait" | "gate_attempt" | "gate_result" if value.is_string() => {
                    plan.mappings[s.token][kind].get(&old_key).cloned()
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
