//! Sealed schema-25 history is ledger evidence, never a runtime projection.
//! Preserve snapshot text verbatim. For tables without snapshots encode the
//! typed columns in declaration order; the sealed database is also backed up.
use super::{Allocator, Keys, Source, reserve, strings};
use crate::{Code, Error, Result};
use rusqlite::Connection;

// Table, source key, evidence. Watcher rows predate the probe table and have
// no declared key; the migration paired them by the original (pid, host).
const TABLES: &[(&str, &str, &str)] = &[
    ("schema25_accepted_wait", "wait_id", "snapshot"),
    ("schema25_gate_result", "result_id", "snapshot"),
    ("schema25_legacy_wait_result", "result_id", "snapshot"),
    (
        "schema25_issue_wait",
        "id",
        "json_array(id,waiting_check,last_check_exit)",
    ),
    (
        "schema25_object",
        "name",
        "json_array(type,name,tbl_name,sql)",
    ),
    (
        "schema25_check_watch",
        "json_array(pid,host)",
        "json_array(pid,host,started_at,heartbeat_at,pause_seconds,last_pass_started_at,
                    last_pass_finished_at,next_pass_at,current_issue_id,current_started_at)",
    ),
    (
        "schema25_watcher_probe",
        "json_array(pid,host)",
        "json_array(pid,host,local_host,checked_at,probe)",
    ),
];

pub(super) fn evidence(kind: &str) -> Option<String> {
    let &(table, key, value) = TABLES.iter().find(|t| t.0 == kind)?;
    Some(format!("SELECT {value} FROM {table} WHERE {key}=?1"))
}

impl Allocator {
    pub(super) fn archive(&mut self, source: &Source<'_>, keys: &mut Keys) -> Result<()> {
        let mut present = source
            .db
            .prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1")?;
        for &(table, key, _) in TABLES {
            if !present.exists([table])? {
                continue;
            }
            let mut map = std::collections::BTreeMap::new();
            for old in strings(source.db, &format!("SELECT {key} FROM {table} ORDER BY 1"))? {
                // Shared evidence names the same mapped row. Retired IDs have
                // no accepted_wait/gate_result row, even on a later import.
                let new = match table {
                    "schema25_accepted_wait" | "schema25_gate_result" => {
                        let kind = if table == "schema25_accepted_wait" {
                            "accepted_wait"
                        } else {
                            "gate_result"
                        };
                        match keys.get(kind).and_then(|map| map.get(&old)) {
                            Some(existing) => existing.clone(),
                            None => reserve(self.used_keys(kind)?, source.token, table, &old)?,
                        }
                    }
                    "schema25_legacy_wait_result" => {
                        reserve(self.used_keys("gate_result")?, source.token, table, &old)?
                    }
                    "schema25_issue_wait" => keys["issue"].get(&old).cloned().ok_or_else(|| {
                        Error::new(Code::InvalidState, "archived wait references missing issue")
                    })?,
                    _ => format!("{}:{old}", source.token),
                };
                if old.is_empty() || map.insert(old, new).is_some() {
                    return Err(Error::new(
                        Code::InvalidState,
                        format!("invalid {table} identity"),
                    ));
                }
            }
            keys.insert(table.into(), map);
        }
        Ok(())
    }
}

