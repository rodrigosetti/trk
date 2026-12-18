use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;
use serde::Serialize;

use super::strings;
use crate::waits::{AcceptedWait, GateEvidence, GateResultRecord, WaitPayload};
use crate::{Result, receipt};

#[derive(Serialize)]
pub struct Inventory {
    pub counts: BTreeMap<String, i64>,
    pub states: BTreeMap<String, i64>,
    pub active_types: BTreeSet<String>,
    pub workers: Vec<String>,
    pub worktrees: Vec<String>,
    pub launcher_bindings: Vec<String>,
    pub blockers: Vec<String>,
}

impl Inventory {
    /// Check durable ownership on an admitted installation snapshot, without
    /// opening a scheduler or requiring the new schema. Unlike import, an
    /// in-place upgrade preserves enabled automation and its destinations.
    ///
    /// # Errors
    /// Fails if any activity evidence cannot be read.
    pub fn upgrade_blockers(db: &Connection) -> Result<Vec<String>> {
        let mut blockers = Vec::new();
        for &(reason, sql) in OWNERS.iter().chain(UNFINISHED) {
            if db.prepare(sql)?.exists([])? {
                blockers.push(reason.to_owned());
            }
        }
        let sessions = format!(
            "SELECT 1 FROM claim c JOIN actor a ON a.id=c.actor JOIN issue i ON i.id=c.issue_id
             WHERE {} AND a.kind='agent'",
            crate::store::SESSION_CLAIM_FILTER
        );
        if db.prepare(&sessions)?.exists([])? {
            blockers.push("agent session".into());
        }
        if db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))? == 30 {
            if db
                .prepare("SELECT 1 FROM sqlite_schema WHERE name='queue_execution' COLLATE NOCASE")?
                .exists([])?
            {
                blockers.push("unexpected queue_execution before migration".into());
            }
        } else if db.prepare("SELECT 1 FROM queue_execution")?.exists([])? {
            blockers.push("queue execution".into());
        }
        Ok(blockers)
    }

    /// Both installations must be quiescent. Report even expired ownership:
    /// examining a copy neither sweeps leases nor proves a process is gone.
    ///
    /// # Errors
    /// Reports database errors while reading inventory and checking historical evidence.
    pub fn inspect(db: &Connection) -> Result<Self> {
        let mut counts = BTreeMap::new();
        for table in strings(
            db,
            "SELECT name FROM pragma_table_list WHERE schema='main' AND type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )? {
            let sql = format!("SELECT count(*) FROM \"{}\"", table.replace('"', "\"\""));
            counts.insert(table, db.query_row(&sql, [], |r| r.get(0))?);
        }
        let states = db
            .prepare("SELECT state,count(*) FROM issue GROUP BY state")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut blockers = Vec::new();
        if counts.contains_key("queue_execution") {
            for id in strings(
                db,
                "SELECT execution_id FROM queue_execution ORDER BY generation",
            )? {
                blockers.push(format!("queue execution: {id}"));
            }
        }
        for &(reason, sql) in OWNERS
            .iter()
            .chain(ENABLED)
            .chain(UNFINISHED)
            .chain(BLOCKER_QUERIES)
        {
            for key in strings(db, sql)? {
                blockers.push(format!("{reason}: {key}"));
            }
        }
        if counts.contains_key("legacy_wait_result") {
            for key in strings(db, "SELECT id FROM issue WHERE waiting_check IS NOT NULL")? {
                blockers.push(format!("legacy executable wait: {key}"));
            }
        }
        if counts.contains_key("schema25_accepted_wait") {
            super::archive::validate(
                db,
                counts.contains_key("schema25_check_watch"),
                &mut blockers,
            )?;
        } else {
            // A condition delivery is only ever historical. After import it
            // must resolve to its own archived wait and result, not a live
            // gate or another source's similarly spelled keys.
            let sql = if counts.contains_key("import_mapping") {
                "SELECT CAST(d.event_id AS TEXT) FROM wait_delivery d
                 WHERE json_extract(d.cause,'$.kind')='condition' AND NOT EXISTS (
                   SELECT 1 FROM import_mapping e
                   JOIN import_mapping w USING(source_token)
                   JOIN import_mapping r USING(source_token)
                   WHERE e.event_seq=d.event_id
                     AND w.entity_kind='schema25_accepted_wait'
                     AND w.destination_key=json_extract(d.cause,'$.wait_id')
                     AND r.entity_kind='schema25_legacy_wait_result'
                     AND r.destination_key=json_extract(d.cause,'$.result_id')
                     AND json_extract(CAST(r.original AS TEXT),'$.wait_id')=w.old_key)"
            } else {
                "SELECT CAST(event_id AS TEXT) FROM wait_delivery WHERE json_extract(cause,'$.kind')='condition'"
            };
            for key in strings(db, sql)? {
                blockers.push(format!("unbound historical delivery: {key}"));
            }
        }
        validate_history(db, counts.contains_key("import_mapping"), &mut blockers)?;
        let mut launcher_bindings = strings(db, "SELECT 'rex:' || owner_run FROM rex_binding")?;
        if counts.contains_key("worker_rex_destination") {
            launcher_bindings.extend(strings(
                db,
                "SELECT 'worker:' || worker FROM worker_rex_destination ORDER BY worker",
            )?);
        }
        Ok(Self {
            counts,
            states,
            blockers,
            launcher_bindings,
            workers: strings(db, "SELECT name FROM worker_setting ORDER BY name")?,
            worktrees: strings(
                db,
                "SELECT worktree FROM claim WHERE worktree IS NOT NULL UNION SELECT worktree FROM run WHERE worktree IS NOT NULL",
            )?,
            active_types: strings(
                db,
                "SELECT DISTINCT type FROM issue WHERE state <> 'closed'",
            )?
            .into_iter()
            .collect(),
        })
    }
}

