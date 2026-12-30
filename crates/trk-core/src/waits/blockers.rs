//! Graph mutations and their observations commit together. A pending gate has
//! no due time; a terminal observation makes it due for normal queue admission.
//! The graph writer never requests delivery under its own actor.

use rusqlite::{OptionalExtension, params};
use serde_json::Value;

use super::{GateAttempt, GateEvidence, GateResultRecord, GatedWait};
use crate::gate::{GateObservation, GateOutcome, GateProtocol};
use crate::model::BlockerMode;
use crate::worker::Continuation;
use crate::{Ctx, Result};

impl GatedWait {
    #[must_use]
    pub fn observes_blockers(&self) -> bool {
        self.handler["kind"] == "blockers_satisfied"
    }
}

impl Ctx<'_> {
    pub(crate) fn blocker_observation(
        &self,
        id: &str,
        mode: BlockerMode,
    ) -> Result<GateObservation> {
        let (total, done, abandoned): (i64, i64, i64) = self.conn.prepare_cached(
            "SELECT count(*), count(*) FILTER (WHERE b.state='closed' AND b.close_reason='done'),
                    count(*) FILTER (WHERE b.state='closed' AND b.close_reason='abandoned')
             FROM dep d LEFT JOIN issue b ON b.id=d.src WHERE d.dst=?1",
        )?.query_row([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        let outcome = match mode {
            _ if total == 0 => GateOutcome::Satisfied,
            BlockerMode::All if done == total => GateOutcome::Satisfied,
            BlockerMode::Any if done > 0 => GateOutcome::Satisfied,
            BlockerMode::All if abandoned > 0 => GateOutcome::NeedsAttention,
            BlockerMode::Any if abandoned == total => GateOutcome::NeedsAttention,
            _ => GateOutcome::Pending,
        };
        Ok(GateObservation {
            protocol: GateProtocol::V1,
            outcome,
            summary: format!(
                "Blockers ({}): {done} of {total} done, {abandoned} abandoned.",
                mode.as_str()
            ),
            primary_link: None,
            facts: std::collections::BTreeMap::new(),
            receipt: None,
        })
    }

    /// Only closed/done and closed/abandoned differ from a viable blocker.
    pub(crate) fn refresh_dependents(&self, blocker: &str) -> Result<()> {
        let mut statement = self.conn.prepare_cached(
            "SELECT d.dst FROM dep d JOIN issue i ON i.id=d.dst WHERE d.src=?1 AND i.state='waiting'",
        )?;
        for id in statement.query_map([blocker], |row| row.get::<_, String>(0))? {
            self.refresh_blockers(&id?)?;
        }
        Ok(())
    }

    pub(crate) fn recover_blockers(&self) -> Result<()> {
        let mut statement = self
            .conn
            .prepare("SELECT id FROM issue WHERE state='waiting' AND check_interval IS NULL")?;
        for id in statement.query_map([], |row| row.get::<_, String>(0))? {
            self.refresh_blockers(&id?)?;
        }
        Ok(())
    }

    pub(crate) fn refresh_blockers(&self, id: &str) -> Result<()> {
        let wait: Option<String> = self
            .conn
            .prepare_cached(
                "SELECT w.wait_id FROM issue i JOIN accepted_wait w ON w.issue_id=i.id
             WHERE i.id=?1 AND i.state='waiting'
             AND w.revision=(SELECT max(revision) FROM accepted_wait WHERE issue_id=i.id)
             AND json_extract(w.snapshot,'$.handler.kind')='blockers_satisfied'",
            )?
            .query_row([id], |row| row.get(0))
            .optional()?;
        let Some(wait) = wait else { return Ok(()) };
        // A human/chat request supersedes the condition, even before capacity returns.
        let queued = self.resumption(id)?;
        if queued
            .as_ref()
            .is_some_and(|r| !matches!(r.request, Continuation::Gate { .. }))
        {
            return Ok(());
        }
        let observation = self.blocker_observation(id, self.issue(id)?.blocker_mode)?;
        // A graph write needs neither the accepted plan nor delivery history.
        // Only consult this issue's disposition journal when replacing evidence.
        let previous = self
            .conn
            .prepare_cached(
                "SELECT result_id, json_extract(snapshot,'$.evidence')
                 FROM gate_result WHERE wait_id=?1 ORDER BY rowid DESC LIMIT 1",
            )?
            .query_row([&wait], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .optional()?;
        if let Some((result_id, evidence)) = previous {
            let GateEvidence::Observation { observation: prior } = serde_json::from_str(&evidence)?
            else {
                // A revoked handler is a runner failure, not a graph observation.
                return Ok(());
            };
            // Do not forfeit priority or reset admission backoff when an
            // edit leaves a queued continuation's predicate unchanged.
            if prior == observation || (queued.is_some() && prior.outcome == observation.outcome) {
                return Ok(());
            }
            let disposed: bool = self
                .conn
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM event WHERE issue_id=?1 AND op='note'
                 AND seq>(SELECT revision FROM accepted_wait WHERE wait_id=?2)
                 AND json_extract(payload,'$.gate_disposition.result_id')=?3)",
                )?
                .query_row(params![id, wait, result_id], |row| row.get(0))?;
            if !disposed {
                self.record_gate_disposition(
                    id,
                    &result_id,
                    "superseded",
                    None,
                    "blockers changed",
                )?;
            }
        }
        let now = self.now.to_string();
        let pending = observation.outcome == GateOutcome::Pending;
        let record = self.insert_gate_result(
            self.wait_record(&wait)?,
            GateAttempt {
                id: &format!("attempt-{}", uuid::Uuid::new_v4()),
                started_at: &now,
                duration_ms: Some(0),
            },
            GateEvidence::Observation { observation },
            Value::Null,
        )?;
        self.conn.execute(
            "UPDATE issue SET last_check_at=?2, next_check_at=?3 WHERE id=?1",
            params![id, now, (!pending).then_some(&now)],
        )?;
        if pending {
            self.record_gate_disposition(
                id,
                &record.result_id,
                "retry",
                None,
                "awaiting blocker changes",
            )?;
        }
        Ok(())
    }

    /// Publish worker priority only after the queue has revalidated the policy.
    /// # Errors
    /// Fails if the graph, exact result or worker journal cannot be read.
    pub fn admit_blocker_result(
        &self,
        id: &str,
        result_id: &str,
    ) -> Result<Option<GateResultRecord>> {
        let Some((_, record)) = self.current_gate_result(id, result_id)? else {
            return Ok(None);
        };
        self.stage_gate_wake(&record)?;
        Ok(Some(record))
    }
}
