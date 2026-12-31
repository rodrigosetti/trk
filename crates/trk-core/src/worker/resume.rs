//! A continuation is an attributed request on one immutable accepted wait.
//! Leaving or replacing that wait consumes it without a separate cleanup step.

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::model::Claim;
use crate::queue::QueueFailure;
use crate::run::RunRecord;
use crate::{Code, Ctx, Error, Result};

#[derive(Debug, Clone, Copy)]
pub struct OriginalSlots {
    pub worker: usize,
    pub installation: Option<usize>,
}

/// Current policy of the worker's defining scope, including on restart.
pub trait WorkerLimits: std::fmt::Debug + Send + Sync {
    /// # Errors
    /// Fails if the original definition or checkout is no longer available.
    fn slots(&self, run: &RunRecord, installation: Option<usize>) -> Result<OriginalSlots>;
}

impl WorkerLimits for usize {
    fn slots(&self, _: &RunRecord, installation: Option<usize>) -> Result<OriginalSlots> {
        Ok(OriginalSlots {
            worker: *self,
            installation,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Continuation {
    Gate {
        result_id: String,
    },
    Human {
        message: String,
        allow_pass_wake: bool,
        start_if_gone: bool,
    },
    Chat {
        message: String,
    },
}

impl Continuation {
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Gate { .. } => "gate",
            Self::Human { .. } => "human",
            Self::Chat { .. } => "chat",
        }
    }
}

#[derive(Debug)]
pub struct Resumption {
    pub seq: i64,
    pub issue: String,
    pub wait_id: String,
    pub actor: String,
    pub worker: String,
    pub run_id: String,
    pub request: Continuation,
    pub last_failure: Option<QueueFailure>,
}

// Use the issue/seq index: only inspect events since each current worker wait.
// The authorizer comes from the event, never a message or a client-supplied ID.
const PENDING: &str = "SELECT e.seq, i.id, w.wait_id, e.actor, r.worker, r.id,
        json_extract(e.payload, '$.worker_resume.request'),
        (SELECT json_extract(f.payload,'$.worker_resume_failure.failure')
         FROM event f WHERE f.issue_id=i.id AND f.seq>e.seq AND f.op='note'
           AND json_extract(f.payload,'$.worker_resume_failure.request_seq')=e.seq
         ORDER BY f.seq DESC LIMIT 1)
    FROM issue i JOIN accepted_wait w ON w.issue_id=i.id
    JOIN claim c ON c.id=w.original_claim JOIN run r ON r.id=c.run_id
    CROSS JOIN event e ON e.issue_id=i.id AND e.seq>w.revision AND e.op='note'
    WHERE i.state='waiting' AND r.worker IS NOT NULL
      AND w.revision=(SELECT max(revision) FROM accepted_wait WHERE issue_id=i.id)
      AND json_extract(e.payload, '$.worker_resume.wait_id')=w.wait_id
      AND (json_extract(w.snapshot, '$.handler.kind') IS NOT 'blockers_satisfied'
        OR json_extract(e.payload, '$.worker_resume.request.kind') <> 'gate'
        OR json_extract(e.payload, '$.worker_resume.request.result_id')=(
          SELECT result_id FROM gate_result WHERE wait_id=w.wait_id ORDER BY rowid DESC LIMIT 1))
      AND NOT EXISTS (SELECT 1 FROM event newer WHERE newer.issue_id=i.id AND newer.seq>e.seq
        AND newer.op='note' AND json_extract(newer.payload,'$.worker_resume.wait_id')=w.wait_id)";

/// An offline installation also has work for its local coordinator when
/// one-shot or paused workers have accepted continuations.
///
/// # Errors
/// Fails if the installation's wait journal cannot be read.
pub fn has_resumptions(conn: &rusqlite::Connection) -> Result<bool> {
    Ok(conn
        .prepare_cached(&format!("SELECT EXISTS({PENDING})"))?
        .query_row([], |row| row.get(0))?)
}

impl Ctx<'_> {
    fn queued(
        &self,
        issue: Option<&str>,
        worker: Option<&str>,
        routable: bool,
    ) -> Result<Vec<Resumption>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "{PENDING}
            AND (?1 IS NULL OR i.id=?1) AND (?2 IS NULL OR r.worker=?2)
            AND (NOT ?3 OR r.terminal IS c.terminal) ORDER BY e.seq"
        ))?;
        let mut rows = stmt.query(params![issue, worker, routable])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            let run_id: String = row.get(5)?;
            if routable && self.awaiting_worker_route(&run_id)? {
                continue;
            }
            result.push(Resumption {
                seq: row.get(0)?,
                issue: row.get(1)?,
                wait_id: row.get(2)?,
                actor: row.get(3)?,
                worker: row.get(4)?,
                run_id,
                request: serde_json::from_str(&row.get::<_, String>(6)?)?,
                last_failure: row
                    .get::<_, Option<String>>(7)?
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()?,
            });
        }
        Ok(result)
    }

    /// # Errors
    /// Fails if current requests cannot be read or decoded.
    pub fn resumptions(&self) -> Result<Vec<Resumption>> {
        self.queued(None, None, false)
    }

    /// # Errors
    /// Fails if the current wait or request cannot be read.
    pub fn resumption(&self, issue: &str) -> Result<Option<Resumption>> {
        Ok(self.queued(Some(issue), None, false)?.pop())
    }

    /// # Errors
    /// Fails if this worker's pending requests cannot be read.
    pub fn worker_resumptions(&self, name: &str) -> Result<Vec<String>> {
        Ok(self
            .queued(None, Some(name), false)?
            .into_iter()
            .map(|r| r.issue)
            .collect())
    }

    // Long-lived queues can predate changes to either limit. Resolve both
    // from the same policy inside the claim restoration transaction.
    fn original_slots(&self, run: &RunRecord) -> Result<OriginalSlots> {
        self.opts
            .worker_limits
            .slots(run, self.opts.worker_capacity)
    }

    // Selection and fresh-launch headroom must agree about which requests
    // can run. Fenced and backing-off requests stay visible in the journal.
    fn candidates(&self, worker: Option<&str>) -> Result<impl Iterator<Item = Result<Resumption>>> {
        let mut requests = self.queued(None, worker, true)?;
        requests.retain(|r| {
            r.last_failure
                .as_ref()
                .and_then(|f| f.next_retry_at.as_deref())
                .and_then(|at| at.parse::<jiff::Timestamp>().ok())
                .is_none_or(|at| at <= self.now)
        });
        let held = if requests.is_empty() {
            Vec::new()
        } else {
            self.executions()?
        };
        // Queue admission cannot take over an uncertain non-send execution.
        if held
            .iter()
            .any(|e| e.owner.kind != crate::execution::Kind::Send && e.uncertain())
        {
            requests.clear();
        }
        Ok(requests.into_iter().filter_map(move |request| {
            if held.is_empty() {
                return Some(Ok(request));
            }
            self.resume_fenced(&request.issue, &held)
                .map(|blocked| (!blocked).then_some(request))
                .transpose()
        }))
    }

    /// Oldest request whose worker and installation both have room. An
    /// unavailable worker cannot stall unrelated workers sharing the cap.
    /// # Errors
    /// Fails if occupancy, ownership or the wait journal cannot be read.
    pub fn next_resumption(&self) -> Result<Option<Resumption>> {
        for pending in self.candidates(None)? {
            let pending = pending?;
            let run = self.run_record(&pending.run_id)?;
            if self.resume_blocker(&run, &pending.worker, true)?.is_none() {
                return Ok(Some(pending));
            }
        }
        Ok(None)
    }

    /// Headroom for *fresh* work. Protect only slots eligible continuations
    /// can use, not every outstanding request and not an entire installation.
    /// # Errors
    /// Fails if attempts or the continuation journal cannot be read.
    pub fn worker_available(&self, name: &str, slots: usize) -> Result<usize> {
        let mut free = slots.saturating_sub(self.worker_occupied(name)?);
        let mut global = self.worker_capacity_remaining()?.unwrap_or(usize::MAX);
        if free == 0 || global == 0 {
            return Ok(0);
        }
        let mut others = BTreeMap::new();
        for pending in self.candidates(self.opts.worker_capacity.is_none().then_some(name))? {
            let pending = pending?;
            if self.holds_launch_slot(&pending.run_id)? {
                continue;
            }
            let local = if pending.worker == name {
                &mut free
            } else {
                match others.entry(pending.worker) {
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        let run = self.run_record(&pending.run_id)?;
                        let limit = self.original_slots(&run).map_or(0, |s| s.worker);
                        let occupied = self.worker_occupied(entry.key())?;
                        entry.insert(limit.saturating_sub(occupied))
                    }
                }
            };
            if *local > 0 {
                *local -= 1;
                global -= 1;
                if global == 0 || free == 0 {
                    return Ok(0);
                }
            }
        }
        Ok(free.min(global))
    }

    fn resume_worker(&self, previous: &Claim) -> Result<Option<RunRecord>> {
        previous
            .run_id
            .as_deref()
            .map(|id| self.run_record(id))
            .transpose()
            .map(|run| run.filter(|r| r.worker.is_some()))
    }

    /// A missing original checkout can also prevent looking up the pinned
    /// launcher. Do not classify that as a permanently lost delivery route.
    ///
    /// # Errors
    /// Fails if the recorded run cannot be read.
    pub fn worker_policy_unavailable(&self, previous: &Claim) -> Result<bool> {
        Ok(self
            .resume_worker(previous)?
            .is_some_and(|run| self.original_slots(&run).is_err()))
    }

    /// The launcher's proposed name is not a delivery or replacement route.
    /// A gate reserved before the final binding must also reacquire its keys.
    ///
    /// # Errors
    /// Propagates database read failures.
    pub fn worker_route_pending(&self, claim: &Claim) -> Result<bool> {
        let Some(run) = &claim.run_id else {
            return Ok(false);
        };
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM run WHERE id=?1 AND worker IS NOT NULL AND terminal IS NOT ?2)",
            params![run, claim.terminal], |row| row.get::<_, bool>(0),
        )? || self.awaiting_worker_route(run)?)
    }

    fn awaiting_worker_route(&self, run: &str) -> Result<bool> {
        if !self.worker_route_unconfirmed(run)? {
            return Ok(false);
        }
        // A dead dispatcher cannot return a route. After session exit, let
        // the continuation report unavailable rather than waiting forever.
        // Never infer that the proposed terminal is safe to probe or replace.
        let dispatcher = self
            .conn
            .query_row(
                "SELECT a.pid, a.created_at FROM worker_attempt a JOIN run r ON r.id=a.run_id
             WHERE r.id=?1 AND r.ended_at IS NOT NULL AND a.phase='ended' AND a.host=?2",
                params![run, crate::system::hostname()],
                |row| Ok((row.get(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        Ok(dispatcher
            .is_none_or(|(pid, created)| crate::system::process_started_before(pid, &created)))
    }

    fn holds_launch_slot(&self, run_id: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM worker_attempt a JOIN run r ON r.id=a.run_id
             WHERE r.id=?1 AND r.current_claim=a.claim AND r.worker=a.worker
             AND r.phase='waiting' AND a.phase IN ('reserved','launching'))",
            [run_id],
            |row| row.get(0),
        )?)
    }

    fn resume_blocker(
        &self,
        run: &RunRecord,
        name: &str,
        same_session: bool,
    ) -> Result<Option<&'static str>> {
        let Ok(slots) = self.original_slots(run) else {
            return Ok(Some("the original worker policy is unavailable"));
        };
        if same_session && self.holds_launch_slot(&run.id)? {
            return Ok(None);
        }
        self.worker_slot_blocker(name, slots)
    }

    pub(crate) fn require_capacity(&self, previous: &Claim) -> Result<()> {
        self.check_capacity(previous, true).map(|_| ())
    }

    pub(crate) fn require_replacement_capacity(&self, previous: &Claim) -> Result<Option<String>> {
        self.check_capacity(previous, false)
    }

    fn check_capacity(&self, previous: &Claim, same_session: bool) -> Result<Option<String>> {
        let Some(run) = self.resume_worker(previous)? else {
            return Ok(None);
        };
        if let Some(name) = &run.worker
            && let Some(reason) = self.resume_blocker(&run, name, same_session)?
        {
            return Err(Error::new(Code::Busy, reason)
                .with_issue(previous.issue_id.as_str())
                .with_detail("worker_full", true));
        }
        Ok(run.worker)
    }

    /// Reserve priority, not capacity or authority. The caller has validated
    /// the request and holds the issue's execution fence. Idempotent for an
    /// exact gate result; manual requests cannot overwrite an earlier one.
    pub(crate) fn defer(&self, previous: &Claim, request: &Continuation) -> Result<bool> {
        if let Some(run) = self.resume_worker(previous)?
            && let Some(name) = &run.worker
            && ((!matches!(request, Continuation::Chat { .. })
                && (run.terminal != previous.terminal || self.awaiting_worker_route(&run.id)?))
                || self.resume_blocker(&run, name, true)?.is_some())
        {
            self.enqueue(previous, request)?;
            return Ok(true);
        }
        Ok(false)
    }

    // Publish priority in the observation transaction, before liveness
    // probes or replacement planning can race another worker's admission.
    pub(crate) fn stage_gate_wake(&self, record: &crate::waits::GateResultRecord) -> Result<()> {
        use crate::gate::GateOutcome;
        use crate::waits::{GateEvidence, WaitPayload};
        let Some(previous) = record.accepted.original_claim.as_ref() else {
            return Ok(());
        };
        let Some(run) = previous.run_id.as_deref() else {
            return Ok(());
        };
        let WaitPayload::Gated { gate } = &record.accepted.payload else {
            return Ok(());
        };
        match &record.evidence {
            GateEvidence::Observation { observation }
                if observation.outcome == GateOutcome::Pending =>
            {
                return Ok(());
            }
            GateEvidence::Observation { observation }
                if observation.outcome == GateOutcome::Satisfied =>
            {
                if gate.on_pass != crate::model::OnPass::Wake {
                    return Ok(());
                }
            }
            _ if self.issue(&previous.issue_id)?.wake_count >= self.opts.max_wakes => return Ok(()),
            _ => {}
        }
        if self.run_record(run)?.worker.is_some() {
            self.enqueue(
                previous,
                &Continuation::Gate {
                    result_id: record.result_id.clone(),
                },
            )?;
        }
        Ok(())
    }

    fn enqueue(&self, previous: &Claim, request: &Continuation) -> Result<()> {
        let id = previous.issue_id.as_str();
        let wait = self
            .accepted_wait(id)?
            .filter(|w| {
                w.original_claim
                    .as_ref()
                    .is_some_and(|c| c.id == previous.id)
            })
            .ok_or_else(|| Error::new(Code::InvalidState, "waiting session changed"))?;
        if let Some(queued) = self.resumption(id)? {
            match (&queued.request, request) {
                // Revalidation may supersede a saved observation with
                // handler_revoked. Only the newest evidence remains eligible.
                (Continuation::Gate { result_id: a }, Continuation::Gate { result_id: b }) => {
                    if a == b {
                        return Ok(());
                    }
                }
                _ => {
                    return Err(Error::new(
                        Code::Busy,
                        "a continuation is already queued for this wait",
                    ));
                }
            }
        }
        let mut body = format!(
            "{} continuation requested; worker capacity required before restoration.",
            request.kind()
        );
        if let Continuation::Human { message, .. } | Continuation::Chat { message } = request {
            body.push_str("\n\n");
            body.push_str(message);
        }
        self.event(
            Some(id),
            "note",
            json!({
                "body": body,
                "worker_resume": {"wait_id":wait.wait_id, "request":request},
            }),
        )?;
        self.conn
            .execute("UPDATE issue SET next_check_at=NULL WHERE id=?1", [id])?;
        Ok(())
    }

    /// Preserve authorization when a replacement lost capacity during launch preparation.
    ///
    /// # Errors
    /// Rejects agents, blank messages, missing workers and superseded waits.
    pub fn queue_human_replacement(
        &self,
        previous: &Claim,
        wait_id: &str,
        message: &str,
        allow_pass_wake: bool,
    ) -> Result<()> {
        if self.actor()?.is_agent()
            || message.trim().is_empty()
            || self.resume_worker(previous)?.is_none()
            || self
                .accepted_wait(&previous.issue_id)?
                .is_none_or(|w| w.wait_id != wait_id)
        {
            return Err(Error::new(
                Code::NotPermitted,
                "invalid replacement authorization",
            ));
        }
        self.enqueue(
            previous,
            &Continuation::Human {
                message: message.into(),
                allow_pass_wake,
                start_if_gone: true,
            },
        )
    }

    /// A replacement lost the admission race. Keep this exact observation
    /// even if a slot was released again before the launcher returned.
    ///
    /// # Errors
    /// Refuses a changed or already disposed gate result.
    pub fn defer_gate_replacement(&self, id: &str, result_id: &str) -> Result<()> {
        let wait = self
            .accepted_wait(id)?
            .ok_or_else(|| Error::new(Code::InvalidState, "wait changed"))?;
        let previous = wait
            .original_claim
            .ok_or_else(|| Error::new(Code::InvalidState, "no waiting claim"))?;
        if self.resume_worker(&previous)?.is_none()
            || self
                .latest_gate_result(&wait.wait_id)?
                .is_none_or(|r| r.result_id != result_id || r.disposition.is_some())
        {
            return Err(Error::new(Code::InvalidState, "gate result changed"));
        }
        self.enqueue(
            &previous,
            &Continuation::Gate {
                result_id: result_id.into(),
            },
        )
    }
}
