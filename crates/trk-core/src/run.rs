//! Durable managed executions, independent of claim leases and terminal bindings.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::{Code, Error, Result, bad_args, not_found};
use crate::identity::{AuthorityGeneration, IssueId, RunId};
use crate::model::Claim;
use crate::store::{CLAIM_COLS, Ctx, row_to_claim};

mod resources;
pub use resources::{RunResources, SessionDirectory};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunRecord {
    pub id: RunId,
    pub issue_id: IssueId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<crate::repository::Checkout>,
    pub actor: String,
    pub harness: Option<String>,
    pub worktree: Option<String>,
    pub branch: Option<String>,
    pub worker: Option<String>,
    pub launch_intent: Option<String>,
    pub authority_generation: AuthorityGeneration,
    pub phase: String,
    pub created_at: String,
    pub ended_at: Option<String>,
    pub outcome: Option<String>,
    pub host: Option<String>,
    pub launcher: Option<String>,
    pub terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rex: Option<crate::rex::RexRun>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omp: Option<crate::omp::OmpBinding>,
}

#[derive(Debug, Clone, Default)]
pub struct RunOpts {
    pub branch: Option<String>,
    pub launch_intent: Option<String>,
}

/// Identity inherited by a managed session. An omitted generation follows the
/// run's current authority, but never bypasses its actor or current-claim fence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunAuthority {
    pub run_id: RunId,
    pub generation: Option<AuthorityGeneration>,
}

const COLS: &str = "id, issue_id, actor, harness, worktree, branch, worker, launch_intent, \
    authority_generation, phase, created_at, ended_at, outcome, host, launcher, terminal, \
    repository_id, primary_root, git_common_dir, git_identity";

fn row_to_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunRecord> {
    Ok(RunRecord {
        id: row.get(0)?,
        issue_id: row.get(1)?,
        repository_id: row.get(16)?,
        checkout: crate::repository::Checkout::from_row(row, 17)?,
        actor: row.get(2)?,
        harness: row.get(3)?,
        worktree: row.get(4)?,
        branch: row.get(5)?,
        worker: row.get(6)?,
        launch_intent: row.get(7)?,
        authority_generation: row.get(8)?,
        phase: row.get(9)?,
        created_at: row.get(10)?,
        ended_at: row.get(11)?,
        outcome: row.get(12)?,
        host: row.get(13)?,
        launcher: row.get(14)?,
        terminal: row.get(15)?,
        rex: None,
        omp: None,
    })
}