fn validate_history(db: &Connection, installation: bool, blockers: &mut Vec<String>) -> Result<()> {
    let mut stmt = db.prepare("SELECT id,content,tags FROM issue ORDER BY id")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if row.get::<_, Option<String>>(1)?.is_some_and(|text| {
            serde_json::from_str::<crate::content::IssueContent>(&text).is_err()
        }) || serde_json::from_str::<Vec<String>>(&row.get::<_, String>(2)?).is_err()
        {
            blockers.push(format!(
                "unknown issue content: {}",
                row.get::<_, String>(0)?
            ));
        }
    }
    // Relational identifiers change on collision, immutable evidence never
    // does. Validate against the exact old keys from the same source ledger.
    let waits = if installation {
        "SELECT coalesce(m.old_key,w.wait_id),
                CASE WHEN m.old_key IS NULL THEN w.revision ELSE CAST(v.old_key AS INTEGER) END,
                w.snapshot,
                m.old_key IS NULL OR (m.original IS CAST(w.snapshot AS BLOB)
                  AND m.source_token IS i.source_token AND v.old_key IS NOT NULL)
         FROM accepted_wait w
         LEFT JOIN import_mapping m ON m.entity_kind='accepted_wait' AND m.destination_key=w.wait_id
         LEFT JOIN import_mapping i ON i.issue_id=w.issue_id
         LEFT JOIN import_mapping v ON v.source_token=m.source_token AND v.entity_kind='wait_revision'
           AND v.old_key=CAST(json_extract(w.snapshot,'$.revision') AS TEXT)
           AND v.destination_key=CAST(w.revision AS TEXT)
         ORDER BY w.wait_id"
    } else {
        "SELECT wait_id,revision,snapshot,1 FROM accepted_wait ORDER BY wait_id"
    };
    let mut stmt = db.prepare(waits)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        let revision: Option<i64> = row.get(1)?;
        if !row.get::<_, bool>(3)?
            || !serde_json::from_str::<AcceptedWait>(&row.get::<_, String>(2)?).is_ok_and(|w| {
                w.wait_id == key
                    && Some(w.revision) == revision
                    && match w.payload {
                        WaitPayload::Manual => true,
                        WaitPayload::Gated { gate } => gate.validate().is_ok(),
                    }
            })
        {
            blockers.push(format!("unknown or inconsistent accepted wait: {key}"));
        }
    }
    let results = if installation {
        "SELECT coalesce(m.old_key,g.result_id),coalesce(a.old_key,g.wait_id),
                coalesce(t.old_key,g.attempt_id),g.snapshot,w.snapshot,
                m.source_token IS a.source_token AND m.source_token IS t.source_token
                   AND (m.old_key IS NULL OR m.original IS CAST(g.snapshot AS BLOB))
         FROM gate_result g JOIN accepted_wait w USING(wait_id)
         LEFT JOIN import_mapping m ON m.entity_kind='gate_result' AND m.destination_key=g.result_id
         LEFT JOIN import_mapping a ON a.entity_kind='accepted_wait' AND a.destination_key=g.wait_id
         LEFT JOIN import_mapping t ON t.entity_kind='gate_attempt' AND t.destination_key=g.attempt_id
         ORDER BY g.result_id"
    } else {
        "SELECT g.result_id,g.wait_id,g.attempt_id,g.snapshot,w.snapshot,1 FROM gate_result g JOIN accepted_wait w USING(wait_id) ORDER BY g.result_id"
    };
    let mut stmt = db.prepare(results)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        let wait: String = row.get(1)?;
        let attempt: String = row.get(2)?;
        let accepted: String = row.get(4)?;
        let valid = serde_json::from_str::<GateResultRecord>(&row.get::<_, String>(3)?).is_ok_and(
            |record| {
                let WaitPayload::Gated { gate } = &record.accepted.payload else {
                    return false;
                };
                record.result_id == key
                    && record.wait_id == wait
                    && record.attempt_id == attempt
                    && serde_json::from_str::<AcceptedWait>(&accepted).is_ok_and(|w| {
                        serde_json::to_value(w).ok() == serde_json::to_value(&record.accepted).ok()
                    })
                    && match record.evidence {
                        GateEvidence::RunnerError { error } => error.validate().is_ok(),
                        GateEvidence::Observation { observation } => {
                            receipt::validate(
                                &observation,
                                &record.accepted,
                                gate,
                                &attempt,
                                &record.attestations,
                            )
                            .is_ok()
                                && observation.validate(&gate.display).is_ok()
                        }
                    }
            },
        );
        if !valid || !row.get::<_, bool>(5)? {
            blockers.push(format!(
                "invalid gate evidence or completion receipt: {key}"
            ));
        }
    }
    Ok(())
}

