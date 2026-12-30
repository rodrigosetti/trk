//! Durable session ownership and transactional execution capacity.

use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::error::{Code, Error, Result, bad_args, not_found};
use crate::model::{ActorId, State, fmt_ts};
use crate::ops::ClaimOpts;
use crate::queue::QueueFailure;
use crate::store::Ctx;

mod resume;
pub use resume::{Continuation, OriginalSlots, Resumption, WorkerLimits, has_resumptions};

/// Persisted worker intent and diagnostics, independent of waiting-queue intent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkerSetting {
    pub name: String,
    pub enabled: bool,
    pub set_by: Option<String>,
    pub set_at: Option<String>,
    pub last_failure: Option<QueueFailure>,
    pub last_dispatch: Option<Value>,
}

/// Read-only fleet status assembled with project configuration and liveness observations.
#[derive(Debug, Clone, Serialize)]
pub struct WorkerStatus {
    #[serde(flatten)]
    pub setting: WorkerSetting,
    pub worker: String,
    pub configured: bool,
    pub query: Option<String>,
    pub slots: Option<usize>,
    pub owned: usize,
    pub resumptions: Vec<String>,
    pub occupied: usize,
    pub available: usize,
    pub intent: String,
    pub status: String,
    pub selection: WorkerSelection,
    pub attempts: Vec<Value>,
    pub supervisor: Option<crate::queue::QueueSupervisor>,
    #[serde(skip_serializing_if = "empty_path")]
    pub log_path: std::path::PathBuf,
    pub next_action: String,
}

fn empty_path(path: &std::path::Path) -> bool {
    path.as_os_str().is_empty()
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkerSelection {
    pub decision: String,
    pub issues: Vec<String>,
    pub error: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_backoff: Option<ReleaseBackoff>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReleaseBackoff {
    pub issue: String,
    pub retry_at: jiff::Timestamp,
}

const RELEASE_BACKOFF: jiff::SignedDuration = jiff::SignedDuration::from_secs(300);

// An explicit release by the worker's own agent proves it ran, even when
// it released before the launcher confirmed startup. Reaps, cancelled
// reservations and operator recovery of uncertain launches do not qualify.
pub(crate) const WORKER_RELEASED_AT: &str = "(
    SELECT max(r.ended_at COLLATE trk_timestamp)
    FROM run r
    WHERE r.issue_id = i.id AND r.worker IS NOT NULL AND r.outcome = 'released'
      AND r.ended_at COLLATE trk_timestamp > ?
      AND EXISTS (
          SELECT 1 FROM event e
          WHERE e.issue_id = i.id AND e.op = 'release' AND e.at = r.ended_at
            AND e.actor = r.actor AND json_extract(e.payload, '$.claim') = r.current_claim
            AND json_extract(e.payload, '$.forced') = 0
      )
)";

impl ReleaseBackoff {
    pub(crate) fn cutoff(now: jiff::Timestamp) -> String {
        now.checked_sub(RELEASE_BACKOFF)
            .unwrap_or(jiff::Timestamp::MIN)
            .to_string()
    }

    pub(crate) fn new(issue: String, released_at: &str) -> Result<Self> {
        let at: jiff::Timestamp = released_at
            .parse()
            .map_err(|_| bad_args("invalid worker release timestamp"))?;
        Ok(Self {
            issue,
            retry_at: at
                .checked_add(RELEASE_BACKOFF)
                .unwrap_or(jiff::Timestamp::MAX),
        })
    }
}

fn row_to_setting(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkerSetting> {
    let failure: Option<String> = row.get(4)?;
    let dispatch: Option<String> = row.get(5)?;
    Ok(WorkerSetting {
        name: row.get(0)?,
        enabled: row.get(1)?,
        set_by: row.get(2)?,
        set_at: row.get(3)?,
        last_failure: failure
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    4,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?,
        last_dispatch: dispatch
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    5,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkerAttempt {
    pub id: String,
    pub worker: String,
    pub issue: String,
    pub actor: String,
    pub claim: i64,
    pub run_id: String,
    pub phase: String,
    pub occupies_slot: bool,
    pub pid: i64,
    pub host: Option<String>,
    pub created_at: String,
}

// A fast run can wait before its launcher confirms startup. Only a confirmed
// attempt may yield its slot; uncertain starts retain it even after expiry.
const OCCUPIES: &str = "phase <> 'ended' AND (phase <> 'started' OR NOT EXISTS (
    SELECT 1 FROM run r WHERE r.id = worker_attempt.run_id AND r.phase = 'waiting'))";
const COLS: &str = "id, worker, issue, actor, claim, phase, pid, host, created_at, run_id";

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
        run_id: row.get(9)?,
        occupies_slot: row.get(10)?,
    })
}

