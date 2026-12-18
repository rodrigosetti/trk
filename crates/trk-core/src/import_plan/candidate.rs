//! Build only in a private installation backup. Stream the same reviewed
//! projections into indexed comparisons during read-only verification; never
//! attach a source database, disable triggers, or invoke lifecycle operations.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{
    Connection, OptionalExtension, Row, Statement,
    types::{ToSqlOutput, ValueRef},
};
use serde_json::Value;

use super::graph::{Edge, Reference};
use super::{Graph, Inventory, Keys, Source, Translation, actors, strings};
use crate::{Code, Error, Result};

fn invalid(message: impl Into<String>) -> Error {
    Error::new(Code::InvalidState, message)
}

fn admitted(db: &Connection, name: &str) -> Result<Inventory> {
    let inventory = Inventory::inspect(db)?;
    if !inventory.blockers.is_empty() {
        return Err(invalid(format!(
            "{name}: {}",
            inventory.blockers.join("; ")
        )));
    }
    Ok(inventory)
}

/// Import new sources in reviewed order. The destination backup is never a
/// live Store: in particular, opening it must not sweep claims or start work.
///
/// # Errors
/// Aborts the transaction if admission, translation, insertion or integrity checks fail.
pub fn apply(
    candidate: &mut Connection,
    sources: &[Source<'_>],
    translation: &Translation,
) -> Result<()> {
    candidate.pragma_update(None, "foreign_keys", true)?;
    let tx = candidate.transaction()?;
    // Runs and claims reference each other. Defer the constraints, not the
    // values: both sides are inserted once, with their final identifiers.
    tx.pragma_update(None, "defer_foreign_keys", true)?;
    let mut target = Target::new(&tx, &tx, false)?;
    target.import(sources, translation)?;
    if target.added {
        // The installation's issue/note triggers build documents from authored
        // rows, never from a source's potentially stale FTS shadow tables.
        tx.execute("INSERT INTO search(search) VALUES ('integrity-check')", [])?;
        check_graph(&tx)?;
    }
    tx.commit()?;
    Ok(())
}

/// Check all previous destination rows, every projected row and immutable
/// ledger entry, as well as independently derived graph and search state.
///
/// # Errors
/// Reports integrity failures, inconsistent projections and database errors.
pub fn verify(
    candidate: &Connection,
    destination: &Connection,
    sources: &[Source<'_>],
    translation: &Translation,
) -> Result<()> {
    if strings(candidate, "PRAGMA integrity_check")? != ["ok"]
        || candidate.prepare("PRAGMA foreign_key_check")?.exists([])?
    {
        return Err(invalid(
            "candidate failed SQLite integrity or foreign key check",
        ));
    }
    let mut target = Target::new(candidate, destination, true)?;
    for table in target.counts.keys() {
        verify_existing(candidate, destination, table)?;
    }
    target.import(sources, translation)?;
    let actual = admitted(candidate, "candidate")?;
    if actual.counts != target.counts || actual.states != target.states {
        return Err(
            invalid("candidate entity or lifecycle counts differ from inputs")
                .with_detail("expected", serde_json::json!(target.counts))
                .with_detail("actual", serde_json::json!(actual.counts)),
        );
    }
    // The schema already enforces unique imported issues, claims, runs and
    // events. Also check the historical identities without dedicated indexes.
    if candidate
        .prepare(
            "SELECT 1 FROM import_mapping
         WHERE entity_kind IN ('worker_attempt','run_host','run_inbox','check_run',
                               'accepted_wait','gate_result','gate_attempt',
                               'schema25_accepted_wait','schema25_gate_result')
         GROUP BY entity_kind,destination_key HAVING count(*)>1 LIMIT 1",
        )?
        .exists([])?
    {
        return Err(invalid(
            "multiple source identities map to the same history row",
        ));
    }
    check_graph(candidate)?;
    let mut ready = strings(destination, "SELECT id FROM ready")?
        .into_iter()
        .collect::<BTreeSet<_>>();
    for source in sources {
        if translation.status[source.token] == "new" {
            let keys = &translation.mappings[source.token];
            for old in strings(source.db, "SELECT id FROM ready")? {
                ready.insert(mapped(keys, "issue", &old)?.to_owned());
            }
        }
    }
    if !strings(candidate, "SELECT id FROM ready ORDER BY id")?
        .into_iter()
        .eq(ready)
    {
        return Err(invalid(
            "candidate readiness differs from the reviewed graph",
        ));
    }
    check_search(candidate)
}

fn check_graph(db: &Connection) -> Result<()> {
    if !Graph::new(db)?.acyclic()? {
        return Err(invalid("candidate contains a dependency cycle"));
    }
    Ok(())
}

fn check_search(db: &Connection) -> Result<()> {
    // Compare multisets, including repeated notes and amendments. No writable
    // FTS command is available on an inspected, query-only snapshot.
    if db
        .prepare(
            "WITH docs(issue_id,source,body,n) AS (
           SELECT id,'issue',title || ' ' || description,1 FROM issue
           UNION ALL SELECT issue_id,'note',body,1 FROM note
           UNION ALL SELECT issue_id,source,body,-1 FROM search
         ) SELECT 1 FROM docs GROUP BY issue_id,source,body HAVING sum(n)<>0 LIMIT 1",
        )?
        .exists([])?
    {
        return Err(invalid(
            "candidate search documents differ from issue or note content",
        ));
    }
    let mut docs = db.prepare("SELECT rowid,body FROM search WHERE body IS NOT NULL")?;
    let mut matches = db.prepare("SELECT 1 FROM search WHERE rowid=?1 AND search MATCH ?2")?;
    let mut rows = docs.query([])?;
    while let Some(row) = rows.next()? {
        let body = text(row, 1)?;
        // A complete ASCII word delimited by whitespace has an unambiguous
        // unicode61 token boundary, including on mixed-language pages.
        if let Some(word) = body
            .split_ascii_whitespace()
            .find(|w| w.len() <= 64 && w.bytes().all(|b| b.is_ascii_alphanumeric()))
            && !matches.exists(rusqlite::params![
                row.get::<_, i64>(0)?,
                format!("\"{word}\"")
            ])?
        {
            return Err(invalid("candidate search missed indexed content"));
        }
    }
    Ok(())
}

fn verify_existing(candidate: &Connection, destination: &Connection, table: &str) -> Result<()> {
    // Tables come from the admitted installation layout, not the project.
    // Rowid matters for e.g. latest gate result and inbox delivery order.
    // The API journal is WITHOUT ROWID: replay is keyed by the request UUID.
    let key = if table == "api_operation" {
        "id"
    } else {
        "rowid"
    };
    let table = table.replace('"', "\"\"");
    let mut input =
        destination.prepare(&format!("SELECT {key},* FROM \"{table}\" ORDER BY {key}"))?;
    let mut output = candidate.prepare(&format!("SELECT * FROM \"{table}\" WHERE {key}=?1"))?;
    let columns = output.column_count();
    let mut rows = input.query([])?;
    while let Some(old) = rows.next()? {
        let id = old.get_ref(0)?;
        let label = || match id {
            ValueRef::Integer(row) => row.to_string(),
            ValueRef::Blob(uuid) => data_encoding::HEXLOWER.encode(uuid),
            _ => "with invalid key".to_owned(),
        };
        let mut found = output.query([ToSqlOutput::Borrowed(id)])?;
        let Some(new) = found.next()? else {
            return Err(invalid(format!(
                "candidate lost destination {table} row {}",
                label()
            )));
        };
        for i in 0..columns {
            if old.get_ref(i + 1)? != new.get_ref(i)? {
                return Err(invalid(format!(
                    "candidate changed destination {table} row {}",
                    label()
                )));
            }
        }
    }
    Ok(())
}

// Only history is imported. In particular there are no queues, settings,
// destination bindings, lock holders, session PIDs or process preparations.
// Retired host/inbox receipts and *ended* worker attempts are historical rows.
const HISTORY: &[&str] = &[
    "harness",
    "actor",
    "epic",
    "issue",
    "link",
    "dep",
    "claim",
    "run",
    "event",
    "worker_attempt",
    "rex_run",
    "omp_run",
    "omp_instance",
    "run_host",
    "run_inbox",
    "check_run",
    "accepted_wait",
    "gate_result",
    "wait_delivery",
];

struct Target<'a> {
    db: &'a Connection,
    verify: bool,
    added: bool,
    counts: BTreeMap<String, i64>,
    states: BTreeMap<String, i64>,
    harnesses: BTreeSet<String>,
    actors: BTreeMap<String, String>,
    repositories: BTreeSet<String>,
}