const OWNERS: &[(&str, &str)] = &[
    (
        "live claim",
        "SELECT issue_id || ' by ' || actor FROM claim WHERE released_at IS NULL",
    ),
    (
        "live run",
        "SELECT id || ' (' || phase || ')' FROM run WHERE ended_at IS NULL",
    ),
    (
        "recoverable session",
        "SELECT run_id FROM run_session WHERE revoked=0 AND pid IS NOT NULL",
    ),
    (
        "active worker attempt",
        "SELECT id FROM worker_attempt WHERE phase <> 'ended'",
    ),
    ("queue lock", "SELECT CAST(pid AS TEXT) FROM check_lock"),
    ("GC reservation", "SELECT issue_id FROM gc_reservation"),
    (
        "queue observer",
        "SELECT CAST(pid AS TEXT) FROM check_watch",
    ),
    (
        "queue supervisor",
        "SELECT 'registered' FROM queue_supervisor WHERE supervisor IS NOT NULL",
    ),
];

const ENABLED: &[(&str, &str)] = &[
    (
        "enabled queue",
        "SELECT 'disable before cutover' FROM queue_setting WHERE enabled",
    ),
    (
        "enabled worker",
        "SELECT name FROM worker_setting WHERE enabled",
    ),
];

const UNFINISHED: &[(&str, &str)] = &[
            (
                "pending launcher binding",
                "SELECT owner_run FROM rex_binding WHERE session_id IS NULL",
            ),
            (
                "pending delivery",
                "SELECT message_id FROM run_inbox WHERE state IN ('staged','queued','acknowledged','uncertain')",
            ),
            (
                "interrupted gate attempt",
                "SELECT coalesce(json_extract(payload,'$.gate_attempt.attempt_id'),CAST(seq AS TEXT))
                 FROM event e WHERE op='note' AND json_type(payload,'$.gate_attempt') IS NOT NULL
                   AND NOT EXISTS (SELECT 1 FROM gate_result g JOIN accepted_wait w USING(wait_id)
                     WHERE g.attempt_id=json_extract(e.payload,'$.gate_attempt.attempt_id')
                       AND g.wait_id=json_extract(e.payload,'$.gate_attempt.wait_id')
                       AND w.issue_id=e.issue_id)",
            ),
            (
                "interrupted gate replacement",
                "WITH dispositions AS (
                   SELECT json_extract(payload,'$.gate_disposition.result_id') AS result_id,
                          json_extract(payload,'$.gate_disposition.disposition') AS status,
                          row_number() OVER (PARTITION BY json_extract(payload,'$.gate_disposition.result_id') ORDER BY seq DESC) AS n
                   FROM event WHERE op='note' AND json_type(payload,'$.gate_disposition')='object'
                 ) SELECT result_id FROM dispositions WHERE n=1 AND status='replacement_reserved'",
            ),
            (
                "claim/state mismatch",
                "SELECT id FROM issue i WHERE (state='claimed') <> (SELECT count(*) FROM claim WHERE issue_id=i.id AND released_at IS NULL)",
            ),
];

