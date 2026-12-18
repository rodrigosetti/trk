//! Offline import over admitted, private `SQLite` snapshots. A key is never
//! looked up outside its source namespace, including when there is only one hit.
mod archive;
mod candidate;
mod graph;
mod inventory;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::ops::{ID_ALPHABET, MIN_ID_LEN};
use crate::repository::Checkout;
use crate::{Code, Error, Result};
pub use candidate::{apply, verify};
use graph::Graph;
pub use inventory::Inventory;

pub struct Source<'a> {
    pub token: &'a str,
    pub root: &'a Path,
    pub db: &'a Connection,
    pub fingerprint: &'a str,
    pub inputs: &'a str,
    pub checkout: Option<&'a Checkout>,
}

/// token -> `entity_kind` -> exact `old_key` -> `destination_key`. Keep numeric
/// identifiers as strings too, including in the machine-readable export.
type Keys = BTreeMap<String, BTreeMap<String, String>>;

#[derive(Default, Serialize)]
pub struct Translation {
    pub mappings: BTreeMap<String, Keys>,
    pub status: BTreeMap<String, &'static str>,
    pub ambiguous_issues: BTreeMap<String, Vec<String>>,
    pub dependencies: Vec<graph::Edge>,
    pub references: Vec<graph::Reference>,
    pub decisions: Vec<String>,
    pub blockers: Vec<String>,
}

