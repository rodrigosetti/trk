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
    /// Both installations must be quiescent. Report even expired ownership:
    /// examining a copy neither sweeps leases nor proves a process is gone.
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
        for (reason, sql) in [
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
            (
                "queue observer",
                "SELECT CAST(pid AS TEXT) FROM check_watch",
            ),
            (
                "queue supervisor",
                "SELECT 'registered' FROM queue_supervisor WHERE supervisor IS NOT NULL",
            ),
            (
                "enabled queue",
                "SELECT 'disable before cutover' FROM queue_setting WHERE enabled",
            ),
            (
                "enabled worker",
                "SELECT name FROM worker_setting WHERE enabled",
            ),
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
                "SELECT json_extract(payload,'$.gate_attempt.attempt_id') FROM event WHERE op='note' AND json_type(payload,'$.gate_attempt') IS NOT NULL AND NOT EXISTS (SELECT 1 FROM gate_result WHERE attempt_id=json_extract(payload,'$.gate_attempt.attempt_id'))",
            ),
            (
                "claim/state mismatch",
                "SELECT id FROM issue i WHERE (state='claimed') <> (SELECT count(*) FROM claim WHERE issue_id=i.id AND released_at IS NULL)",
            ),
            (
                "run/claim authority mismatch",
                "SELECT r.id FROM run r JOIN claim c ON c.id=r.current_claim WHERE c.issue_id<>r.issue_id OR c.actor<>r.actor OR c.run_id IS NOT r.id OR c.authority_generation IS NOT r.authority_generation OR (r.phase IN ('reserved','launching','started')) <> (c.released_at IS NULL)",
            ),
            (
                "missing wait evidence",
                "SELECT id FROM issue WHERE state='waiting' AND NOT EXISTS (SELECT 1 FROM accepted_wait WHERE issue_id=issue.id)",
            ),
            (
                "pending executable wait",
                "SELECT i.id || ' ' || w.wait_id FROM issue i JOIN accepted_wait w ON w.issue_id=i.id WHERE i.state='waiting' AND w.revision=(SELECT max(revision) FROM accepted_wait WHERE issue_id=i.id) AND (json_extract(w.snapshot,'$.kind') IS NOT 'manual' OR i.next_check_at IS NOT NULL)",
            ),
            (
                "invalid note amendment",
                "SELECT CAST(e.seq AS TEXT) FROM event e WHERE e.op='note' AND json_extract(e.payload,'$.amends') IS NOT NULL AND NOT EXISTS (SELECT 1 FROM event n WHERE n.seq=json_extract(e.payload,'$.amends') AND n.seq<e.seq AND n.op='note' AND n.issue_id=e.issue_id)",
            ),
            (
                "invalid delivery evidence",
                "SELECT CAST(event_id AS TEXT) FROM wait_delivery d JOIN event e ON d.event_id=e.seq JOIN claim c ON c.id=d.claim_id WHERE e.issue_id IS NOT c.issue_id OR json_extract(d.cause,'$.kind') IS NULL OR json_extract(d.cause,'$.kind') NOT IN ('chat_reply','human_resume','gate_result') OR d.status NOT IN ('delivered','failed')",
            ),
        ] {
            for key in strings(db, sql)? {
                blockers.push(format!("{reason}: {key}"));
            }
        }
        if counts.contains_key("legacy_wait_result") {
            for key in strings(db, "SELECT id FROM issue WHERE waiting_check IS NOT NULL")? {
                blockers.push(format!("legacy executable wait: {key}"));
            }
        }
        validate_history(db, &mut blockers)?;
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

fn validate_history(db: &Connection, blockers: &mut Vec<String>) -> Result<()> {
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
    let mut stmt =
        db.prepare("SELECT wait_id,revision,snapshot FROM accepted_wait ORDER BY wait_id")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        let revision: i64 = row.get(1)?;
        if !serde_json::from_str::<AcceptedWait>(&row.get::<_, String>(2)?).is_ok_and(|w| {
            w.wait_id == key
                && w.revision == revision
                && match w.payload {
                    WaitPayload::Manual => true,
                    WaitPayload::Gated { gate } => gate.validate().is_ok(),
                }
        }) {
            blockers.push(format!("unknown or inconsistent accepted wait: {key}"));
        }
    }
    let mut stmt = db.prepare("SELECT g.result_id,g.wait_id,g.attempt_id,g.snapshot,w.snapshot FROM gate_result g JOIN accepted_wait w USING(wait_id) ORDER BY g.result_id")?;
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
        if !valid {
            blockers.push(format!(
                "invalid gate evidence or completion receipt: {key}"
            ));
        }
    }
    Ok(())
}
