//! One read transaction observes the coordinator, durable reservations and
//! accepted policies. Only dispatch publishes intake; a projection never
//! reserves a slot, re-resolves a handler or attempts recovery.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

use crate::config::CheckSection;
use crate::dashboard::{CheckPhase, CheckRunner, Waiting};
use crate::execution::{Execution, GateRequest, Kind, conflict_key};
use crate::waits::{AcceptedWait, WaitPayload};
use crate::{Ctx, Result};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchedulerSnapshot {
    pub global: Usage,
    pub non_timer: Usage,
    pub pools: BTreeMap<String, Usage>,
    pub counts: ScheduleCounts,
    pub operations: Vec<Operation>,
    pub checks: Vec<ScheduledGate>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScheduleCounts {
    pub running: usize,
    pub queued: usize,
    pub scheduled: usize,
    pub stalled: usize,
    pub blocked: usize,
    pub recovery: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Usage {
    pub used: usize,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Operation {
    pub issue_id: String,
    pub repository_id: Option<String>,
    pub wait_id: Option<String>,
    pub kind: Kind,
    pub gate: Option<String>,
    pub stage: String,
    pub started_at: Option<String>,
    pub elapsed_ms: Option<u64>,
    pub timeout_ms: Option<u64>,
    pub pool: Option<String>,
    pub keys: Vec<String>,
    pub recovery: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledGate {
    pub issue_id: String,
    pub repository_id: Option<String>,
    pub wait_id: String,
    pub gate: String,
    pub phase: CheckPhase,
    pub next_run_at: Option<String>,
    pub timeout_ms: u64,
    pub admission: Admission,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Admission {
    pub pool: Option<String>,
    pub keys: Vec<String>,
    pub timer: bool,
    /// Due scan order, not a promised start position.
    pub order: Option<usize>,
    pub blockers: Vec<Blocker>,
    pub stage: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Blocker {
    pub kind: BlockKind,
    pub key: Option<String>,
    pub holders: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    Lock,
    GlobalCapacity,
    DeadlineLane,
    PoolCapacity,
    MissingPool,
    Fairness,
    Recovery,
    NoRunner,
    Coordinator,
    InvalidRequest,
}

use BlockKind::{
    Coordinator, DeadlineLane, Fairness, GlobalCapacity, InvalidRequest, Lock, MissingPool,
    NoRunner, PoolCapacity, Recovery,
};

impl fmt::Display for Blocker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.kind {
            Lock => "lock",
            GlobalCapacity => "global capacity",
            DeadlineLane => "non-timer capacity (deadline slot reserved)",
            PoolCapacity => "pool capacity",
            MissingPool => "missing pool",
            Fairness => "fairness: earlier contender for",
            Recovery => "recovery required",
            NoRunner => "no runner",
            Coordinator => "coordinator busy",
            InvalidRequest => "invalid accepted requirements",
        })?;
        if let Some(key) = &self.key {
            write!(f, " {key}")?;
        }
        for id in &self.holders {
            write!(f, " #{id}")?;
        }
        Ok(())
    }
}

impl Admission {
    pub(crate) fn problem(&self) -> Option<&Blocker> {
        self.blockers
            .iter()
            .find(|b| matches!(b.kind, Recovery | MissingPool | InvalidRequest))
    }

    pub(crate) fn contended(&self) -> bool {
        self.blockers.iter().any(|b| {
            matches!(
                b.kind,
                Lock | GlobalCapacity | DeadlineLane | PoolCapacity | Fairness | Coordinator
            )
        })
    }

    fn block_capacity(
        &mut self,
        limits: &CheckSection,
        active: &[(&str, GateRequest)],
        request: &GateRequest,
    ) {
        for kind in capacity_blocks(limits, active.iter().map(|(_, r)| r), request) {
            if kind == MissingPool {
                self.block(kind, request.pool.as_deref(), None);
                continue;
            }
            for (holder, held) in active {
                if kind == DeadlineLane && held.timer
                    || kind == PoolCapacity && held.pool != request.pool
                {
                    continue;
                }
                let pool = if kind == PoolCapacity {
                    request.pool.as_deref()
                } else {
                    None
                };
                self.block(kind, pool, Some(holder));
            }
        }
    }

    fn block(&mut self, kind: BlockKind, key: Option<&str>, holder: Option<&str>) {
        let key = key.map(public_key);
        if let Some(id) = holder
            && let Some(existing) = self
                .blockers
                .iter_mut()
                .find(|b| b.kind == kind && b.key == key)
        {
            existing.holders.push(id.to_owned());
            return;
        }
        self.blockers.push(Blocker {
            kind,
            key,
            holders: holder.into_iter().map(str::to_owned).collect(),
        });
    }
}

// Terminal destinations can be opaque launcher credentials. Compare original
// keys, but never expose those destinations on the scheduler read surface.
fn public_key(key: &str) -> String {
    if key.starts_with("session:") {
        use sha2::{Digest, Sha256};
        format!(
            "session:{}",
            data_encoding::HEXLOWER.encode(&Sha256::digest(key)[..12])
        )
    } else {
        key.to_owned()
    }
}

fn non_timer_limit(limits: &CheckSection) -> usize {
    limits.concurrency.saturating_sub(1).max(1)
}

/// Dispatch and explanation use the same lane and pool arithmetic. A timer
/// must be authenticated by `GateRequest`, never by its name or a user input.
pub fn capacity_blocks<'a>(
    limits: &CheckSection,
    active: impl Iterator<Item = &'a GateRequest>,
    request: &GateRequest,
) -> impl Iterator<Item = BlockKind> {
    let (mut total, mut ordinary, mut pooled) = (0, 0, 0);
    for r in active {
        total += 1;
        ordinary += usize::from(!r.timer);
        pooled += usize::from(r.pool == request.pool);
    }
    let capacity = if total >= limits.concurrency {
        Some(GlobalCapacity)
    } else if !request.timer && ordinary >= non_timer_limit(limits) {
        Some(DeadlineLane)
    } else {
        None
    };
    let pool = request
        .pool
        .as_ref()
        .and_then(|name| match limits.pools.get(name) {
            None => Some(MissingPool),
            Some(n) if pooled >= *n => Some(PoolCapacity),
            _ => None,
        });
    [capacity, pool].into_iter().flatten()
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum ScanOrder {
    Running(usize),
    Reconcile(usize),
    Due(usize),
    Scheduled(Option<jiff::Timestamp>),
}

fn inconsistent_wait(id: &str) -> crate::Error {
    crate::Error::new(crate::Code::Internal, "inconsistent gate schedule").with_issue(id)
}

fn rank_checks(
    order: Vec<String>,
    waiting: &HashMap<String, Waiting>,
    running: &[crate::dashboard::RunningCheck],
    executions: &[Execution],
    intake: &HashMap<String, usize>,
) -> Result<Vec<(ScanOrder, String)>> {
    let mut ranked = Vec::with_capacity(order.len());
    for id in order {
        let Some(Waiting {
            accepted: Some(accepted),
            phase: Some(phase),
            next_check_at,
            ..
        }) = waiting.get(&id)
        else {
            return Err(inconsistent_wait(&id));
        };
        let rank = match phase {
            CheckPhase::Running => ScanOrder::Running(
                running
                    .iter()
                    .position(|r| r.issue_id == id)
                    .ok_or_else(|| inconsistent_wait(&id))?,
            ),
            CheckPhase::Scheduled => {
                ScanOrder::Scheduled(next_check_at.as_deref().and_then(crate::model::parse_ts))
            }
            CheckPhase::Queued | CheckPhase::Stalled => {
                // New arrivals follow the previously published intake.
                let position = intake.get(&accepted.wait_id).copied().unwrap_or(usize::MAX);
                if executions.iter().any(|e| {
                    e.phase == "reconcile" && e.owner.wait_id.as_ref() == Some(&accepted.wait_id)
                }) {
                    ScanOrder::Reconcile(position)
                } else {
                    ScanOrder::Due(position)
                }
            }
        };
        ranked.push((rank, id));
    }
    // Tied future checks use issue ID; new intake keeps priority, instant, ID.
    ranked.sort_by(|(a, left), (b, right)| match (a, b) {
        (ScanOrder::Scheduled(_), ScanOrder::Scheduled(_)) => {
            a.cmp(b).then_with(|| left.cmp(right))
        }
        _ => a.cmp(b),
    });
    Ok(ranked)
}

// Like the API operation journal, this optional v31 extension is installed
// only by a writer. Order is advisory and dies with the exact coordinator.
pub(crate) const INTAKE_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS queue_intake (
    lock_id INTEGER PRIMARY KEY REFERENCES check_lock(id) ON DELETE CASCADE,
    waits TEXT NOT NULL CHECK(json_valid(waits))
)";

impl Ctx<'_> {
    /// Publish the coordinator's scan order for this pass.
    ///
    /// # Errors
    /// Fails if the wait IDs cannot be encoded or saved under the queue lock.
    pub fn publish_intake<'a>(&self, waits: impl Iterator<Item = &'a str>) -> Result<()> {
        self.conn.execute_batch(INTAKE_SCHEMA)?;
        let ids = serde_json::to_string(&waits.collect::<Vec<_>>())?;
        self.conn.execute(
            "INSERT OR REPLACE INTO queue_intake(lock_id, waits) VALUES(1, ?1)",
            [ids],
        )?;
        Ok(())
    }

    fn intake(&self) -> Result<HashMap<String, usize>> {
        if !self
            .conn
            .prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name='queue_intake'")?
            .exists([])?
        {
            return Ok(HashMap::new());
        }
        let mut stmt = self
            .conn
            .prepare("SELECT j.value,j.key FROM queue_intake, json_each(waits) j")?;
        Ok(stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn operation(
        &self,
        e: &Execution,
        running: bool,
        now: i64,
        waiting: &HashMap<String, Waiting>,
    ) -> Result<(Operation, Option<GateRequest>)> {
        let owner = &e.owner;
        let current = waiting
            .get(&e.issue_id)
            .and_then(|w| w.accepted.as_ref())
            .filter(|w| Some(&w.wait_id) == owner.wait_id.as_ref());
        // Delivery can outlive the active wait. Don't attribute its locks or
        // pool to a later wait for the same issue.
        let historical = if current.is_none()
            && owner.kind == Kind::Gate
            && let Some(id) = &owner.wait_id
        {
            self.conn
                .query_row(
                    "SELECT snapshot FROM accepted_wait WHERE wait_id=?1 AND issue_id=?2",
                    [id, &e.issue_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .map(|s| serde_json::from_str::<AcceptedWait>(&s))
                .transpose()?
        } else {
            None
        };
        let accepted = current.or(historical.as_ref());
        let (gate, timeout_ms, request) = if owner.kind == Kind::Gate
            && let Some(w) = accepted
            && let WaitPayload::Gated { gate } = &w.payload
        {
            (
                Some(gate.gate.clone()),
                Some(gate.schedule.timeout_ms),
                GateRequest::new(&e.issue_id, w).ok(),
            )
        } else {
            (None, None, None)
        };
        let recovery = if owner.kind == Kind::Gate {
            !running
        } else {
            crate::system::hostname() != Some(owner.host.as_str())
                || crate::system::process_identity(owner.pid).is_none_or(|p| p.birth != owner.birth)
        };
        let repository_id = match accepted {
            Some(wait) => wait.repository.as_ref().map(|repo| repo.id.clone()),
            None => self.conn.query_row(
                "SELECT repository_id FROM issue WHERE id=?1",
                [&e.issue_id],
                |r| r.get(0),
            )?,
        };
        Ok((
            Operation {
                issue_id: e.issue_id.clone(),
                repository_id,
                wait_id: owner.wait_id.clone(),
                kind: owner.kind,
                gate,
                stage: e.phase.clone(),
                started_at: Some(owner.started_at.clone()),
                elapsed_ms: (!recovery)
                    .then(|| elapsed(now, &owner.started_at))
                    .flatten(),
                timeout_ms,
                pool: request.as_ref().and_then(|req| req.pool.clone()),
                keys: owner.resources.iter().map(|k| public_key(k)).collect(),
                recovery,
            },
            request,
        ))
    }

    pub(crate) fn scheduler_snapshot(
        &self,
        executions: &[Execution],
        runner: Option<&CheckRunner>,
        waiting: &mut HashMap<String, Waiting>,
        order: Vec<String>,
    ) -> Result<SchedulerSnapshot> {
        let limits = &self.opts.queue;
        let running = runner.map_or(&[][..], |r| r.running.as_slice());
        let mut snapshot = SchedulerSnapshot {
            global: Usage {
                used: running.len(),
                limit: limits.concurrency,
            },
            non_timer: Usage {
                used: 0,
                limit: non_timer_limit(limits),
            },
            pools: limits
                .pools
                .iter()
                .map(|(name, limit)| {
                    (
                        name.clone(),
                        Usage {
                            used: 0,
                            limit: *limit,
                        },
                    )
                })
                .collect(),
            counts: ScheduleCounts {
                running: running.len(),
                ..Default::default()
            },
            operations: Vec::with_capacity(executions.len()),
            checks: Vec::with_capacity(order.len()),
        };
        let now = jiff::Timestamp::now().as_millisecond();
        let mut active = Vec::with_capacity(running.len());
        for e in executions {
            let live = running
                .iter()
                .any(|r| r.issue_id == e.issue_id && r.wait_id == e.owner.wait_id);
            let (op, request) = self.operation(e, live, now, waiting)?;
            if live {
                active.push((
                    e.issue_id.as_str(),
                    request.unwrap_or_else(|| unknown(e.owner.resources.clone())),
                ));
            }
            snapshot.counts.recovery += usize::from(op.recovery);
            snapshot.operations.push(op);
        }
        // A verified pre-reservation runner owns the whole pass. Its start is
        // known, not the current wait identity or today's resource policy.
        for r in running.iter().filter(|r| r.wait_id.is_none()) {
            active.push((&r.issue_id, unknown(BTreeSet::from(["global".into()]))));
            snapshot.operations.push(Operation {
                issue_id: r.issue_id.clone(),
                repository_id: None,
                wait_id: None,
                kind: Kind::Gate,
                gate: None,
                stage: "legacy".into(),
                started_at: r.started_at.clone(),
                elapsed_ms: r.started_at.as_deref().and_then(|t| elapsed(now, t)),
                timeout_ms: None,
                pool: None,
                keys: vec!["global".into()],
                recovery: false,
            });
        }
        for (_, req) in &active {
            snapshot.non_timer.used += usize::from(!req.timer);
            if let Some(pool) = &req.pool {
                snapshot.pools.entry(pool.clone()).or_default().used += 1;
            }
        }
        let intake = if runner.is_some_and(|r| r.busy) {
            self.intake()?
        } else {
            HashMap::new()
        };
        let ranked = rank_checks(order, waiting, running, executions, &intake)?;
        let mut earlier: Vec<(usize, BTreeSet<String>)> = Vec::new();
        for (_, id) in ranked {
            let wait = waiting.get_mut(&id).ok_or_else(|| inconsistent_wait(&id))?;
            let (Some(accepted), Some(phase)) = (&wait.accepted, wait.phase) else {
                return Err(inconsistent_wait(&id));
            };
            let WaitPayload::Gated { gate } = &accepted.payload else {
                return Err(inconsistent_wait(&id));
            };
            let mut admission = Admission::default();
            let request = GateRequest::new(&id, accepted);
            if let Ok(req) = &request {
                admission.keys = req.resources.iter().map(|k| public_key(k)).collect();
                admission.pool.clone_from(&req.pool);
                admission.timer = req.timer;
            } else {
                admission.block(InvalidRequest, None, None);
            }
            match phase {
                CheckPhase::Running => {
                    if let Some(op) = snapshot
                        .operations
                        .iter()
                        .find(|op| op.issue_id == id && op.kind == Kind::Gate)
                    {
                        admission.stage = Some(op.stage.clone());
                        admission.keys.clone_from(&op.keys);
                    }
                }
                CheckPhase::Scheduled => snapshot.counts.scheduled += 1,
                CheckPhase::Queued | CheckPhase::Stalled => {
                    if phase == CheckPhase::Stalled {
                        snapshot.counts.stalled += 1;
                        admission.block(NoRunner, None, None);
                    } else {
                        snapshot.counts.queued += 1;
                    }
                    admission.order = Some(snapshot.counts.queued + snapshot.counts.stalled);
                    if let Ok(req) = request {
                        admission.block_capacity(limits, &active, &req);
                        for (e, op) in executions.iter().zip(&snapshot.operations) {
                            if e.reconciles(&id, accepted, &req.resources)? {
                                continue;
                            }
                            let key = conflict_key(&e.owner.resources, &req.resources);
                            if op.recovery
                                && (key.is_some()
                                    || e.phase != "reconcile" && e.owner.kind != Kind::Send)
                            {
                                admission.block(Recovery, key, Some(&e.issue_id));
                            } else if key.is_some() {
                                admission.block(Lock, key, Some(&e.issue_id));
                            } else if matches!(op.kind, Kind::Resume | Kind::Gc)
                                && running.is_empty()
                            {
                                admission.block(Coordinator, None, Some(&e.issue_id));
                            }
                        }
                        for r in running.iter().filter(|r| r.wait_id.is_none()) {
                            admission.block(Lock, Some("global"), Some(&r.issue_id));
                        }
                        if runner.is_some()
                            && !admission.blockers.iter().any(|b| b.kind == MissingPool)
                        {
                            if let Some((key, holder)) = earlier.iter().find_map(|(index, keys)| {
                                conflict_key(keys, &req.resources)
                                    .map(|key| (key, &snapshot.checks[*index].issue_id))
                            }) {
                                admission.block(Fairness, Some(key), Some(holder));
                            }
                            if !admission.blockers.is_empty() {
                                earlier.push((snapshot.checks.len(), req.resources));
                            }
                        }
                    }
                    snapshot.counts.blocked += usize::from(!admission.blockers.is_empty());
                }
            }
            wait.admission = Some(admission.clone());
            snapshot.checks.push(ScheduledGate {
                issue_id: id,
                repository_id: accepted.repository.as_ref().map(|r| r.id.clone()),
                wait_id: accepted.wait_id.clone(),
                gate: gate.gate.clone(),
                phase,
                next_run_at: wait.next_check_at.clone(),
                timeout_ms: gate.schedule.timeout_ms,
                admission,
            });
        }
        Ok(snapshot)
    }
}

fn elapsed(now: i64, start: &str) -> Option<u64> {
    let start = start.parse::<jiff::Timestamp>().ok()?.as_millisecond();
    Some(now.abs_diff(start.min(now)))
}

fn unknown(resources: BTreeSet<String>) -> GateRequest {
    GateRequest {
        timer: false,
        pool: None,
        locks_defaulted: true,
        resources,
    }
}

impl SchedulerSnapshot {
    /// Physical time passing alone is not a dashboard content change.
    pub(crate) fn content(&self) -> impl Serialize + '_ {
        struct Operations<'a>(&'a [Operation]);
        impl Serialize for Operations<'_> {
            fn serialize<S: serde::Serializer>(
                &self,
                s: S,
            ) -> std::result::Result<S::Ok, S::Error> {
                s.collect_seq(self.0.iter().map(|op| {
                    let Operation {
                        issue_id,
                        repository_id,
                        wait_id,
                        kind,
                        gate,
                        stage,
                        started_at,
                        elapsed_ms: _,
                        timeout_ms,
                        pool,
                        keys,
                        recovery,
                    } = op;
                    (
                        issue_id,
                        repository_id,
                        wait_id,
                        kind,
                        gate,
                        stage,
                        started_at,
                        timeout_ms,
                        pool,
                        keys,
                        recovery,
                    )
                }))
            }
        }
        (
            &self.global,
            &self.non_timer,
            &self.pools,
            &self.counts,
            Operations(&self.operations),
            &self.checks,
        )
    }
}