impl Ctx<'_> {
    /// Read just the committed generation used to pin a private CLI grant.
    ///
    /// # Errors
    /// Fails for an unknown run or unreadable generation.
    pub fn run_authority_generation(&self, id: &str) -> Result<AuthorityGeneration> {
        self.conn
            .query_row(
                "SELECT authority_generation FROM run WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| not_found("run", id))
    }

    ///
    /// # Errors
    /// Fails for an unknown run or malformed stored run or launcher data.
    pub fn run_record(&self, id: &str) -> Result<RunRecord> {
        let mut run = self
            .conn
            .query_row(
                &format!("SELECT {COLS} FROM run WHERE id = ?1"),
                [id],
                row_to_run,
            )
            .optional()?
            .ok_or_else(|| not_found("run", id))?;
        run.rex = self.rex_run(id)?;
        run.omp = self.omp_binding(id)?;
        Ok(run)
    }

    ///
    /// # Errors
    /// Fails for an unknown issue or unreadable run history.
    pub fn run_history(&self, issue: &str) -> Result<Vec<RunRecord>> {
        let issue = self.resolve_id(issue)?;
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLS} FROM run WHERE issue_id = ?1 ORDER BY created_at, rowid"
        ))?;
        let mut runs = stmt
            .query_map([issue], row_to_run)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for run in &mut runs {
            run.rex = self.rex_run(&run.id)?;
            run.omp = self.omp_binding(&run.id)?;
        }
        Ok(runs)
    }

    /// Explicit managed-launch admission; ordinary `claim` never creates a run.
    /// A worker reservation already has a run, whose launch metadata is filled here.
    ///
    /// # Errors
    /// Requires a current claim owned by the caller and valid managed authority.
    pub fn prepare_run(&self, claim_id: i64, opts: RunOpts) -> Result<RunRecord> {
        let RunOpts {
            branch,
            launch_intent,
        } = opts;
        let claim = self.conn.query_row(
            &format!("SELECT {CLAIM_COLS} FROM claim c LEFT JOIN actor a ON a.id = c.actor WHERE c.id = ?1"),
            [claim_id], row_to_claim,
        ).optional()?.ok_or_else(|| not_found("claim", &claim_id.to_string()))?;
        if claim.released_at.is_some() || claim.actor != self.actor_str()? {
            return Err(Error::new(
                Code::NotClaimant,
                "only the active claimant may prepare a run",
            ));
        }
        self.guard_run_claim(&claim)?;
        if let Some(id) = &claim.run_id {
            self.conn.execute(
                "UPDATE run SET branch = coalesce(branch, ?2), launch_intent = coalesce(launch_intent, ?3)
                 WHERE id = ?1 AND ended_at IS NULL",
                params![id, branch, launch_intent],
            )?;
            return self.run_record(id);
        }
        let id = self
            .launch_id
            .unwrap_or_else(uuid::Uuid::new_v4)
            .to_string();
        self.conn.execute(
            "INSERT INTO run (id, issue_id, actor, harness, worktree, branch, launch_intent,
                authority_generation, current_claim, phase, created_at, host, launcher, terminal,
                repository_id, primary_root, git_common_dir, git_identity)
             SELECT ?1, c.issue_id, c.actor, a.harness, c.worktree, ?3, ?4, 1, c.id,
                'reserved', c.claimed_at, c.host, c.launcher, c.terminal,
                i.repository_id, r.primary_root, r.git_common_dir, r.git_identity
             FROM claim c JOIN actor a ON a.id = c.actor JOIN issue i ON i.id = c.issue_id
             LEFT JOIN repository r ON r.id = i.repository_id WHERE c.id = ?2",
            params![id, claim.id, branch, launch_intent],
        )?;
        self.conn
            .execute("INSERT INTO run_session (run_id) VALUES (?1)", [&id])?;
        self.conn.execute(
            "UPDATE claim SET run_id = ?2, authority_generation = 1 WHERE id = ?1",
            params![claim.id, id],
        )?;
        self.run_record(&id)
    }

    /// Confirm launch progress and its matching worker attempt in the same write.
    /// `started` is evidence of a successful harness spawn, not registration.
    ///
    /// # Errors
    /// Rejects unsupported transitions, foreign sessions and stale authority.
    pub fn run_phase(&self, id: &str, phase: &str) -> Result<bool> {
        let previous = match phase {
            "launching" => "reserved",
            "started" => "launching",
            _ => return Err(bad_args("run phase must be launching or started")),
        };
        let run = self.run_record(id)?;
        if run.actor != self.actor_str()? {
            return Err(Error::new(
                Code::NotClaimant,
                "only the run session may advance its launch phase",
            ));
        }
        if run.ended_at.is_some() {
            return Ok(false);
        }
        if run.phase == "waiting" {
            let claim = self
                .session_claim(&run.issue_id)?
                .ok_or_else(|| Error::new(Code::NotPermitted, "run has no waiting claim"))?;
            self.guard_run_claim(&claim)?;
            if claim.run_id.as_deref() != Some(id) || !self.run_claim_current(&claim)? {
                return Err(Error::new(
                    Code::NotPermitted,
                    "run no longer owns the waiting claim",
                ));
            }
            if phase == "started" {
                self.confirm_worker_start(id)?;
            }
            return Ok(false);
        }
        let claim = self
            .active_claim(&run.issue_id)?
            .ok_or_else(|| Error::new(Code::NotPermitted, "run has no active claim"))?;
        self.guard_run_claim(&claim)?;
        if claim.run_id.as_deref() != Some(id) || !self.run_claim_current(&claim)? {
            return Err(Error::new(
                Code::NotPermitted,
                "run no longer owns the active claim",
            ));
        }
        if run.phase != phase && run.phase != previous {
            return Err(Error::new(
                Code::InvalidState,
                format!("cannot advance run from {} to {phase}", run.phase),
            ));
        }
        self.conn.execute(
            "UPDATE run SET phase = ?2 WHERE id = ?1 AND phase = ?3 AND ended_at IS NULL",
            params![id, phase, previous],
        )?;
        if phase == "started" {
            self.confirm_worker_start(id)?;
        }
        Ok(true)
    }

    fn confirm_worker_start(&self, id: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE worker_attempt SET phase = 'started'
             WHERE run_id = ?1 AND actor = ?2 AND phase = 'launching'
               AND EXISTS (SELECT 1 FROM run r WHERE r.id = ?1
                   AND r.current_claim = worker_attempt.claim
                   AND r.phase IN ('started', 'waiting') AND r.ended_at IS NULL)",
            params![id, self.actor_str()?],
        )?;
        Ok(())
    }

    /// Keep uncertain launches owned while retaining the actual failure evidence.
    ///
    /// # Errors
    /// Fails for an unknown or foreign run or if the failure note cannot be saved.
    pub fn run_launch_failed(&self, id: &str, message: &str) -> Result<()> {
        let run = self.run_record(id)?;
        if run.actor != self.actor_str()? {
            return Err(Error::new(
                Code::NotClaimant,
                "only the run session may record its launch failure",
            ));
        }
        self.event(
            Some(&run.issue_id),
            "note",
            json!({
                "body": message, "run": id, "launch_failure": true
            }),
        )?;
        Ok(())
    }

    /// End ownership before releasing claims so session exit keeps its own outcome.
    ///
    /// # Errors
    /// Rejects stale authority and propagates errors revoking sessions and releasing claims.
    pub fn run_session_ended(&self) -> Result<()> {
        let authority = self.opts.run_authority.as_ref();
        if let Some(authority) = authority {
            let run = self.run_record(&authority.run_id)?;
            if run.actor != self.actor_str()?
                || authority
                    .generation
                    .is_some_and(|g| g != run.authority_generation)
            {
                return Err(Error::new(Code::NotPermitted, "stale run authority"));
            }
            if run.ended_at.is_none() {
                let claim = self.session_claim(&run.issue_id)?.ok_or_else(|| {
                    Error::new(Code::NotPermitted, "run has no current session claim")
                })?;
                self.guard_run_claim(&claim)?;
            }
        }
        // Expiry already ended the run, but session exit must still permanently
        // revoke its recovery authority. Preserve the recorded expiry outcome.
        self.conn.execute(
            "UPDATE run_session SET revoked = 1 WHERE run_id IN (
                SELECT id FROM run WHERE actor = ?1 AND (?2 IS NULL OR id = ?2)
             )",
            params![self.actor_str()?, authority.map(|a| &a.run_id)],
        )?;
        let mut stmt = self.conn.prepare(
            "SELECT id, issue_id, current_claim FROM run
             WHERE actor = ?1 AND ended_at IS NULL AND (?2 IS NULL OR id = ?2)",
        )?;
        let runs = stmt
            .query_map(
                params![self.actor_str()?, authority.map(|a| &a.run_id)],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);
        for (id, issue, claim) in runs {
            self.conn.execute(
                "UPDATE run SET phase = 'ended', ended_at = ?2, outcome = 'session_ended' WHERE id = ?1",
                params![id, self.ts()],
            )?;
            if self.conn.execute(
                "UPDATE claim SET released_at = ?2, release_reason = 'unclaimed'
                 WHERE id = ?1 AND run_id = ?3 AND released_at IS NULL",
                params![claim, self.ts(), id],
            )? != 0
            {
                self.conn.execute(
                    "UPDATE issue SET state = 'open', updated_at = ?2 WHERE id = ?1 AND state = 'claimed'",
                    params![issue, self.ts()],
                )?;
                self.event(
                    Some(&issue),
                    "release",
                    json!({
                        "claim": claim, "claimant": self.actor_str()?, "run": id,
                        "reason": "session_ended", "from": "claimed", "to": "open"
                    }),
                )?;
            }
        }
        Ok(())
    }

    /// Validates the stored claim/run relation even when no generation was supplied.
    pub(crate) fn run_claim_current(&self, claim: &Claim) -> Result<bool> {
        match (&claim.run_id, claim.authority_generation) {
            (None, None) => Ok(true),
            (Some(id), Some(generation)) => Ok(self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM run WHERE id = ?1 AND current_claim = ?2
                 AND authority_generation = ?3 AND actor = ?4 AND issue_id = ?5 AND ended_at IS NULL)",
                params![id, claim.id, generation, claim.actor, claim.issue_id], |r| r.get(0),
            )?),
            _ => Ok(false),
        }
    }

    pub(crate) fn run_authority_matches(&self, claim: &Claim) -> Result<bool> {
        if !self.run_claim_current(claim)? {
            return Ok(false);
        }
        // Inherited run identity does not invent ownership of collateral manual claims.
        if claim.run_id.is_none() {
            return Ok(true);
        }
        let Some(authority) = &self.opts.run_authority else {
            return Ok(true);
        };
        Ok(claim.actor == self.actor_str()?
            && claim.run_id.as_ref() == Some(&authority.run_id)
            && authority
                .generation
                .is_none_or(|g| claim.authority_generation == Some(g)))
    }

    pub(crate) fn guard_run_claim(&self, claim: &Claim) -> Result<()> {
        if !self.run_authority_matches(claim)? {
            return Err(
                Error::new(Code::NotPermitted, "stale or mismatched run authority")
                    .with_issue(claim.issue_id.as_str()),
            );
        }
        Ok(())
    }

    pub(crate) fn restore_run_generation(
        &self,
        previous: &Claim,
    ) -> Result<Option<AuthorityGeneration>> {
        if !self.run_claim_current(previous)? {
            return Err(Error::new(
                Code::NotPermitted,
                "ended or superseded run cannot be restored",
            )
            .with_issue(previous.issue_id.as_str()));
        }
        if self.actor_str()? == previous.actor {
            self.guard_run_claim(previous)?;
        }
        previous
            .authority_generation
            .map(AuthorityGeneration::successor)
            .transpose()
    }
}
