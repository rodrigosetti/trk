//! Pinned local Rex identities and single-use admission for a durable run.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{Code, Error, Result, bad_args, not_found};
use crate::model::Claim;
use crate::run::RunRecord;
use crate::store::Ctx;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RexTarget {
    pub endpoint: String,
    pub host_id: String,
    pub instance_id: String,
    pub session_id: String,
}

/// Stored separately from immutable run routing. Pre-scope rows are readable
/// for inspection, but lack the profile evidence needed for dispatch.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkerDestination {
    pub launcher: Option<String>,
    #[serde(flatten)]
    pub target: RexTarget,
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
    /// Worker placement survives supervisor replacement independently of run routing.
    ///
    /// # Errors
    /// Fails if the persisted placement cannot be read or decoded.
    pub fn worker_rex_destination(&self, worker: &str) -> Result<Option<WorkerDestination>> {
        let target: Option<String> = self
            .conn
            .query_row(
                "SELECT target FROM worker_rex_destination WHERE worker = ?1",
                [worker],
                |row| row.get(0),
            )
            .optional()?;
        target
            .map(|target| serde_json::from_str(&target).map_err(Into::into))
            .transpose()
    }

    /// Only an explicit human control operation may establish or replace placement.
    /// This never migrates retained runs or enables admissions.
    ///
    /// # Errors
    /// Rejects nonhuman actors, mismatched launcher scope and invalid server identity.
    pub fn set_worker_rex_destination(
        &self,
        worker: &str,
        destination: &WorkerDestination,
    ) -> Result<()> {
        if !matches!(
            self.actor.as_ref(),
            Some(crate::model::ActorId::Human { .. })
        ) {
            return Err(Error::new(
                Code::NotPermitted,
                "only a human may bind a worker Rex destination",
            ));
        }
        let target = &destination.target;
        let launcher = destination
            .launcher
            .as_deref()
            .ok_or_else(|| bad_args("missing worker launcher identity"))?;
        let (owner, _) = crate::worker_scope::split(worker)?;
        let (profile, _) = crate::worker_scope::split(launcher)?;
        if (profile.is_some() && profile != owner)
            || !target.endpoint.starts_with("unix:///")
            || target.host_id.is_empty()
            || target.instance_id.is_empty()
        {
            return Err(bad_args(
                "worker Rex destination requires a worker and local server identity",
            ));
        }
        full_id(&target.session_id, "session")?;
        let previous = self.worker_rex_destination(worker)?;
        if previous.as_ref() != Some(destination) {
            self.conn.execute(
                "INSERT INTO worker_rex_destination (worker, target, set_by, set_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(worker) DO UPDATE SET target = excluded.target,
                     set_by = excluded.set_by, set_at = excluded.set_at",
                params![
                    worker,
                    serde_json::to_string(destination)?,
                    self.actor_str()?,
                    self.ts()
                ],
            )?;
            self.event(
                None,
                "set",
                serde_json::json!({
                    "worker_rex_destination": {"worker": worker, "from": previous, "to": destination}
                }),
            )?;
        }
        Ok(())
    }

    /// Persist before any window RPC. Only true authorizes that external call;
    /// a repeated attempt cannot launch again, even with identical parameters.
    ///
    /// # Errors
    /// Rejects invalid routing data or a run that no longer admits a launch.
    pub fn rex_prepare(&self, run_id: &str, target: &RexTarget, cwd: &str) -> Result<bool> {
        let (run, claim) = self.rex_owned_run(run_id)?;
        if run.phase != "launching" {
            return Err(Error::new(Code::InvalidState, "Rex run is not launching"));
        }
        if [
            target.endpoint.as_str(),
            target.host_id.as_str(),
            target.instance_id.as_str(),
            cwd,
        ]
        .iter()
        .any(|value| value.trim().is_empty())
        {
            return Err(bad_args(
                "Rex endpoint, host, instance and cwd must be nonempty",
            ));
        }
        full_id(&target.session_id, "session")?;
        if let Some(previous) = &run.rex {
            if previous.endpoint != target.endpoint
                || previous.host_id != target.host_id
                || previous.instance_id != target.instance_id
                || previous.session_id != target.session_id
                || previous.cwd != cwd
            {
                return Err(Error::new(
                    Code::InvalidState,
                    "the Rex run launch target is immutable",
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
                target.endpoint,
                target.host_id,
                target.instance_id,
                target.session_id,
                cwd
            ],
        )? != 0)
    }

    ///
    /// # Errors
    /// Fails if stored terminal routing cannot be read or decoded.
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
    ///
    /// # Errors
    /// Rejects invalid identifiers, a foreign actor or stale run authority.
    pub fn rex_record_reply(&self, run_id: &str, window_id: &str, block_id: &str) -> Result<()> {
        full_id(window_id, "window")?;
        full_id(block_id, "block")?;
        let run = self.run_record(run_id)?;
        if run.actor != self.actor_str()? {
            return Err(Error::new(
                Code::NotClaimant,
                "only the run session may record its Rex launch reply",
            ));
        }
        if self.opts.run_authority.as_ref().is_some_and(|authority| {
            authority.run_id.as_str() != run_id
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
    ///
    /// # Errors
    /// Rejects a terminal binding that conflicts with the recorded run.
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
    ///
    /// # Errors
    /// Rejects a mismatched owner or stale launch state.
    pub fn rex_started(&self, run_id: &str) -> Result<()> {
        if !self.rex_run(run_id)?.is_some_and(|run| run.registered) {
            return Err(Error::new(
                Code::InvalidState,
                "Rex run has not consumed its admission",
            ));
        }
        self.run_phase(run_id, "started")?;
        Ok(())
    }

    fn rex_owned_run(&self, run_id: &str) -> Result<(RunRecord, Claim)> {
        let run = self.run_record(run_id)?;
        if run.actor != self.actor_str()? {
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