fn strings(db: &Connection, sql: &str) -> Result<Vec<String>> {
    Ok(db
        .prepare(sql)?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

fn reserve(used: &mut BTreeSet<String>, token: &str, kind: &str, key: &str) -> Result<String> {
    for attempt in 0..=u64::MAX {
        let hash = Sha256::digest(format!("{token}\0{kind}\0{key}\0{attempt}"));
        let id = if kind == "issue" {
            hash.iter()
                .take(MIN_ID_LEN)
                .map(|b| ID_ALPHABET.as_bytes()[(b & 31) as usize] as char)
                .collect()
        } else {
            let mut bytes = [0; 16];
            bytes.copy_from_slice(&hash[..16]);
            uuid::Builder::from_random_bytes(bytes)
                .into_uuid()
                .to_string()
        };
        if id != key && used.insert(id.clone()) {
            return Ok(id);
        }
    }
    Err(Error::new(
        Code::InvalidState,
        format!("no remaining {kind} keys"),
    ))
}

const TEXT_KEYS: &[(&str, &str)] = &[
    ("issue", "SELECT id FROM issue ORDER BY id"),
    ("run", "SELECT id FROM run ORDER BY id"),
    (
        "worker_attempt",
        "SELECT id FROM worker_attempt ORDER BY id",
    ),
    (
        "accepted_wait",
        "SELECT wait_id FROM accepted_wait ORDER BY wait_id",
    ),
    (
        "gate_result",
        "SELECT result_id FROM gate_result ORDER BY result_id",
    ),
    (
        "gate_attempt",
        "SELECT attempt_id FROM gate_result ORDER BY attempt_id",
    ),
    (
        "run_inbox",
        "SELECT message_id FROM run_inbox ORDER BY message_id",
    ),
    (
        "run_host",
        "SELECT instance_id FROM run_host UNION SELECT instance_id FROM run_inbox WHERE instance_id IS NOT NULL ORDER BY instance_id",
    ),
];
const INTEGER_KEYS: &[(&str, &str)] = &[("claim", "id"), ("event", "seq"), ("check_run", "seq")];

#[derive(Default)]
struct Allocator {
    used: BTreeMap<&'static str, BTreeSet<String>>,
    high: BTreeMap<&'static str, i64>,
    actors: BTreeMap<String, String>,
    sessions: BTreeMap<String, String>,
    repositories: BTreeMap<String, Checkout>,
}

impl Allocator {
    fn used_keys(&mut self, kind: &str) -> Result<&mut BTreeSet<String>> {
        self.used.get_mut(kind).ok_or_else(|| {
            Error::new(
                Code::InvalidState,
                format!("uninitialized import key space: {kind}"),
            )
        })
    }

    fn new(db: &Connection) -> Result<Self> {
        let mut a = Self::default();
        for &(kind, sql) in TEXT_KEYS.iter().chain(&[
            ("epic", "SELECT name FROM epic"),
            ("repository", "SELECT id FROM repository"),
        ]) {
            a.used.insert(kind, strings(db, sql)?.into_iter().collect());
        }
        for (kind, archive) in [
            ("accepted_wait", "schema25_accepted_wait"),
            ("gate_result", "schema25_gate_result"),
            ("gate_result", "schema25_legacy_wait_result"),
        ] {
            let mut prior =
                db.prepare("SELECT destination_key FROM import_mapping WHERE entity_kind=?1")?;
            let used = a.used_keys(kind)?;
            for key in prior.query_map([archive], |r| r.get(0))? {
                used.insert(key?);
            }
        }
        for &(kind, col) in INTEGER_KEYS {
            let mut high = db.query_row(
                &format!("SELECT coalesce(max({col}),0) FROM {kind}"),
                [],
                |r| r.get::<_, i64>(0),
            )?;
            if kind == "check_run" {
                high = high.max(db.query_row(
                    "SELECT coalesce(max(seq),0) FROM sqlite_sequence WHERE name='check_run'",
                    [],
                    |r| r.get(0),
                )?);
            }
            a.high.insert(kind, high);
        }
        a.actors = actors(db)?;
        a.sessions = sessions(db)?;
        a.repositories = db
            .prepare("SELECT id, primary_root,git_common_dir,git_identity FROM repository")?
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    Checkout {
                        primary_root: r.get(1)?,
                        git_common_dir: r.get(2)?,
                        git_identity: r.get(3)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(a)
    }

    fn allocate(&mut self, source: &Source<'_>, plan: &mut Translation) -> Result<()> {
        let Source {
            token,
            db,
            root,
            checkout,
            ..
        } = *source;
        let mut keys = Keys::new();
        for &(kind, sql) in TEXT_KEYS {
            let used = self.used_keys(kind)?;
            let mut map = BTreeMap::new();
            for old in strings(db, sql)? {
                let new = if kind != "issue" && used.insert(old.clone()) {
                    old.clone()
                } else {
                    reserve(used, token, kind, &old)?
                };
                map.insert(old, new);
            }
            keys.insert(kind.into(), map);
        }
        self.archive(source, &mut keys)?;
        for &(kind, col) in INTEGER_KEYS {
            let high = self.high.get_mut(kind).ok_or_else(|| {
                Error::new(
                    Code::InvalidState,
                    format!("missing high-water mark for {kind}"),
                )
            })?;
            let mut map = BTreeMap::new();
            for old in strings(
                db,
                &format!("SELECT CAST({col} AS TEXT) FROM {kind} ORDER BY {col}"),
            )? {
                *high = high.checked_add(1).ok_or_else(|| {
                    Error::new(Code::InvalidState, format!("no remaining {kind} keys"))
                })?;
                map.insert(old, high.to_string());
            }
            keys.insert(kind.into(), map);
        }
        // A revision usually points at the accepting lifecycle event. Earlier
        // snapshots also admit standalone revisions without an event. Keep
        // their order below every future native event instead of inventing
        // history or letting a stale gate win a later wait.
        let revisions = strings(
            db,
            "SELECT CAST(revision AS TEXT) FROM accepted_wait GROUP BY revision ORDER BY revision",
        )?;
        let linked = revisions.iter().all(|key| keys["event"].contains_key(key));
        let count = i64::try_from(revisions.len())
            .map_err(|_| Error::new(Code::InvalidState, "too many wait revisions"))?;
        for (revision, old) in (-count..0).zip(revisions) {
            let new = if linked {
                keys["event"][&old].clone()
            } else {
                revision.to_string()
            };
            keys.entry("wait_revision".into())
                .or_default()
                .insert(old, new);
        }
        // Historical rename endpoints are still referenced in append-only
        // events, even if no current epic has the old name.
        let epics = self.used_keys("epic")?;
        for old in strings(
            db,
            "SELECT name FROM epic UNION SELECT json_extract(payload,'$.from') FROM event WHERE op='epic_rename' AND json_type(payload,'$.from')='text' ORDER BY name",
        )? {
            let mut new = old.clone();
            for n in 2.. {
                if epics.insert(new.clone()) {
                    break;
                }
                new = format!("{old}-{n}");
            }
            if old != new {
                plan.decisions.push(format!(
                    "{token}: epic conflict: keep {old} distinct as {new}"
                ));
            }
            keys.entry("epic".into()).or_default().insert(old, new);
        }
        for (id, meta) in actors(db)? {
            if self
                .actors
                .entry(id.clone())
                .or_insert_with(|| meta.clone())
                != &meta
            {
                plan.blockers.push(format!(
                    "{token}: conflicting actor delegation or session metadata: {id}"
                ));
            }
            keys.entry("actor".into())
                .or_default()
                .insert(id.clone(), id);
        }
        for (actor, metadata) in sessions(db)? {
            if let Some(previous) = self.sessions.get(&actor) {
                if previous != &metadata {
                    plan.blockers.push(format!(
                        "{token}: conflicting actor session metadata in run history: {actor}"
                    ));
                }
            } else {
                self.sessions.insert(actor, metadata);
            }
        }
        for name in strings(db, "SELECT name FROM harness")? {
            keys.entry("harness".into())
                .or_default()
                .insert(name.clone(), name);
        }
        let path = root.to_string_lossy().into_owned();
        if let Some(repo) = checkout {
            let mut existing = None;
            for (id, known) in &self.repositories {
                if known == repo {
                    existing = Some(id.clone());
                } else if repo.git_identity == known.git_identity
                    || repo.primary_root == known.primary_root
                    || repo.git_common_dir == known.git_common_dir
                {
                    plan.blockers.push(format!(
                        "{token}: repository identity drift against {id}: {}",
                        repo.primary_root
                    ));
                }
            }
            let id = match existing {
                Some(id) => id,
                None => reserve(
                    self.used_keys("repository")?,
                    token,
                    "repository",
                    &repo.git_identity,
                )?,
            };
            self.repositories.insert(id.clone(), repo.clone());
            keys.entry("repository".into())
                .or_default()
                .insert(path.clone(), id);
        } else if self
            .repositories
            .values()
            .any(|r| Path::new(&r.primary_root) == root)
        {
            plan.blockers
                .push(format!("{token}: recorded checkout missing at {path}"));
        }
        keys.entry("source_root".into())
            .or_default()
            .insert(path, token.to_owned());
        keys.entry("source_inputs".into())
            .or_default()
            .insert(source.inputs.into(), token.to_owned());
        if let Some(anchor) = history_anchor(db)? {
            keys.entry("source_history".into())
                .or_default()
                .insert(anchor, token.to_owned());
        }
        plan.mappings.insert(token.to_owned(), keys);
        Ok(())
    }
}

fn actors(db: &Connection) -> Result<BTreeMap<String, String>> {
    Ok(db
        .prepare("SELECT id,json_array(kind,harness,on_behalf_of,json(meta)) FROM actor")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

// Agent identities include the harness session. Compare durable session
// identities across namespaces, not project-local branches or run keys.
fn sessions(db: &Connection) -> Result<BTreeMap<String, String>> {
    Ok(db
        .prepare(
            "SELECT actor,json_group_array(identity ORDER BY identity) FROM (
           SELECT DISTINCT r.actor,json_array(r.harness,r.host,r.launcher,r.terminal,c.agent,
             x.host_id,x.session_id,x.window_id,x.block_id,o.conversation,o.instance) AS identity
           FROM run r JOIN actor a ON a.id=r.actor JOIN claim c ON c.id=r.current_claim
           LEFT JOIN rex_run x ON x.run_id=r.id LEFT JOIN omp_run o ON o.run_id=r.id
           WHERE a.kind='agent'
         ) GROUP BY actor",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

// A changed copy can have both a different filesystem identity and different
// bytes. An overlapping immutable history is cause for review, never a match.
fn history_anchor(db: &Connection) -> Result<Option<String>> {
    let event: Option<String> = db
        .query_row(
            "SELECT json_array(seq,issue_id,actor,at,op,payload) FROM event ORDER BY seq LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(event.map(|text| data_encoding::HEXLOWER.encode(&Sha256::digest(text))))
}

///
/// # Errors
/// Reports unreadable snapshots, invalid history and exhausted destination keys.
pub fn translate(destination: &Connection, sources: &[Source<'_>]) -> Result<Translation> {
    let mut plan = Translation::default();
    let mut allocator = Allocator::new(destination)?;
    let mut graph = Graph::new(destination)?;
    let mut prior = BTreeMap::<String, String>::new();
    for row in destination
        .prepare("SELECT token,fingerprint FROM import_source ORDER BY token")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
    {
        let (token, hash) = row?;
        prior.insert(token, hash);
    }
    let mut stmt = destination
        .prepare("SELECT source_token,entity_kind,old_key,destination_key FROM import_mapping")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        plan.mappings
            .entry(r.get(0)?)
            .or_default()
            .entry(r.get(1)?)
            .or_default()
            .insert(r.get(2)?, r.get(3)?);
    }
    let mut seen = BTreeMap::new();
    let mut ordered: Vec<_> = sources.iter().collect();
    ordered.sort_by_key(|s| s.token);
    for s in &ordered {
        let token = s.token;
        let root = s.root.to_string_lossy();
        let anchor = history_anchor(s.db)?;
        let status = if let Some(hash) = prior.get(token) {
            let keys = plan.mappings.entry(token.into()).or_default();
            if hash != s.fingerprint
                || keys
                    .get("source_root")
                    .is_some_and(|m| !m.contains_key(root.as_ref()))
                || keys
                    .get("source_inputs")
                    .is_some_and(|m| !m.contains_key(s.inputs))
            {
                plan.blockers.push(format!("{token}: previously imported source diverged or moved; reconcile before proceeding"));
                "diverged"
            } else {
                for id in strings(s.db, "SELECT id FROM issue")? {
                    if !keys.get("issue").is_some_and(|m| m.contains_key(&id)) {
                        plan.blockers
                            .push(format!("{token}: incomplete prior import: {id}"));
                    }
                }
                "already_imported"
            }
        } else {
            let mut conflict = false;
            for (other, hash) in &prior {
                let keys = plan.mappings.get(other);
                if hash == s.fingerprint
                    || keys.is_some_and(|m| {
                        m.get("source_root")
                            .is_some_and(|p| p.contains_key(root.as_ref()))
                            || m.get("source_history")
                                .is_some_and(|a| anchor.as_ref().is_some_and(|k| a.contains_key(k)))
                    })
                {
                    plan.blockers.push(format!("{token}: possible copy, relocation or identity drift of {other}; reconcile explicitly"));
                    conflict = true;
                }
            }
            if let Some(other) = seen.insert(s.fingerprint, token) {
                plan.blockers.push(format!(
                    "{token}: identical snapshot to {other}; reconcile copied sources"
                ));
                conflict = true;
            }
            allocator.allocate(s, &mut plan)?;
            if conflict { "reconcile" } else { "new" }
        };
        plan.status.insert(token.into(), status);
    }
    graph.translate(&ordered, &mut plan)?;
    let mut first = BTreeMap::new();
    for (token, keys) in &plan.mappings {
        if let Some(issues) = keys.get("issue") {
            for old in issues.keys() {
                if let Some(previous) = first.insert(old, token) {
                    plan.ambiguous_issues
                        .entry(old.clone())
                        .or_insert_with(|| vec![previous.clone()])
                        .push(token.clone());
                }
            }
        }
    }
    Ok(plan)
}
