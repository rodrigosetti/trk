//! Durable worker slot reservations, owned by the launched session rather than a lease.

use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::json;

use crate::error::{Code, Error, Result, bad_args, not_found};
use crate::model::{State, fmt_ts};
use crate::ops::ClaimOpts;
use crate::store::Ctx;

#[derive(Debug, Clone, Serialize)]
pub struct WorkerAttempt {
    pub id: String,
    pub worker: String,
    pub issue: String,
    pub actor: String,
    pub claim: i64,
    pub phase: String,
    pub pid: i64,
    pub host: Option<String>,
    pub created_at: String,
}

const COLS: &str = "id, worker, issue, actor, claim, phase, pid, host, created_at";

fn row_to_attempt(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkerAttempt> {
    Ok(WorkerAttempt {
        id: row.get(0)?,
        worker: row.get(1)?,
        issue: row.get(2)?,
        actor: row.get(3)?,
        claim: row.get(4)?,
        phase: row.get(5)?,
        pid: row.get(6)?,
        host: row.get(7)?,
        created_at: row.get(8)?,
    })
}

impl Ctx<'_> {
    /// Outstanding reservations and sessions, including waits and uncertain launches.
    pub fn worker_attempts(&self, name: &str) -> Result<Vec<WorkerAttempt>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLS} FROM worker_attempt WHERE worker = ?1 AND phase <> 'ended' ORDER BY claim"
        ))?;
        Ok(stmt
            .query_map([name], row_to_attempt)?
            .collect::<std::result::Result<_, _>>()?)
    }

    /// Check capacity, claim ready work and persist its identity in one write transaction.
    /// `None` means full; claim/readiness errors retain their ordinary domain errors.
    pub fn reserve_worker(
        &self,
        name: &str,
        slots: usize,
        issue: &str,
        opts: ClaimOpts,
    ) -> Result<Option<WorkerAttempt>> {
        if slots == 0 {
            return Err(bad_args("worker slots must be positive"));
        }
        if opts.force {
            return Err(bad_args("worker reservations cannot force claims"));
        }
        let occupied: i64 = self.conn.query_row(
            "SELECT count(*) FROM worker_attempt WHERE worker = ?1 AND phase <> 'ended'",
            [name],
            |row| row.get(0),
        )?;
        let occupied = usize::try_from(occupied)
            .map_err(|_| Error::new(Code::Internal, "worker occupancy is out of range"))?;
        if occupied >= slots {
            return Ok(None);
        }
        let issue = self.resolve_id(issue)?;
        if self.issue(&issue)?.state != State::Open {
            return Err(
                Error::new(Code::InvalidState, "workers may reserve only open issues")
                    .with_issue(&issue),
            );
        }
        let claim = self.claim(&issue, opts)?;
        let attempt = WorkerAttempt {
            id: claim.id.to_string(),
            worker: name.into(),
            issue,
            actor: claim.actor,
            claim: claim.id,
            phase: "reserved".into(),
            pid: i64::from(std::process::id()),
            host: crate::system::hostname().map(str::to_owned),
            // Process identity must use physical time, never a logical test clock.
            created_at: fmt_ts(jiff::Timestamp::now()),
        };
        self.conn.execute(
            "INSERT INTO worker_attempt (id, worker, issue, actor, claim, phase, pid, host, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![attempt.id, attempt.worker, attempt.issue, attempt.actor, attempt.claim,
                attempt.phase, attempt.pid, attempt.host, attempt.created_at],
        )?;
        Ok(Some(attempt))
    }

    /// Advance only the owning session's launch phase. A fast session may already have ended.
    pub fn worker_phase(&self, id: &str, phase: &str) -> Result<bool> {
        let previous = match phase {
            "launching" => "reserved",
            "started" => "launching",
            _ => return Err(bad_args("worker phase must be launching or started")),
        };
        let attempt = self.worker_attempt(id)?;
        if attempt.actor != self.actor_str() {
            return Err(Error::new(
                Code::NotClaimant,
                "only the worker session may advance its launch phase",
            )
            .with_issue(&attempt.issue));
        }
        if attempt.phase == "ended" {
            return Ok(false);
        }
        if attempt.phase != previous {
            return Err(Error::new(
                Code::InvalidState,
                format!(
                    "cannot advance worker attempt from {} to {phase}",
                    attempt.phase
                ),
            ));
        }
        Ok(self.conn.execute(
            "UPDATE worker_attempt SET phase = ?2 WHERE id = ?1 AND actor = ?3 AND phase = ?4",
            params![id, phase, self.actor_str(), previous],
        )? != 0)
    }

    /// End this actor's slots when its harness process exits, even if it left work waiting.
    pub fn worker_session_ended(&self) -> Result<()> {
        self.conn.execute(
            "UPDATE worker_attempt SET phase = 'ended' WHERE actor = ?1 AND phase <> 'ended'",
            [self.actor_str()],
        )?;
        Ok(())
    }

    /// Reap only a never-launched reservation whose exact local owner is proven gone.
    /// Uncertain (`launching`) attempts are deliberately never recovered automatically.
    pub fn worker_cancel_reserved(&self, id: &str) -> Result<bool> {
        let attempt = self.worker_attempt(id)?;
        if attempt.phase != "reserved"
            || crate::system::hostname().is_none_or(|host| attempt.host.as_deref() != Some(host))
            || crate::system::process_started_before(attempt.pid, &attempt.created_at)
        {
            return Ok(false);
        }
        // This is an internal reap, not an actor-gate override: revalidate the exact
        // reserved claim, so a later live or foreign claim can never be released.
        let released = self.conn.execute(
            "UPDATE claim SET released_at = ?2, release_reason = 'unclaimed'
             WHERE id = ?1 AND issue_id = ?3 AND actor = ?4 AND released_at IS NULL
               AND EXISTS (SELECT 1 FROM worker_attempt
                   WHERE id = ?5 AND claim = ?1 AND actor = ?4 AND phase = 'reserved')",
            params![attempt.claim, self.ts(), attempt.issue, attempt.actor, id],
        )?;
        if released == 0 {
            return Ok(false);
        }
        self.conn.execute(
            "UPDATE issue SET state = 'open', updated_at = ?2
             WHERE id = ?1 AND state = 'claimed'
               AND NOT EXISTS (SELECT 1 FROM claim WHERE issue_id = ?1 AND released_at IS NULL)",
            params![attempt.issue, self.ts()],
        )?;
        self.event(Some(&attempt.issue), "note", json!({"body": format!(
            "Worker {} reservation {} was cancelled before launch: local owner process {} no longer exists or its PID was reused.",
            attempt.worker, attempt.id, attempt.pid
        )}))?;
        self.event(
            Some(&attempt.issue),
            "release",
            json!({
                "claim": attempt.claim, "claimant": attempt.actor, "reason": "unclaimed",
                "from": "claimed", "to": "open", "reaped": true, "worker_attempt": attempt.id,
            }),
        )?;
        Ok(true)
    }

    fn worker_attempt(&self, id: &str) -> Result<WorkerAttempt> {
        self.conn
            .query_row(
                &format!("SELECT {COLS} FROM worker_attempt WHERE id = ?1"),
                [id],
                row_to_attempt,
            )
            .optional()?
            .ok_or_else(|| not_found("worker attempt", id))
    }
}