pub(crate) fn check_worker_scope(name: &str, issue: &crate::model::Issue) -> Result<()> {
    if let (Some(repository), _) = crate::worker_scope::split(name)?
        && issue.repository_id.as_deref() != Some(repository)
    {
        return Err(Error::new(
            Code::InvalidState,
            format!("worker '{name}' cannot own an issue outside its repository"),
        )
        .with_issue(&issue.id));
    }
    Ok(())
}

impl Ctx<'_> {
    /// Persisted workers and outstanding manual attempts, including removed configuration.
    ///
    /// # Errors
    /// Fails if the settings or outstanding attempts cannot be queried.
    pub fn worker_names(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT name FROM worker_setting
             UNION SELECT worker FROM worker_attempt WHERE phase <> 'ended'
             ORDER BY 1",
        )?;
        let mut names = stmt
            .query_map([], |row| row.get(0))?
            .collect::<std::result::Result<std::collections::BTreeSet<_>, _>>()?;
        for pending in self.resumptions()? {
            names.insert(pending.worker);
        }
        Ok(names.into_iter().collect())
    }

    /// List persisted rows, including disabled workers, in name order.
    ///
    /// # Errors
    /// Fails if settings cannot be read or their saved diagnostics cannot be decoded.
    pub fn worker_settings(&self) -> Result<Vec<WorkerSetting>> {
        let mut stmt = self.conn.prepare(
            "SELECT name, enabled, set_by, set_at, last_failure, last_dispatch FROM worker_setting ORDER BY name",
        )?;
        Ok(stmt
            .query_map([], row_to_setting)?
            .collect::<std::result::Result<_, _>>()?)
    }

    /// An unrecorded worker is disabled without attribution or diagnostics.
    ///
    /// # Errors
    /// Returns an error if an existing setting or its diagnostics cannot be read.
    pub fn worker_setting(&self, name: &str) -> Result<WorkerSetting> {
        Ok(self.conn.query_row(
            "SELECT name, enabled, set_by, set_at, last_failure, last_dispatch FROM worker_setting WHERE name = ?1",
            [name],
            row_to_setting,
        ).optional()?.unwrap_or_else(|| WorkerSetting {
            name: name.into(),
            enabled: false,
            set_by: None,
            set_at: None,
            last_failure: None,
            last_dispatch: None,
        }))
    }

    /// Only humans may control intent, even when the requested state is unchanged.
    ///
    /// # Errors
    /// Fails without a human actor or if the setting, audit or retry update fails.
    pub fn set_worker_enabled(&self, name: &str, enabled: bool) -> Result<WorkerSetting> {
        let Some(actor @ ActorId::Human { .. }) = self.actor.as_ref() else {
            return Err(Error::new(
                Code::NotPermitted,
                "only a human may change worker enablement",
            )
            .with_hint("ask the human to enable or disable the project's worker"));
        };
        let setting = self.worker_setting(name)?;
        if setting.enabled != enabled {
            self.conn.execute(
                "INSERT INTO worker_setting (name, enabled, set_by, set_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(name) DO UPDATE SET enabled = excluded.enabled,
                     set_by = excluded.set_by, set_at = excluded.set_at",
                params![name, enabled, actor.to_string(), self.ts()],
            )?;
            self.event(
                None,
                "set",
                json!({
                    "worker": {"name": name, "from": setting.enabled, "to": enabled}
                }),
            )?;
        }
        if !enabled {
            self.clear_worker_retry(name)?;
        }
        self.worker_setting(name)
    }

    /// Forget a disabled worker's persisted intent and diagnostics, retaining all history.
    ///
    /// The caller must hold lifecycle control, reload configuration and verify that
    /// the worker is no longer configured. Use [`crate::Store::forget_worker`] for
    /// a write transaction that does not sweep leases before checking ownership.
    /// This transaction independently refuses outstanding attempt or run ownership.
    /// Any attributed actor may forget a worker; enablement remains human-controlled.
    /// Returns whether a setting row was deleted, auditing only an actual deletion.
    pub(crate) fn forget_worker(&self, name: &str) -> Result<bool> {
        if name.trim().is_empty() {
            return Err(bad_args("worker name must not be blank"));
        }
        if self.actor.is_none() {
            return Err(Error::new(
                Code::NotPermitted,
                "an attributed actor is required to forget a worker",
            ));
        }
        let enabled: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM worker_setting WHERE name = ?1 AND enabled = 1)",
            [name],
            |row| row.get(0),
        )?;
        if enabled {
            return Err(Error::new(
                Code::InvalidState,
                format!("cannot forget enabled worker '{name}'"),
            )
            .with_hint("ask the human to disable the worker before forgetting it"));
        }
        let occupied: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM worker_attempt WHERE worker = ?1 AND phase <> 'ended')
                 OR EXISTS(SELECT 1 FROM run WHERE worker = ?1 AND phase <> 'ended')",
            [name],
            |row| row.get(0),
        )?;
        if occupied || !self.worker_resumptions(name)?.is_empty() {
            return Err(Error::new(
                Code::Busy,
                format!("cannot forget worker '{name}' while attempt or run ownership remains"),
            )
            .with_hint("finish the worker's sessions before forgetting it"));
        }
        let deleted = self
            .conn
            .execute("DELETE FROM worker_setting WHERE name = ?1", [name])?
            != 0;
        if deleted {
            self.event(
                None,
                "set",
                json!({"worker": {"name": name, "forgotten": true}}),
            )?;
        }
        Ok(deleted)
    }

    /// Keep the most recent worker failure without changing enablement or attribution.
    ///
    /// # Errors
    /// Fails if the diagnostic cannot be encoded or saved.
    pub fn record_worker_failure(&self, name: &str, failure: &QueueFailure) -> Result<()> {
        self.conn.execute(
            "INSERT INTO worker_setting (name, last_failure) VALUES (?1, ?2)
             ON CONFLICT(name) DO UPDATE SET last_failure = excluded.last_failure",
            params![name, serde_json::to_string(failure)?],
        )?;
        Ok(())
    }

    /// Keep the last real dispatch without changing intent, attribution or failure history.
    ///
    /// # Errors
    /// Fails if the dispatch record cannot be encoded or saved.
    pub fn record_worker_dispatch(&self, name: &str, dispatch: &Value) -> Result<()> {
        self.conn.execute(
            "INSERT INTO worker_setting (name, last_dispatch) VALUES (?1, ?2)
             ON CONFLICT(name) DO UPDATE SET last_dispatch = excluded.last_dispatch",
            params![name, serde_json::to_string(dispatch)?],
        )?;
        Ok(())
    }

    /// Cancel a scheduled retry without discarding the failure.
    ///
    /// # Errors
    /// Fails if the stored failure cannot be updated.
    pub fn clear_worker_retry(&self, name: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE worker_setting SET last_failure = json_set(last_failure, '$.next_retry_at', NULL)
             WHERE name = ?1 AND last_failure IS NOT NULL",
            [name],
        )?;
        Ok(())
    }

    /// Check intent and reserve in the caller's same write transaction.
    ///
    /// # Errors
    /// Propagates setting lookup and reservation errors, or returns `Busy` for a
    /// recently self-released issue. A disabled or full worker yields `None`.
    pub fn reserve_enabled_worker(
        &self,
        name: &str,
        slots: usize,
        issue: &str,
        opts: ClaimOpts,
    ) -> Result<Option<WorkerAttempt>> {
        let enabled = self
            .conn
            .query_row(
                "SELECT enabled FROM worker_setting WHERE name = ?1",
                [name],
                |row| row.get::<_, bool>(0),
            )
            .optional()?
            .unwrap_or(false);
        if !enabled {
            return Ok(None);
        }
        let issue = self.resolve_id(issue)?;
        let released_at: Option<String> = self.conn.query_row(
            &format!("SELECT {WORKER_RELEASED_AT} FROM issue i WHERE i.id = ?"),
            params![ReleaseBackoff::cutoff(self.now), issue],
            |row| row.get(0),
        )?;
        if let Some(at) = released_at {
            let backoff = ReleaseBackoff::new(issue, &at)?;
            return Err(
                Error::new(Code::Busy, "worker agent recently released this issue")
                    .with_issue(&backoff.issue)
                    .with_detail("release_backoff", serde_json::to_value(backoff)?)
                    .with_hint(
                        "wait for retry_at or deliberately start the ready issue with `trk run ID`",
                    ),
            );
        }
        self.reserve_worker(name, slots, &issue, opts)
    }

    /// Outstanding reservations and sessions, including waits and uncertain launches.
    ///
    /// # Errors
    /// Returns an error if outstanding attempts cannot be read.
    pub fn worker_attempts(&self, name: &str) -> Result<Vec<WorkerAttempt>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLS}, {OCCUPIES} FROM worker_attempt WHERE worker = ?1 AND phase <> 'ended' ORDER BY claim"
        ))?;
        Ok(stmt
            .query_map([name], row_to_attempt)?
            .collect::<std::result::Result<_, _>>()?)
    }

    /// Whether a lease sweep could free capacity without another admission.
    /// The write transaction still decides expiry and protects uncertain starts.
    ///
    /// # Errors
    /// Fails if the worker or claim records cannot be read.
    pub fn expired_worker_claim(&self) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM worker_attempt w JOIN claim c ON c.id=w.claim
             WHERE w.phase='started' AND c.released_at IS NULL AND c.lease_until < ?1)",
            )?
            .query_row([self.ts()], |row| row.get(0))?)
    }

    /// Free installation slots, including all scopes and even removed workers'
    /// outstanding attempts. Lowering the limit does not evict existing owners.
    ///
    /// # Errors
    /// Fails if the number of occupied slots cannot be read as a `usize`.
    pub fn worker_capacity_remaining(&self) -> Result<Option<usize>> {
        self.remaining_at(self.opts.worker_capacity)
    }

    fn remaining_at(&self, limit: Option<usize>) -> Result<Option<usize>> {
        let Some(limit) = limit else {
            return Ok(None);
        };
        let occupied: usize = self.conn.query_row(
            &format!("SELECT count(*) FROM worker_attempt WHERE {OCCUPIES}"),
            [],
            |row| row.get(0),
        )?;
        Ok(Some(limit.saturating_sub(occupied)))
    }

    /// Reservations, uncertain starts and executing sessions, excluding waits.
    ///
    /// # Errors
    /// Fails if the outstanding attempts cannot be counted.
    pub fn worker_occupied(&self, name: &str) -> Result<usize> {
        Ok(self.conn.query_row(
            &format!("SELECT count(*) FROM worker_attempt WHERE worker = ?1 AND {OCCUPIES}"),
            [name],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn worker_slot_blocker(
        &self,
        name: &str,
        slots: OriginalSlots,
    ) -> Result<Option<&'static str>> {
        if self.worker_occupied(name)? >= slots.worker {
            return Ok(Some("the original worker has no free slots"));
        }
        if self.remaining_at(slots.installation)? == Some(0) {
            return Ok(Some("the installation has no free worker slots"));
        }
        Ok(None)
    }

    /// Check capacity, claim ready work and persist its identity in one write transaction.
    /// `None` means full; claim/readiness errors retain their ordinary domain errors.
    ///
    /// # Errors
    /// Rejects forced claims, zero slots and ineligible issues. Propagates errors
    /// claiming the issue, preparing its run or recording the attempt.
    pub fn reserve_worker(
        &self,
        name: &str,
        slots: usize,
        issue: &str,
        opts: ClaimOpts,
    ) -> Result<Option<WorkerAttempt>> {
        if opts.force {
            return Err(bad_args("worker reservations cannot force claims"));
        }
        if slots == 0 {
            return Err(bad_args("worker slots must be positive"));
        }
        if self.worker_available(name, slots)? == 0 {
            return Ok(None);
        }
        self.reserve_worker_with(name, issue, || self.claim(issue, opts))
            .map(Some)
    }

    // Caller has checked fresh or continuation capacity in this transaction.
    pub(crate) fn reserve_worker_with(
        &self,
        name: &str,
        issue: &str,
        claim: impl FnOnce() -> Result<crate::model::Claim>,
    ) -> Result<WorkerAttempt> {
        let issue = self.resolve_id(issue)?;
        let target = self.issue(&issue)?;
        check_worker_scope(name, &target)?;
        if target.state != State::Open {
            return Err(
                Error::new(Code::InvalidState, "workers may reserve only open issues")
                    .with_issue(&issue),
            );
        }
        let claim = claim()?;
        let run = self.prepare_run(claim.id, crate::run::RunOpts::default())?;
        self.conn.execute(
            "UPDATE run SET worker = ?2 WHERE id = ?1",
            params![run.id, name],
        )?;
        let attempt = WorkerAttempt {
            id: claim.id.to_string(),
            worker: name.into(),
            issue,
            actor: claim.actor,
            claim: claim.id,
            run_id: run.id.into(),
            phase: "reserved".into(),
            occupies_slot: true,
            pid: i64::from(std::process::id()),
            host: crate::system::hostname().map(str::to_owned),
            // Process identity must use physical time, never a logical test clock.
            created_at: fmt_ts(jiff::Timestamp::now()),
        };
        self.conn.execute(
            "INSERT INTO worker_attempt (id, worker, issue, actor, claim, phase, pid, host, created_at, run_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![attempt.id, attempt.worker, attempt.issue, attempt.actor, attempt.claim,
                attempt.phase, attempt.pid, attempt.host, attempt.created_at, attempt.run_id],
        )?;
        Ok(attempt)
    }

    /// The generated name is only a proposal until the external launcher
    /// returns. A harness can confirm its own spawn before that happens.
    ///
    /// # Errors
    /// Refuses a foreign, retired or invalid launch admission.
    pub fn begin_worker_launch(&self, id: &str) -> Result<bool> {
        let attempt = self.worker_attempt(id)?;
        if attempt.phase != "reserved" || !self.worker_phase(id, "launching")? {
            return Ok(false);
        }
        // Keep the owner pair intact even if startup fails. Rex has no
        // proposed terminal and binds its own address during registration.
        if self.run_record(&attempt.run_id)?.terminal.is_some() {
            self.event(
                Some(&attempt.issue),
                "set",
                json!({"worker_route": attempt.run_id, "pending": true}),
            )?;
        }
        Ok(true)
    }

    /// Whether an external worker launcher has yet to supply a usable address.
    /// Startup confirmation by the child does not confirm the parent's route.
    ///
    /// # Errors
    /// Propagates failures reading the launch journal.
    pub fn worker_route_unconfirmed(&self, run: &str) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT coalesce((SELECT json_extract(e.payload,'$.pending')
             FROM run r JOIN event e ON e.issue_id=r.issue_id AND e.actor=r.actor
             WHERE r.id=?1 AND r.worker IS NOT NULL AND e.op='set'
               AND json_extract(e.payload,'$.worker_route')=r.id
             ORDER BY e.seq DESC LIMIT 1), 0)",
            )?
            .query_row([run], |row| row.get(0))?)
    }

    /// Complete the exact launch even if the session has since waited or
    /// rotated its claim. Never redirect another run or a different wait.
    ///
    /// # Errors
    /// Rejects a stale owner, changed route or mismatched accepted wait.
    pub fn finish_worker_launch(&self, id: &str, terminal: &str) -> Result<()> {
        let attempt = self.worker_attempt(id)?;
        let stale = || Error::new(Code::InvalidState, "worker launch identity changed");
        let ended = attempt.phase == "ended";
        let run = self.run_record(&attempt.run_id)?;
        if attempt.actor != self.actor_str()?
            || run.actor != attempt.actor
            || run.issue_id.as_str() != attempt.issue
            || run.worker.as_deref() != Some(&attempt.worker)
            || self.opts.run_authority.as_ref().is_some_and(|a| {
                a.run_id != run.id || a.generation.is_some_and(|g| g != run.authority_generation)
            })
        {
            return Err(stale());
        }
        let claim = self.latest_claim(&attempt.issue)?.ok_or_else(stale)?;
        if ended
            && (claim.id != attempt.claim || self.issue(&attempt.issue)?.state != State::Waiting)
        {
            // A released, closed or superseded session no longer owns a wait.
            return Ok(());
        }
        if claim.actor != attempt.actor
            || claim.id != attempt.claim
            || claim.run_id.as_ref() != Some(&run.id)
            || claim.authority_generation != Some(run.authority_generation)
            || run.terminal != claim.terminal
            || !self.worker_route_unconfirmed(&attempt.run_id)?
        {
            return Err(stale());
        }
        if ended {
            // The supervisor may have revoked the session before its launcher
            // returned. This binds evidence for replacement, never authority.
            if run.outcome.as_deref() != Some("session_ended") || claim.released_at.is_none() {
                return Err(stale());
            }
        } else {
            self.guard_run_claim(&claim)?;
        }
        let wait = if claim.released_at.is_some() {
            Some(
                self.accepted_wait(&attempt.issue)?
                    .filter(|w| {
                        w.original_claim
                            .as_ref()
                            .is_some_and(|c| claim.matches_waiting_session(c))
                    })
                    .ok_or_else(stale)?,
            )
        } else {
            None
        };
        self.bind_claim_terminal(&claim, terminal, wait.as_ref().map(|w| w.wait_id.as_str()))?;
        if !ended {
            self.worker_phase(id, "started")?;
        }
        Ok(())
    }

    /// Advance only the owning session's launch phase. A fast session may already have ended.
    ///
    /// # Errors
    /// Fails for an unknown attempt, a different actor, an invalid phase transition
    /// or an error reading or updating the run and attempt.
    pub fn worker_phase(&self, id: &str, phase: &str) -> Result<bool> {
        let previous = match phase {
            "launching" => "reserved",
            "started" => "launching",
            _ => return Err(bad_args("worker phase must be launching or started")),
        };
        let attempt = self.worker_attempt(id)?;
        if attempt.actor != self.actor_str()? {
            return Err(Error::new(
                Code::NotClaimant,
                "only the worker session may advance its launch phase",
            )
            .with_issue(&attempt.issue));
        }
        if attempt.phase == "ended" {
            return Ok(false);
        }
        if attempt.phase != previous && attempt.phase != phase {
            return Err(Error::new(
                Code::InvalidState,
                format!(
                    "cannot advance worker attempt from {} to {phase}",
                    attempt.phase
                ),
            ));
        }
        if !self.run_phase(&attempt.run_id, phase)?
            && self.run_record(&attempt.run_id)?.phase != "waiting"
        {
            return Ok(false);
        }
        if phase == "launching" {
            self.conn.execute(
                "UPDATE worker_attempt SET phase = ?2 WHERE id = ?1 AND actor = ?3 AND phase = ?4",
                params![id, phase, attempt.actor, previous],
            )?;
        }
        Ok(true)
    }

    /// End this actor's slots when its harness process exits, even if it left work waiting.
    ///
    /// # Errors
    /// Propagates errors identifying the session or ending its runs.
    pub fn worker_session_ended(&self) -> Result<()> {
        self.run_session_ended()
    }

    /// Cancel only a never-launched reservation whose exact local owner is proven gone.
    /// Uncertain (`launching`) attempts are deliberately never recovered automatically.
    ///
    /// # Errors
    /// Fails if the attempt is unknown or the claim release or audit cannot be recorded.
    pub fn worker_cancel_reserved(&self, id: &str) -> Result<bool> {
        let attempt = self.worker_attempt(id)?;
        if attempt.phase != "reserved"
            || crate::system::hostname().is_none_or(|host| attempt.host.as_deref() != Some(host))
            || crate::system::process_started_before(attempt.pid, &attempt.created_at)
        {
            return Ok(false);
        }
        // Cancellation is not a session ending or an actor-gate override: revalidate
        // the exact reserved claim, so a later live or foreign claim cannot be ended.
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
        // Retain the historical release event shape. `reaped` with `worker_attempt`
        // identifies prelaunch cancellation, not a confirmed-ended session.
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
                &format!("SELECT {COLS}, {OCCUPIES} FROM worker_attempt WHERE id = ?1"),
                [id],
                row_to_attempt,
            )
            .optional()?
            .ok_or_else(|| not_found("worker attempt", id))
    }
}

#[cfg(test)]
mod tests {
    use crate::{Code, Store, StoreOpts};

    #[test]
    fn forgetting_requires_an_attributed_context_even_when_the_setting_is_absent() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
        assert_eq!(
            store
                .read(None, |ctx| ctx.forget_worker("absent"))
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
    }
}