impl<'a> Target<'a> {
    fn new(db: &'a Connection, destination: &Connection, verify: bool) -> Result<Self> {
        let inventory = admitted(destination, "destination")?;
        Ok(Self {
            db,
            verify,
            added: false,
            counts: inventory.counts,
            states: inventory.states,
            harnesses: strings(destination, "SELECT name FROM harness")?
                .into_iter()
                .collect(),
            actors: actors(destination)?,
            repositories: strings(destination, "SELECT id FROM repository")?
                .into_iter()
                .collect(),
        })
    }

    fn import(&mut self, sources: &[Source<'_>], plan: &Translation) -> Result<()> {
        if !plan.blockers.is_empty() {
            return Err(invalid(plan.blockers.join("; ")));
        }
        let mut ordered = sources.iter().collect::<Vec<_>>();
        ordered.sort_by_key(|s| s.token);
        if !ordered
            .iter()
            .map(|s| s.token)
            .eq(plan.status.keys().map(String::as_str))
        {
            return Err(invalid("participating sources differ from review"));
        }
        let mut references = plan.references.as_slice();
        let mut edges = plan.dependencies.as_slice();
        for source in ordered {
            let token = source.token;
            match plan.status.get(token).copied() {
                Some("already_imported") if self.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM import_source WHERE token=?1 AND fingerprint=?2)",
                    [token, source.fingerprint], |r| r.get::<_, bool>(0),
                )? => continue,
                Some("new") => (),
                _ => return Err(invalid(format!("{token}: unresolved source identity"))),
            }
            let keys = plan
                .mappings
                .get(token)
                .ok_or_else(|| invalid("missing source namespace"))?;
            if mapped(keys, "source_root", &source.root.to_string_lossy())? != token
                || mapped(keys, "source_inputs", source.inputs)? != token
                || keys.get("issue").is_some_and(|issues| {
                    issues
                        .iter()
                        .any(|(old, new)| old == new || !crate::ops::is_canonical_issue_id(new))
                })
            {
                return Err(invalid(format!("{token}: invalid source or issue mapping")));
            }
            let inventory = admitted(source.db, token)?;
            for (state, count) in inventory.states {
                *self.states.entry(state).or_default() += count;
            }
            let repository = if let Some(repo) = source.checkout {
                let id = mapped(keys, "repository", &source.root.to_string_lossy())?;
                if self.repositories.insert(id.into()) {
                    let mut insert = self.statement(
                        "repository",
                        &[
                            "id",
                            "primary_root",
                            "git_common_dir",
                            "git_identity",
                            "label",
                            "unavailable_since",
                        ],
                    )?;
                    insert.row(rusqlite::params![
                        id,
                        repo.primary_root,
                        repo.git_common_dir,
                        repo.git_identity,
                        None::<String>,
                        None::<String>
                    ])?;
                    self.count("repository", 1)?;
                }
                Some(id)
            } else {
                None
            };
            // Planning orders both streams by token. Consume each group once.
            let (refs, rest) =
                references.split_at(references.partition_point(|r| r.source == token));
            references = rest;
            let (deps, rest) = edges.split_at(edges.partition_point(|e| e.source == token));
            edges = rest;
            let mut input = Input {
                source,
                keys,
                repository,
                references: refs.iter().peekable(),
                edges: deps.iter(),
            };
            for &table in HISTORY {
                self.project(&mut input, table)?;
            }
            if input.references.next().is_some() || input.edges.next().is_some() {
                return Err(invalid(format!("{token}: orphaned reviewed references")));
            }
            self.ledger(source, keys)?;
            self.added = true;
        }
        if !references.is_empty() || !edges.is_empty() {
            return Err(invalid("review contains references from a missing source"));
        }
        Ok(())
    }

    fn count(&mut self, table: &str, n: i64) -> Result<()> {
        *self
            .counts
            .get_mut(table)
            .ok_or_else(|| invalid(format!("missing destination table {table}")))? += n;
        Ok(())
    }

    fn statement(&self, table: &'static str, columns: &[&str]) -> Result<Output<'a>> {
        // Names come only from the admitted schema and literal projections.
        let quoted = columns
            .iter()
            .map(|s| format!("\"{}\"", s.replace('"', "\"\"")))
            .collect::<Vec<_>>();
        let sql = if self.verify {
            let terms = quoted
                .iter()
                .map(|s| format!("{s} IS ?"))
                .collect::<Vec<_>>();
            format!("SELECT rowid FROM {table} WHERE {}", terms.join(" AND "))
        } else {
            let params = vec!["?"; columns.len()].join(",");
            format!(
                "INSERT INTO {table}({}) VALUES ({params})",
                quoted.join(",")
            )
        };
        Ok(Output {
            stmt: self.db.prepare(&sql)?,
            verify: self.verify,
            table,
            last: None,
        })
    }

    fn project(&mut self, input: &mut Input<'_>, table: &'static str) -> Result<()> {
        let source = input.source;
        let sql = match table {
            "issue" => "SELECT *,? AS repository_id FROM issue ORDER BY rowid".into(),
            "run" => "SELECT *,? AS repository_id,? AS primary_root,? AS git_common_dir,? AS git_identity,NULL AS resources_collected_at FROM run ORDER BY rowid".into(),
            "actor" => "SELECT *,json_array(kind,harness,on_behalf_of,json(meta)) AS metadata FROM actor ORDER BY rowid".into(),
            "dep" => "SELECT * FROM dep ORDER BY src,dst".into(),
            _ => format!("SELECT * FROM {table} ORDER BY rowid"),
        };
        let mut query = source.db.prepare(&sql)?;
        let mut columns = query.column_names().collect::<Vec<_>>();
        if table == "actor" {
            columns.pop();
        }
        let mut output = self.statement(table, &columns)?;
        let width = columns.len();
        let mut rows = match table {
            "issue" => query.query([input.repository])?,
            "run" => query.query(rusqlite::params![
                input.repository,
                source.checkout.map(|r| &r.primary_root),
                source.checkout.map(|r| &r.git_common_dir),
                source.checkout.map(|r| &r.git_identity),
            ])?,
            _ => query.query([])?,
        };
        let mut n = 0;
        while let Some(row) = rows.next()? {
            match table {
                "harness" if !self.harnesses.insert(row.get("name")?) => continue,
                "actor" => {
                    let id = row.get::<_, String>("id")?;
                    let meta = text(row, width)?;
                    if let Some(previous) = self.actors.get(&id) {
                        if previous != meta {
                            return Err(invalid(format!("conflicting actor metadata: {id}")));
                        }
                        continue;
                    }
                    self.actors.insert(id, meta.into());
                }
                _ => (),
            }
            let edge = if table == "dep" {
                let edge = input
                    .edges
                    .next()
                    .ok_or_else(|| invalid("missing dependency mapping"))?;
                if edge.src != text(row, 0)? || edge.dst != text(row, 1)? {
                    return Err(invalid("dependency differs from review"));
                }
                Some(edge)
            } else {
                None
            };
            for i in 0..width {
                let col = row.as_ref().column_name(i)?;
                let value = row.get_ref(i)?;
                let param = i + 1;
                if value == ValueRef::Null {
                    output
                        .stmt
                        .raw_bind_parameter(param, ToSqlOutput::Borrowed(value))?;
                } else if let Some(kind) = relation(table, col) {
                    let key = match value {
                        ValueRef::Integer(id) => mapped(input.keys, kind, &id.to_string())?,
                        _ => mapped(input.keys, kind, text(row, i)?)?,
                    };
                    if matches!(kind, "claim" | "event" | "check_run" | "wait_revision") {
                        output.stmt.raw_bind_parameter(param, number(key)?)?;
                    } else {
                        output.stmt.raw_bind_parameter(param, key)?;
                    }
                } else if let Some(edge) = edge.filter(|_| matches!(col, "src" | "dst")) {
                    let key = if col == "src" {
                        &edge.blocker
                    } else {
                        &edge.blocked
                    };
                    output.stmt.raw_bind_parameter(
                        param,
                        key.as_deref()
                            .ok_or_else(|| invalid("unresolved dependency"))?,
                    )?;
                } else if table == "event" && col == "payload" {
                    let seq = row.get::<_, i64>("seq")?.to_string();
                    if input.references.peek().is_some_and(|r| r.event == seq) {
                        let mut payload: Value = serde_json::from_str(text(row, i)?)?;
                        while let Some(r) = input.references.next_if(|r| r.event == seq) {
                            translate_field(&mut payload, r)?;
                        }
                        output.stmt.raw_bind_parameter(param, payload.to_string())?;
                    } else {
                        output
                            .stmt
                            .raw_bind_parameter(param, ToSqlOutput::Borrowed(value))?;
                    }
                } else if table == "wait_delivery" && col == "cause" {
                    // Preflight binds this projection to the exact corresponding
                    // note. The original bytes remain in its evidence payload.
                    let old = row.get::<_, i64>("event_id")?.to_string();
                    let cause: String = self.db.query_row(
                        "SELECT json_extract(payload,'$.wait_delivery.cause') FROM event WHERE seq=?1",
                        [mapped(input.keys, "event", &old)?], |r| r.get(0),
                    )?;
                    output.stmt.raw_bind_parameter(param, cause)?;
                } else {
                    output
                        .stmt
                        .raw_bind_parameter(param, ToSqlOutput::Borrowed(value))?;
                }
            }
            output.bound_row()?;
            n += 1;
        }
        self.count(table, n)
    }

    fn ledger(&mut self, source: &Source<'_>, keys: &Keys) -> Result<()> {
        self.statement("import_source", &["token", "fingerprint"])?
            .row([source.token, source.fingerprint])?;
        self.count("import_source", 1)?;
        let mut insert = self.statement(
            "import_mapping",
            &[
                "source_token",
                "entity_kind",
                "old_key",
                "destination_key",
                "original",
            ],
        )?;
        let mut count = 0;
        for (kind, entries) in keys {
            let archive = super::archive::evidence(kind);
            let evidence = match kind.as_str() {
                "event" => Some("SELECT payload FROM event WHERE seq=?1"),
                "accepted_wait" => Some("SELECT snapshot FROM accepted_wait WHERE wait_id=?1"),
                "gate_result" => Some("SELECT snapshot FROM gate_result WHERE result_id=?1"),
                _ => archive.as_deref(),
            };
            let mut lookup = evidence.map(|sql| source.db.prepare(sql)).transpose()?;
            for (old, new) in entries {
                let mut rows = lookup.as_mut().map(|stmt| stmt.query([old])).transpose()?;
                let original = if let Some(rows) = &mut rows {
                    let row = rows
                        .next()?
                        .ok_or_else(|| invalid(format!("missing original {kind} {old}")))?;
                    Some(text(row, 0)?.as_bytes())
                } else {
                    None
                };
                insert.row(rusqlite::params![source.token, kind, old, new, original])?;
                count += 1;
            }
        }
        self.count("import_mapping", count)
    }
}