pub(super) fn validate(db: &Connection, watchers: bool, blockers: &mut Vec<String>) -> Result<()> {
    // The original migration removed legacy waits, not ordinary waits or
    // receipts. Matching IDs alone must not hide altered evidence or lineage.
    for (reason, sql) in [
        (
            "inconsistent archived wait",
            "SELECT a.wait_id FROM schema25_accepted_wait a
           LEFT JOIN accepted_wait w USING(wait_id)
           LEFT JOIN claim c ON c.id=a.original_claim
           WHERE a.wait_id IS NOT json_extract(a.snapshot,'$.wait_id')
              OR a.revision IS NOT json_extract(a.snapshot,'$.revision')
              OR (a.original_claim IS NOT NULL AND c.issue_id IS NOT a.issue_id)
              OR NOT EXISTS (SELECT 1 FROM schema25_issue_wait WHERE id=a.issue_id)
              OR CASE WHEN json_extract(a.snapshot,'$.kind')='legacy_shell'
                        OR json_type(a.snapshot,'$.legacy_record') IS NOT NULL
                 THEN w.wait_id IS NOT NULL
                 ELSE (a.issue_id,a.revision,a.original_claim,a.snapshot)
                   IS NOT (w.issue_id,w.revision,w.original_claim,w.snapshot) END",
        ),
        (
            "inconsistent archived gate result",
            "SELECT a.result_id FROM schema25_gate_result a
           JOIN accepted_wait w ON w.wait_id=a.wait_id LEFT JOIN gate_result g USING(result_id)
           WHERE (a.wait_id,a.attempt_id,a.finished_at,a.snapshot)
              IS NOT (g.wait_id,g.attempt_id,g.finished_at,g.snapshot)",
        ),
        (
            "archived event/wait lineage mismatch",
            "SELECT CAST(e.seq AS TEXT) FROM event e
           JOIN schema25_accepted_wait a ON a.wait_id=json_extract(e.payload,'$.wait_id')
           WHERE a.issue_id IS NOT e.issue_id",
        ),
        (
            "invalid historical restoration",
            "WITH causes AS (
               SELECT seq,issue_id,json_extract(payload,'$.restoration_cause') AS cause
               FROM event WHERE op='claim'
                 AND json_extract(payload,'$.restoration_cause.kind') IN ('condition','chat_resume')
             )
             SELECT CAST(c.seq AS TEXT) FROM causes c
             LEFT JOIN event v ON v.seq=json_extract(c.cause,'$.wait_revision')
             LEFT JOIN event e ON e.seq=json_extract(c.cause,'$.event')
             LEFT JOIN schema25_accepted_wait w ON w.wait_id=json_extract(c.cause,'$.wait_id')
             LEFT JOIN schema25_legacy_wait_result r ON r.result_id=json_extract(c.cause,'$.result_id')
             WHERE v.op IS NOT 'release' OR v.issue_id IS NOT c.issue_id
                OR e.issue_id IS NOT c.issue_id OR e.seq<=v.seq OR e.seq>=c.seq
                OR e.op IS NOT CASE json_extract(c.cause,'$.kind') WHEN 'condition' THEN 'check' ELSE 'note' END
                OR ((json_type(c.cause,'$.wait_id') IS NOT NULL OR json_type(c.cause,'$.result_id') IS NOT NULL)
                  AND (e.op<>'check' OR w.issue_id IS NOT c.issue_id OR w.revision IS NOT v.seq
                    OR json_extract(w.snapshot,'$.kind') IS NOT 'legacy_shell'
                    OR r.wait_id IS NOT w.wait_id OR json_extract(r.snapshot,'$.wait_id') IS NOT w.wait_id
                    OR json_extract(r.snapshot,'$.result_id') IS NOT r.result_id))",
        ),
        (
            "unbound historical delivery",
            "SELECT CAST(e.seq AS TEXT) FROM event e
             LEFT JOIN wait_delivery d ON d.event_id=e.seq
             WHERE json_extract(e.payload,'$.wait_delivery.cause.kind')='condition' AND
               (json_type(d.cause,'$.result_id') IS NOT 'text' OR NOT EXISTS (
                 SELECT 1 FROM event e WHERE e.op='claim' AND e.seq<d.event_id
                  AND json_extract(e.payload,'$.claim')=d.claim_id
                  AND json_extract(e.payload,'$.restoration_cause')=json(d.cause)))",
        ),
    ] {
        for key in strings(db, sql)? {
            blockers.push(format!("{reason}: {key}"));
        }
    }
    if watchers && db.prepare(
        "SELECT 1 FROM schema25_check_watch w FULL JOIN schema25_watcher_probe p USING(pid,host)
         WHERE w.pid IS NULL OR p.pid IS NULL",
    )?.exists([])? {
        blockers.push("unpaired archived watcher evidence".into());
    }
    Ok(())
}