const BLOCKER_QUERIES: &[(&str, &str)] = &[
            (
                "run/claim authority mismatch",
                "SELECT r.id FROM run r JOIN claim c ON c.id=r.current_claim WHERE c.issue_id<>r.issue_id OR c.actor<>r.actor OR c.run_id IS NOT r.id OR c.authority_generation IS NOT r.authority_generation OR (r.phase IN ('reserved','launching','started')) <> (c.released_at IS NULL)",
            ),
            (
                "conflicting actor harness in run history",
                "SELECT r.id FROM run r JOIN actor a ON a.id=r.actor
                 WHERE r.harness IS NOT NULL AND a.harness IS NOT r.harness",
            ),
            (
                "claim/run lineage mismatch",
                "SELECT CAST(c.id AS TEXT) FROM claim c LEFT JOIN run r ON r.id=c.run_id
                 WHERE (c.run_id IS NULL) <> (c.authority_generation IS NULL)
                    OR (c.run_id IS NOT NULL AND (c.issue_id IS NOT r.issue_id OR c.actor IS NOT r.actor
                       OR c.authority_generation NOT BETWEEN 1 AND r.authority_generation
                       OR (c.authority_generation=r.authority_generation AND c.id<>r.current_claim)))",
            ),
            (
                "worker/claim lineage mismatch",
                "SELECT w.id FROM worker_attempt w JOIN claim c ON w.claim=c.id
                 WHERE w.issue<>c.issue_id OR w.actor<>c.actor OR w.run_id IS NOT c.run_id",
            ),
            (
                "wait/claim lineage mismatch",
                "SELECT w.wait_id FROM accepted_wait w JOIN claim c ON c.id=w.original_claim
                 WHERE w.issue_id<>c.issue_id",
            ),
            (
                "missing wait evidence",
                "SELECT id FROM issue WHERE state='waiting' AND NOT EXISTS (SELECT 1 FROM accepted_wait WHERE issue_id=issue.id)",
            ),
            (
                "pending executable wait",
                "SELECT i.id || ' ' || w.wait_id FROM issue i JOIN accepted_wait w ON w.issue_id=i.id WHERE i.state='waiting' AND w.revision=(SELECT max(revision) FROM accepted_wait WHERE issue_id=i.id) AND (json_extract(w.snapshot,'$.kind') IS NOT 'manual' OR i.next_check_at IS NOT NULL OR i.check_interval IS NOT NULL)",
            ),
            (
                "unknown execution metadata in wait",
                "SELECT w.wait_id FROM accepted_wait w WHERE json_type(w.snapshot,'$.legacy_record') IS NOT NULL
                 OR (json_extract(w.snapshot,'$.kind')='manual' AND EXISTS (
                   SELECT 1 FROM json_each(w.snapshot)
                   WHERE key NOT IN ('wait_id','revision','accepted_at','pending_work','repository',
                                     'original_claim','obligations','kind')))",
            ),
            (
                "event/claim lineage mismatch",
                "SELECT CAST(e.seq AS TEXT) FROM event e
                 JOIN claim c ON c.id=json_extract(e.payload,'$.claim')
                 WHERE c.issue_id IS NOT e.issue_id OR (json_extract(e.payload,'$.run_id') IS NOT NULL
                   AND json_extract(e.payload,'$.run_id') IS NOT c.run_id)",
            ),
            (
                "invalid GC session claim",
                "SELECT CAST(e.seq AS TEXT) FROM event e
                 LEFT JOIN claim c ON c.id=json_extract(e.payload,'$.gc_session.claim')
                 WHERE json_type(e.payload,'$.gc_session') IS NOT NULL AND
                   (e.op<>'note' OR json_type(e.payload,'$.gc_session.claim') IS NOT 'integer'
                    OR c.id IS NULL OR c.issue_id IS NOT e.issue_id)",
            ),
            (
                "invalid launch delivery run",
                "SELECT CAST(e.seq AS TEXT) FROM event e
                 LEFT JOIN run r ON r.id=json_extract(e.payload,'$.launch_delivery.run_id')
                 WHERE json_type(e.payload,'$.launch_delivery') IS NOT NULL AND
                   (e.op<>'set' OR json_type(e.payload,'$.launch_delivery.run_id') IS NOT 'text'
                    OR r.id IS NULL OR r.issue_id IS NOT e.issue_id)",
            ),
            (
                "event/wait lineage mismatch",
                "SELECT CAST(e.seq AS TEXT) FROM event e
                 JOIN accepted_wait w ON w.wait_id=json_extract(e.payload,'$.wait_id')
                 WHERE w.issue_id IS NOT e.issue_id",
            ),
            (
                "event/result lineage mismatch",
                "SELECT CAST(e.seq AS TEXT) FROM event e
                 JOIN gate_result g ON g.result_id=coalesce(json_extract(e.payload,'$.result_id'),
                      json_extract(e.payload,'$.gate_disposition.result_id'))
                 JOIN accepted_wait w ON w.wait_id=g.wait_id
                 WHERE w.issue_id IS NOT e.issue_id OR (json_extract(e.payload,'$.wait_id') IS NOT NULL
                   AND json_extract(e.payload,'$.wait_id') IS NOT w.wait_id)",
            ),
            (
                "invalid note amendment",
                "SELECT CAST(e.seq AS TEXT) FROM event e WHERE e.op='note' AND json_extract(e.payload,'$.amends') IS NOT NULL AND NOT EXISTS (SELECT 1 FROM event n WHERE n.seq=json_extract(e.payload,'$.amends') AND n.seq<e.seq AND n.op='note' AND n.issue_id=e.issue_id)",
            ),
            (
                "invalid delivery evidence",
                "SELECT CAST(event_id AS TEXT) FROM wait_delivery d JOIN event e ON d.event_id=e.seq
                 JOIN claim c ON c.id=d.claim_id WHERE e.issue_id IS NOT c.issue_id OR e.op<>'note'
                   OR json_extract(d.cause,'$.kind') IS NULL
                   OR json_extract(d.cause,'$.kind') NOT IN ('chat_reply','human_resume','gate_result','condition')
                   OR d.status NOT IN ('delivered','failed')
                   OR json_extract(e.payload,'$.wait_delivery.claim') IS NOT d.claim_id
                   OR json_extract(e.payload,'$.wait_delivery.status') IS NOT d.status
                   OR json_extract(e.payload,'$.wait_delivery.detail') IS NOT d.detail
                   OR json_extract(e.payload,'$.wait_delivery.cause') IS NOT json(d.cause)",
            ),
];