struct Input<'a> {
    source: &'a Source<'a>,
    keys: &'a Keys,
    repository: Option<&'a str>,
    references: std::iter::Peekable<std::slice::Iter<'a, Reference>>,
    edges: std::slice::Iter<'a, Edge>,
}

struct Output<'a> {
    stmt: Statement<'a>,
    table: &'static str,
    verify: bool,
    last: Option<i64>,
}

impl Output<'_> {
    fn row(&mut self, params: impl rusqlite::Params) -> Result<()> {
        if self.verify {
            let id = self.stmt.query_row(params, |r| r.get(0)).optional()?;
            self.check_order(id)
        } else {
            self.stmt.execute(params)?;
            Ok(())
        }
    }

    fn bound_row(&mut self) -> Result<()> {
        if self.verify {
            let id = self
                .stmt
                .raw_query()
                .next()?
                .map(|r| r.get(0))
                .transpose()?;
            self.check_order(id)
        } else {
            self.stmt.raw_execute()?;
            Ok(())
        }
    }

    fn check_order(&mut self, id: Option<i64>) -> Result<()> {
        if id <= self.last {
            return Err(invalid(format!(
                "candidate {} differs from reviewed history or order",
                self.table
            )));
        }
        self.last = id;
        Ok(())
    }
}

