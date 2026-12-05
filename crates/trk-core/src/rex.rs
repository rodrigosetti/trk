//! Pinned local Rex identities and single-use admission for a durable run.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{Code, Error, Result, bad_args, not_found};
use crate::model::Claim;
use crate::run::RunRecord;
use crate::store::Ctx;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RexBinding {
    pub endpoint: String,
    pub host_id: String,
    pub instance_id: String,
    pub owner_run: String,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RexRun {
    pub run_id: String,
    pub endpoint: String,
    pub host_id: String,
    pub instance_id: String,
    pub session_id: String,
    pub cwd: String,
    pub window_id: Option<String>,
    pub block_id: Option<String>,
    pub registered: bool,
}

fn full_id(value: &str, kind: &str) -> Result<()> {
    let valid = value
        .strip_prefix(kind)
        .and_then(|suffix| suffix.strip_prefix(':'))
        .is_some_and(|raw| {
            let mut buffer = [0; 36];
            uuid::Uuid::try_parse(raw)
                .is_ok_and(|id| id.hyphenated().encode_lower(&mut buffer) == raw)
        });
    if !valid {
        return Err(bad_args(format!(
            "Rex {kind} ID must be {kind}: followed by a full canonical UUID"
        )));
    }
    Ok(())
}

impl Ctx<'_> {
    pub fn rex_binding(&self) -> Result<Option<RexBinding>> {
        Ok(self
            .conn
            .query_row(
                "SELECT endpoint, host_id, instance_id, owner_run, session_id FROM rex_binding WHERE id = 1",
                [],
                |row| {
                    Ok(RexBinding {
                        endpoint: row.get(0)?,
                        host_id: row.get(1)?,
                        instance_id: row.get(2)?,
                        owner_run: row.get(3)?,
                        session_id: row.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    /// Only the inserting caller may create the external project session. An
    /// existing pending binding must be waited on, never adopted or replaced.
    pub fn rex_reserve_binding(
        &self,
        endpoint: &str,
        host_id: &str,
        instance_id: &str,
        run_id: &str,
    ) -> Result<bool> {
        self.rex_owned_run(run_id)?;
        if [endpoint, host_id, instance_id]
            .iter()
            .any(|value| value.trim().is_empty())
        {
            return Err(bad_args("Rex endpoint, host and instance must be nonempty"));
        }
        if let Some(binding) = self.rex_binding()? {
            if binding.endpoint != endpoint
                || binding.host_id != host_id
                || binding.instance_id != instance_id
            {
                return Err(Error::new(
                    Code::InvalidState,
                    "Rex endpoint, host or instance differs from the pinned project binding",
                ));
            }
            return Ok(false);
        }
        Ok(self.conn.execute(
            "INSERT INTO rex_binding (id, endpoint, host_id, instance_id, owner_run)
             VALUES (1, ?1, ?2, ?3, ?4) ON CONFLICT(id) DO NOTHING",
            params![endpoint, host_id, instance_id, run_id],
        )? != 0)
    }

    pub fn rex_bind_session(&self, run_id: &str, session_id: &str) -> Result<()> {
        full_id(session_id, "session")?;
        self.rex_owned_run(run_id)?;
        let binding = self
            .rex_binding()?
            .ok_or_else(|| not_found("Rex project binding", run_id))?;
        if binding.owner_run != run_id {
            return Err(Error::new(
                Code::NotPermitted,
                "only the reserving run may bind the Rex project session",
            ));
        }
        if binding
            .session_id
            .as_deref()
            .is_some_and(|previous| previous != session_id)
        {
            return Err(Error::new(
                Code::InvalidState,
                "the Rex project session binding is immutable",
            ));
        }
        self.conn.execute(
            "UPDATE rex_binding SET session_id = ?2 WHERE owner_run = ?1 AND session_id IS NULL",
            params![run_id, session_id],
        )?;
        Ok(())
    }

    /// Persist before any window RPC. Only true authorizes that external call;
    /// a repeated attempt cannot launch again, even with identical parameters.
    pub fn rex_prepare(&self, run_id: &str, binding: &RexBinding, cwd: &str) -> Result<bool> {
        let (run, claim) = self.rex_owned_run(run_id)?;
        if run.phase != "launching" {
            return Err(Error::new(Code::InvalidState, "Rex run is not launching"));
        }
        if cwd.trim().is_empty() {
            return Err(bad_args("Rex launch cwd must be nonempty"));
        }
        if self.rex_binding()?.as_ref() != Some(binding) {
            return Err(Error::new(
                Code::InvalidState,
                "Rex launch does not match the pinned project binding",
            ));
        }
        let session_id = binding.session_id.as_deref().ok_or_else(|| {
            Error::new(Code::InvalidState, "Rex project session binding is pending")
        })?;
        if let Some(previous) = &run.rex {
            if previous.endpoint != binding.endpoint
                || previous.host_id != binding.host_id
                || previous.instance_id != binding.instance_id
                || previous.session_id != session_id
                || previous.cwd != cwd
            {
                return Err(Error::new(
                    Code::InvalidState,
                    "the Rex run launch binding is immutable",
                ));
            }
            return Ok(false);
        }
        if claim.terminal.is_some() || run.terminal.is_some() {
            return Err(Error::new(
                Code::InvalidState,
                "a Rex run must be prepared without a terminal binding",
            ));
        }
        Ok(self.conn.execute(
            "INSERT INTO rex_run (run_id, endpoint, host_id, instance_id, session_id, cwd)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(run_id) DO NOTHING",
            params![
                run_id,
                binding.endpoint,
                binding.host_id,
                binding.instance_id,
                session_id,
                cwd
            ],
        )? != 0)
    }

    pub fn rex_run(&self, run_id: &str) -> Result<Option<RexRun>> {
        Ok(self
            .conn
            .query_row(
                "SELECT run_id, endpoint, host_id, instance_id, session_id, cwd,
                        window_id, block_id, registered FROM rex_run WHERE run_id = ?1",
                [run_id],
                |row| {
                    Ok(RexRun {
                        run_id: row.get(0)?,
                        endpoint: row.get(1)?,
                        host_id: row.get(2)?,
                        instance_id: row.get(3)?,
                        session_id: row.get(4)?,
                        cwd: row.get(5)?,
                        window_id: row.get(6)?,
                        block_id: row.get(7)?,
                        registered: row.get(8)?,
                    })
                },
            )
            .optional()?)
    }

    /// A late RPC reply is diagnostic evidence, not admission authority. Keep
    /// the first block, especially a winner registered before the reply arrived.
    pub fn rex_record_reply(&self, run_id: &str, window_id: &str, block_id: &str) -> Result<()> {
        full_id(window_id, "window")?;
        full_id(block_id, "block")?;
        let run = self.run_record(run_id)?;
        if run.actor != self.actor_str() {
            return Err(Error::new(
                Code::NotClaimant,
                "only the run session may record its Rex launch reply",
            ));
        }
        if self.opts.run_authority.as_ref().is_some_and(|authority| {
            authority.run_id != run_id
                || authority
                    .generation
                    .is_some_and(|generation| generation != run.authority_generation)
        }) {
            return Err(Error::new(Code::NotPermitted, "stale run authority"));
        }
        if run.rex.is_none() {
            return Err(not_found("Rex run", run_id));
        }
        self.conn.execute(
            "UPDATE rex_run SET window_id = coalesce(window_id, ?2), block_id = ?3
             WHERE run_id = ?1 AND (block_id IS NULL OR block_id = ?3)
               AND (window_id IS NULL OR window_id = ?2)",
            params![run_id, window_id, block_id],
        )?;
        Ok(())
    }

    /// A successful registration is consumed once, including for the same
    /// block. It binds routing but does not confirm that the harness spawned.
    pub fn rex_register(&self, run_id: &str, block_id: &str) -> Result<()> {
        full_id(block_id, "block")?;
        let (run, claim) = self.rex_owned_run(run_id)?;
        if run.phase != "launching" {
            return Err(Error::new(Code::InvalidState, "Rex run is not launching"));
        }
        if claim.terminal.is_some() || run.terminal.is_some() {
            return Err(Error::new(
                Code::InvalidState,
                "Rex run already has a terminal binding",
            ));
        }
        if self.conn.execute(
            "UPDATE rex_run SET registered = 1, block_id = ?2
             WHERE run_id = ?1 AND registered = 0 AND (block_id IS NULL OR block_id = ?2)",
            params![run_id, block_id],
        )? == 0
        {
            return Err(Error::new(
                Code::InvalidState,
                "Rex admission is absent, already consumed, or belongs to another block",
            ));
        }
        self.bind_terminal(&run.issue_id, block_id)
    }

    /// Called only after the supervising process has successfully spawned its
    /// harness child. Fast completion or waiting must not resurrect ownership.
    pub fn rex_started(&self, run_id: &str) -> Result<()> {
        if !self.rex_run(run_id)?.is_some_and(|run| run.registered) {
            return Err(Error::new(
                Code::InvalidState,
                "Rex run has not consumed its admission",
            ));
        }
        self.run_phase(run_id, "started")?;
        self.conn.execute(
            "UPDATE worker_attempt SET phase = 'started'
             WHERE run_id = ?1 AND phase = 'launching'
               AND EXISTS (SELECT 1 FROM run r WHERE r.id = ?1
                   AND r.current_claim = worker_attempt.claim
                   AND r.phase IN ('started', 'waiting') AND r.ended_at IS NULL)",
            [run_id],
        )?;
        Ok(())
    }

    fn rex_owned_run(&self, run_id: &str) -> Result<(RunRecord, Claim)> {
        let run = self.run_record(run_id)?;
        if run.actor != self.actor_str() {
            return Err(Error::new(
                Code::NotClaimant,
                "only the run session may manage its Rex admission",
            ));
        }
        if run.ended_at.is_some() {
            return Err(Error::new(Code::InvalidState, "Rex run has ended"));
        }
        let claim = self
            .active_claim(&run.issue_id)?
            .ok_or_else(|| Error::new(Code::NotPermitted, "Rex run has no active claim"))?;
        self.guard_run_claim(&claim)?;
        if claim.actor != run.actor || claim.run_id.as_deref() != Some(run_id) {
            return Err(Error::new(
                Code::NotPermitted,
                "Rex run no longer owns the active claim",
            ));
        }
        Ok((run, claim))
    }
}
