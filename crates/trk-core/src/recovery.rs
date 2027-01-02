//! Automatic recovery of an expired claim by its original live supervisor.

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, params};
use serde_json::json;

use crate::error::{Code, Error, Result};
use crate::model::{Claim, State};
use crate::store::Ctx;

impl Ctx<'_> {
    /// Bind the original supervisor's kernel identity once. Legacy runs and
    /// unsupported process probes remain usable, but cannot recover expired claims.
    ///
    /// # Errors
    /// Rejects mismatched initial session authority and propagates storage errors.
    pub fn bind_run_session(&self, run_id: &str) -> Result<bool> {
        if !self.actor()?.is_agent()
            || self.opts.run_authority.as_ref().is_some_and(|authority| {
                authority.run_id.as_str() != run_id
                    || authority.generation.is_some_and(|generation| {
                        generation != crate::identity::AuthorityGeneration::INITIAL
                    })
            })
        {
            return Err(Error::new(
                Code::NotPermitted,
                "invalid original session authority",
            ));
        }
        let eligible: Option<bool> = self
            .conn
            .query_row(
                "SELECT s.pid IS NULL AND s.revoked = 0
                AND r.actor = ?2 AND r.authority_generation = 1 AND r.ended_at IS NULL
                AND c.run_id = r.id AND c.authority_generation = 1
                AND c.actor = r.actor AND c.issue_id = r.issue_id AND c.released_at IS NULL
                AND i.state = 'claimed'
             FROM run_session s JOIN run r ON r.id = s.run_id
             JOIN claim c ON c.id = r.current_claim JOIN issue i ON i.id = r.issue_id
             WHERE s.run_id = ?1",
                params![run_id, self.actor_str()?],
                |row| row.get(0),
            )
            .optional()?;
        let Some(eligible) = eligible else {
            return Ok(false);
        };
        if !eligible {
            return Err(Error::new(
                Code::NotPermitted,
                "only the original session may bind its process identity, once",
            ));
        }
        let Some(host) = crate::system::hostname() else {
            return Ok(false);
        };
        let Some(process) = crate::system::process_identity(i64::from(std::process::id())) else {
            return Ok(false);
        };
        self.conn.execute(
            "UPDATE run_session SET pid = ?2, birth = ?3, host = ?4 WHERE run_id = ?1",
            params![run_id, process.pid, process.birth, host],
        )?;
        Ok(true)
    }

    fn check_recovery_capacity(&self, id: &str, worker: &str, slots: Option<usize>) -> Result<()> {
        let worker_limit = slots.ok_or_else(|| {
            Error::new(
                Code::InvalidState,
                "the original worker is no longer configured",
            )
            .with_issue(id)
        })?;
        let limits = crate::worker::OriginalSlots {
            worker: worker_limit,
            installation: self.opts.worker_capacity,
        };
        if let Some(reason) = self.worker_slot_blocker(worker, limits)? {
            return Err(Error::new(Code::InvalidState, reason).with_issue(id));
        }
        Ok(())
    }

    /// Recover only the latest expired claim of the caller's original live run.
    /// `Store::write` serializes process evidence, admission, capacity and restoration.
    ///
    /// # Errors
    /// Requires the original live supervisor, an expired claim and available capacity.
    pub fn recover_claim(&self, id: &str, worker_slots: &BTreeMap<String, usize>) -> Result<Claim> {
        let authority = self.opts.run_authority.as_ref().ok_or_else(|| {
            Error::new(
                Code::NotPermitted,
                "recovery requires the original run authority",
            )
        })?;
        if !self.actor()?.is_agent() {
            return Err(Error::new(
                Code::NotPermitted,
                "only the original agent may recover its claim",
            ));
        }
        let id = self.resolve_id(id)?;
        let issue = self.issue(&id)?;
        if issue.state != State::Open || self.active_claim(&id)?.is_some() {
            return Err(Error::new(
                Code::InvalidState,
                "recovery requires an open, unclaimed issue",
            )
            .with_issue(&id));
        }
        if self.executions()?.iter().any(|e| e.issue_id == id) {
            return Err(
                Error::new(Code::Busy, "queue execution still owns this session").with_issue(&id),
            );
        }
        let previous = self.latest_claim(&id)?.ok_or_else(|| {
            Error::new(
                Code::NotPermitted,
                "no expired session is eligible for recovery",
            )
            .with_issue(&id)
        })?;
        if previous.actor != self.actor_str()?
            || previous.released_at.is_none()
            || previous.release_reason.as_deref() != Some("expired")
            || previous.run_id.as_ref() != Some(&authority.run_id)
            || authority
                .generation
                .is_some_and(|generation| previous.authority_generation != Some(generation))
        {
            return Err(
                Error::new(Code::NotPermitted, "stale or mismatched recovery authority")
                    .with_issue(&id),
            );
        }
        let session: Option<(Option<String>, i64, String, String)> = self
            .conn
            .query_row(
                "SELECT r.worker, s.pid, s.birth, s.host FROM run r
             JOIN run_session s ON s.run_id = r.id
             WHERE r.id = ?1 AND r.issue_id = ?2 AND r.actor = ?3 AND r.current_claim = ?4
               AND r.authority_generation = ?5 AND r.phase = 'ended'
               AND r.ended_at IS NOT NULL AND r.outcome = 'expired'
               AND s.revoked = 0 AND s.pid IS NOT NULL",
                params![
                    authority.run_id,
                    id,
                    previous.actor,
                    previous.id,
                    previous.authority_generation
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let (worker, pid, birth, host) = session.ok_or_else(|| {
            Error::new(
                Code::NotPermitted,
                "original session evidence is unavailable or revoked",
            )
            .with_issue(&id)
        })?;
        if pid != i64::from(std::process::id())
            || crate::system::hostname() != Some(host.as_str())
            || crate::system::process_identity(pid).is_none_or(|process| process.birth != birth)
        {
            return Err(Error::new(
                Code::NotPermitted,
                "only the original live supervisor may recover its claim",
            )
            .with_issue(&id));
        }
        let blockers = self.blocked_by(&id)?;
        if !blockers.is_empty() {
            return Err(Error::new(
                Code::Blocked,
                format!("{id} is blocked by {}", blockers.join(", ")),
            )
            .with_issue(&id)
            .with_detail("blocked_by", json!(blockers)));
        }
        let attempt: Option<String> = if let Some(worker) = &worker {
            crate::worker::check_worker_scope(worker, &issue)?;
            self.check_recovery_capacity(&id, worker, worker_slots.get(worker).copied())?;
            Some(
                self.conn
                    .query_row(
                        "SELECT id FROM worker_attempt WHERE run_id = ?1 AND claim = ?2
                 AND worker = ?3 AND actor = ?4 AND issue = ?5 AND phase = 'ended'",
                        params![authority.run_id, previous.id, worker, previous.actor, id],
                        |row| row.get(0),
                    )
                    .optional()?
                    .ok_or_else(|| {
                        Error::new(
                            Code::NotPermitted,
                            "the original worker attempt is no longer recoverable",
                        )
                        .with_issue(&id)
                    })?,
            )
        } else {
            None
        };
        // The matching run row above proves this generation exists. Keep the
        // previous claim immutable, including its expiry and routing evidence.
        let generation = previous
            .authority_generation
            .ok_or_else(|| Error::new(Code::InvalidState, "missing run authority generation"))?
            .successor()?;
        let lease_until = self.lease_deadline(self.opts.agent_lease)?;
        let cause = self.restoration_cause(&id, previous.id)?;
        self.check_claim_resources(
            &id,
            previous.worktree.as_deref(),
            previous.terminal.as_deref(),
        )?;
        self.conn.execute(
            "INSERT INTO claim (issue_id, actor, claimed_at, lease_until, worktree, host,
                agent, terminal, launcher, run_id, authority_generation)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                id,
                previous.actor,
                self.ts(),
                lease_until,
                previous.worktree,
                previous.host,
                previous.agent,
                previous.terminal,
                previous.launcher,
                authority.run_id,
                generation
            ],
        )?;
        let claim = self.conn.last_insert_rowid();
        self.conn.execute(
            "UPDATE run SET current_claim = ?2, authority_generation = ?3,
                phase = 'started', ended_at = NULL, outcome = NULL WHERE id = ?1",
            params![authority.run_id, claim, generation],
        )?;
        self.conn.execute(
            "UPDATE issue SET state = 'claimed', updated_at = ?2 WHERE id = ?1",
            params![id, self.ts()],
        )?;
        if let Some(attempt) = &attempt {
            self.conn.execute(
                "UPDATE worker_attempt SET claim = ?2, phase = 'started' WHERE id = ?1",
                params![attempt, claim],
            )?;
        }
        self.event(
            Some(&id),
            "claim",
            json!({
                "claim": claim, "claimant": previous.actor, "lease_until": lease_until,
                "worktree": previous.worktree, "host": previous.host, "agent": previous.agent,
                "terminal": previous.terminal, "launcher": previous.launcher,
                "from": "open", "resumed_from": previous.id, "recovery": true,
                "run_id": authority.run_id, "authority_generation": generation,
                "worker_attempt": attempt, "restoration_cause": cause,
            }),
        )?;
        self.active_claim(&id)?
            .ok_or_else(|| Error::new(Code::Internal, "recovered claim vanished"))
    }
}