fn relation<'a>(table: &'a str, col: &str) -> Option<&'a str> {
    Some(match (table, col) {
        ("epic", "name") | ("issue", "epic") => "epic",
        ("issue" | "claim" | "run" | "worker_attempt", "id") | ("event" | "check_run", "seq") => {
            table
        }
        (_, "issue_id") | ("worker_attempt", "issue") => "issue",
        (_, "run_id") => "run",
        (_, "current_claim" | "original_claim" | "claim_id" | "claim") => "claim",
        (_, "event_id") => "event",
        (_, "wait_id") => "accepted_wait",
        (_, "result_id") => "gate_result",
        (_, "attempt_id") => "gate_attempt",
        ("accepted_wait", "revision") => "wait_revision",
        ("run_inbox", "message_id") => "run_inbox",
        ("run_inbox" | "run_host", "instance_id") => "run_host",
        _ => return None,
    })
}

fn text<'a>(row: &'a Row<'_>, index: usize) -> Result<&'a str> {
    row.get_ref(index)?
        .as_str()
        .map_err(|_| invalid("expected UTF-8 text in import row"))
}

fn mapped<'a>(keys: &'a Keys, kind: &str, old: &str) -> Result<&'a str> {
    keys.get(kind)
        .and_then(|values| values.get(old))
        .map(String::as_str)
        .ok_or_else(|| invalid(format!("missing reviewed {kind} mapping for {old}")))
}

fn number(key: &str) -> Result<i64> {
    key.parse()
        .map_err(|_| invalid(format!("invalid numeric mapping {key}")))
}

fn translate_field(payload: &mut Value, r: &Reference) -> Result<()> {
    let mut field = payload;
    for part in r.field.split('/') {
        field = field
            .get_mut(part)
            .ok_or_else(|| invalid("missing reviewed event field"))?;
    }
    let new = r
        .destination_key
        .as_deref()
        .ok_or_else(|| invalid("unresolved event reference"))?;
    if field.as_str() == Some(r.old_key.as_str()) {
        *field = Value::String(new.into());
    } else if field.is_i64() && field.as_i64() == Some(number(&r.old_key)?) {
        *field = Value::from(number(new)?);
    } else {
        return Err(invalid(format!(
            "{}: event {} differs at {}",
            r.source, r.event, r.field
        )));
    }
    Ok(())
}
