//! The dashboard snapshot: everything a live overview shows, as one
//! serializable value. It carries data only (timestamps, enums, reasons), so
//! a terminal UI, `trk dashboard --json` and any later front end format it
//! themselves. Reading it never writes: an expired lease that no command has
//! swept yet is reported as such instead of being released.

use std::collections::{BTreeMap, HashMap};

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::Result;
use crate::model::{BlockerMode, Edge, Event, Issue, Link, State};
use crate::repository::{Checkout, Repository};
use crate::store::{CLAIM_COLS, Ctx, ISSUE_COLS, SESSION_CLAIM_FILTER, row_to_claim, row_to_issue};
use crate::wake::{WakeDisposition, WakeStatus};

/// Where an issue sits in the overview, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    /// Something only a person can move forward.
    Attention,
    /// Claimed: a session (or a person) is working on it.
    Running,
    /// Waiting on a condition.
    Waiting,
    /// Open with its blocker mode satisfied by completed blockers.
    Ready,
    /// Open with unsatisfied dependencies.
    Blocked,
}

impl Group {
    pub const ALL: [Group; 5] = [
        Group::Attention,
        Group::Running,
        Group::Waiting,
        Group::Ready,
        Group::Blocked,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Group::Attention => "Attention",
            Group::Running => "WIP",
            Group::Waiting => "Waiting",
            Group::Ready => "Ready",
            Group::Blocked => "Blocked",
        }
    }
}

/// The session behind an issue: its active claim, or the claim it released
/// to wait.
#[derive(Debug, Clone, Serialize)]
pub struct Session {
    pub actor: String,
    pub agent: Option<String>,
    pub harness: Option<String>,
    pub terminal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launcher: Option<String>,
    pub worktree: Option<String>,
    pub host: Option<String>,
    pub claimed_at: String,
    /// Historical when the session is waiting.
    pub lease_until: Option<String>,
    /// False for a waiting session, which holds no claim.
    pub active: bool,
    /// Whether the session's terminal is alive, when that can be told.
    pub alive: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// CLI observations of the recorded run, independent of waiting and claim authority.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<crate::view::RestorationResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckPhase {
    Scheduled,
    Queued,
    Running,
    Stalled,
}

impl CheckPhase {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scheduled => "scheduled",
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Stalled => "stalled",
        }
    }
}

/// Shared issue/session waiting projection, including its durable acceptance.
pub type Waiting = crate::view::WaitingView;

#[derive(Debug, Clone, Serialize)]
pub struct DashIssue {
    pub id: String,
    pub repository: Option<Repository>,
    pub title: String,
    pub priority: String,
    pub epic: Option<String>,
    pub tags: std::collections::BTreeSet<String>,
    #[serde(rename = "type")]
    pub issue_type: String,
    pub state: State,
    pub blocker_mode: BlockerMode,
    pub group: Group,
    /// Why the issue needs a person; empty outside `Group::Attention`.
    pub attention: Vec<String>,
    pub blocked_by: Vec<Edge>,
    pub blocks: Vec<Edge>,
    pub session: Option<Session>,
    pub waiting: Option<Waiting>,
    /// Historical result of the latest accepted wait when no wait is active.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gate_result: Option<crate::waits::GateResultRecord>,
    /// Latest wake diagnostic applicable to the current lifecycle revision.
    pub wake: Option<WakeDisposition>,
    /// Pointers the issue carries (a pull request, a preview), oldest first.
    pub links: Vec<Link>,
    pub wake_count: u32,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Counts {
    pub attention: usize,
    pub running: usize,
    pub waiting: usize,
    pub ready: usize,
    pub blocked: usize,
    pub closed: usize,
}

/// A gate owned by the live coordinator. Older locks have no wait identity.
#[derive(Debug, Clone, Serialize)]
pub struct RunningCheck {
    pub issue_id: String,
    pub wait_id: Option<String>,
    pub started_at: Option<String>,
}

/// A live watcher or a locally verified one-shot waiting queue runner.
#[derive(Debug, Clone, Serialize)]
pub struct CheckRunner {
    pub pid: i64,
    pub host: Option<String>,
    pub started_at: String,
    pub heartbeat_at: String,
    /// The queue lock is held, possibly by another watcher or a one-shot runner.
    pub busy: bool,
    pub pause_seconds: Option<i64>,
    pub last_pass_started_at: Option<String>,
    pub last_pass_finished_at: Option<String>,
    pub next_pass_at: Option<String>,
    pub running: Vec<RunningCheck>,
}

/// Persisted intent and observed runner state; reading never starts a runner.
#[derive(Debug, Clone, Serialize)]
pub struct QueueState {
    #[serde(flatten)]
    pub setting: crate::queue::QueueSetting,
    pub runner: Option<CheckRunner>,
    pub supervisor: Option<crate::queue::QueueSupervisor>,
    pub last_failure: Option<crate::queue::QueueFailure>,
    pub status: QueueStatus,
    pub scheduler: crate::scheduler::SchedulerSnapshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueStatus {
    Running,
    Restarting,
    Working,
    Draining,
    Stopped,
    Down,
    Unmanaged,
}

/// A completed condition execution, including output even when it passed or retried.
#[derive(Debug, Clone, Serialize)]
pub struct RecentCheckRun {
    pub seq: i64,
    pub issue_id: String,
    pub result: String,
    pub at: String,
    pub duration_ms: u64,
    pub exit: Option<i32>,
    pub timed_out: bool,
    pub output: String,
    pub output_truncated: bool,
    pub wake: Option<WakeDisposition>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Dashboard {
    /// Opaque content hash, excluding this field, `generated_at` and runner `heartbeat_at`.
    pub etag: String,
    pub generated_at: String,
    pub max_wakes: u32,
    pub counts: Counts,
    /// Primary root selected by --repo, or null for the global view.
    pub repository_filter: Option<String>,
    /// Includes checkouts without open issues, so filters survive the last close.
    pub repositories: Vec<Repository>,
    /// Matching non-closed issues: by group, then priority, then age.
    pub issues: Vec<DashIssue>,
    /// All members of each epic, including closed issues, independent of UI filters.
    pub epic_totals: BTreeMap<String, usize>,
    /// Epic names by repository ID (or "none"), including closed issue membership.
    pub epics_by_repository: BTreeMap<String, Vec<String>>,
    /// Project-approved tag names and their literal instruction text.
    pub tags: BTreeMap<String, String>,
    #[serde(rename = "queue_runner")]
    pub check_runner: Option<CheckRunner>,
    pub queue: QueueState,
    pub workers: Vec<crate::worker::WorkerStatus>,
    /// The latest 100 executions, newest first, with at most 4096 output bytes each.
    #[serde(rename = "condition_runs")]
    pub check_runs: Vec<RecentCheckRun>,
    /// The latest events of all issues, newest first.
    pub activity: Vec<Event>,
}

impl Dashboard {
    /// Hash the visible snapshot without volatile clock and heartbeat fields.
    ///
    /// # Errors
    /// Fails if any part of the snapshot cannot be serialized.
    pub fn content_etag(&self) -> Result<String> {
        fn runner_content(runner: &CheckRunner) -> impl Serialize + '_ {
            let CheckRunner {
                pid,
                host,
                started_at,
                heartbeat_at: _,
                busy,
                pause_seconds,
                last_pass_started_at,
                last_pass_finished_at,
                next_pass_at,
                running,
            } = runner;
            (
                pid,
                host,
                started_at,
                busy,
                pause_seconds,
                last_pass_started_at,
                last_pass_finished_at,
                next_pass_at,
                running,
            )
        }
        struct WorkersContent<'a>(&'a [crate::worker::WorkerStatus]);
        impl Serialize for WorkersContent<'_> {
            fn serialize<S: serde::Serializer>(
                &self,
                serializer: S,
            ) -> std::result::Result<S::Ok, S::Error> {
                serializer.collect_seq(self.0.iter().map(|worker| {
                    let crate::worker::WorkerStatus {
                        setting,
                        worker,
                        configured,
                        query,
                        slots,
                        owned,
                        resumptions,
                        occupied,
                        available,
                        intent,
                        status,
                        selection,
                        attempts,
                        supervisor,
                        log_path,
                        next_action,
                    } = worker;
                    (
                        setting,
                        worker,
                        configured,
                        query,
                        slots,
                        (owned, resumptions, occupied),
                        available,
                        intent,
                        status,
                        selection,
                        attempts,
                        supervisor.as_ref().map(|supervisor| {
                            (&supervisor.pid, &supervisor.host, &supervisor.started_at)
                        }),
                        log_path,
                        next_action,
                    )
                }))
            }
        }
        struct HashWriter(Sha256);
        impl std::io::Write for HashWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.update(bytes);
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        // Destructure exhaustively so new snapshot/runner fields cannot silently
        // disappear from the token. Stream borrowed data; no snapshot clone or JSON tree.
        let Self {
            etag: _,
            generated_at: _,
            max_wakes,
            counts,
            repository_filter,
            repositories,
            issues,
            epic_totals,
            epics_by_repository,
            tags,
            check_runner,
            queue,
            workers,
            check_runs,
            activity,
        } = self;
        let runner = check_runner.as_ref().map(runner_content);
        let QueueState {
            setting,
            runner: queue_runner,
            supervisor,
            last_failure,
            status,
            scheduler,
        } = queue;
        let supervisor = supervisor
            .as_ref()
            .map(|supervisor| (&supervisor.pid, &supervisor.host, &supervisor.started_at));
        let queue = (
            setting,
            queue_runner.as_ref().map(runner_content),
            supervisor,
            last_failure,
            status,
            scheduler.content(),
        );
        let mut writer = HashWriter(Sha256::new());
        serde_json::to_writer(
            &mut writer,
            &(
                max_wakes,
                counts,
                repository_filter,
                repositories,
                issues,
                epic_totals,
                epics_by_repository,
                tags,
                runner,
                queue,
                WorkersContent(workers),
                check_runs,
                activity,
            ),
        )?;
        Ok(data_encoding::HEXLOWER.encode(&writer.0.finalize()))
    }
}

/// One issue in full, for a detail view.
#[derive(Debug, Clone, Serialize)]
pub struct Detail {
    pub description: String,
    pub content: crate::content::IssueContent,
    pub created_by: String,
    pub notes: Vec<Value>,
    pub events: Vec<Event>,
}

/// Probe terminal liveness from its pinned launcher, host and terminal.
pub type TerminalAlive<'a> = dyn Fn(Option<&str>, Option<&str>, Option<&str>) -> Option<bool> + 'a;

impl From<&Issue> for Waiting {
    fn from(issue: &Issue) -> Self {
        Self {
            accepted: None,
            result: None,
            resumption: None,
            reason: issue.waiting_reason.clone(),
            on_pass: issue.waiting_on_pass,
            interval: issue.check_interval,
            next_check_at: issue.next_check_at.clone(),
            last_check_at: issue.last_check_at.clone(),
            cwd: issue.wait_cwd.clone(),
            due: false,
            phase: None,
            queue_position: None,
            admission: None,
            eta_at: None,
            started_at: None,
            estimated_duration_ms: None,
        }
    }
}

/// Read-only runner and per-issue timing shared by schedule consumers.
pub struct CheckSchedule {
    pub runner: Option<CheckRunner>,
    pub scheduler: crate::scheduler::SchedulerSnapshot,
    pub waiting: HashMap<String, Waiting>,
}

fn timestamp(value: Option<&str>) -> Option<jiff::Timestamp> {
    value?.parse().ok()
}

fn overdue_check(
    issue: &Issue,
    waiting: &Waiting,
    runner: Option<&CheckRunner>,
    now: jiff::Timestamp,
) -> Option<String> {
    if !waiting.due {
        return None;
    }
    if let Some(admission) = &waiting.admission {
        if let Some(problem) = admission.problem() {
            return Some(format!("queue: {problem}"));
        }
        if admission.contended() {
            return None;
        }
    }
    let (grace_seconds, reason) = match (waiting.phase, runner) {
        (Some(CheckPhase::Stalled), None) => (60, "no live runner"),
        (Some(CheckPhase::Queued), Some(runner)) => (
            runner.pause_seconds.unwrap_or(30).max(1).saturating_mul(2),
            if runner.busy {
                "still queued"
            } else {
                "runner is idle"
            },
        ),
        _ => return None,
    };
    let due = timestamp(waiting.next_check_at.as_deref())
        .or_else(|| timestamp(Some(&issue.updated_at)))?;
    let seconds = now.as_second().saturating_sub(due.as_second());
    (seconds > grace_seconds).then(|| format!("condition overdue: due for {seconds}s; {reason}"))
}

impl Ctx<'_> {
    /// Project intent plus the same live runner used by waiting schedules.
    ///
    /// # Errors
    /// Propagates errors reading the schedule, queue settings and supervisor state.
    pub fn queue(&self) -> Result<QueueState> {
        let schedule = self.check_schedule()?;
        self.queue_state(schedule.runner, schedule.scheduler)
    }

    /// Combine a captured schedule with the persisted queue state.
    ///
    /// # Errors
    /// Fails if the settings, supervisor, failure history or queue lock cannot be read.
    pub fn queue_from_schedule(&self, schedule: &CheckSchedule) -> Result<QueueState> {
        self.queue_state(schedule.runner.clone(), schedule.scheduler.clone())
    }

    fn queue_state(
        &self,
        runner: Option<CheckRunner>,
        scheduler: crate::scheduler::SchedulerSnapshot,
    ) -> Result<QueueState> {
        let setting = self.queue_setting()?;
        let supervisor = self.queue_supervisor()?;
        let last_failure = self.queue_failure()?;
        // `busy` alone also includes stale locks and locks owned by another process.
        let working = if let Some(runner) = runner.as_ref().filter(|r| r.busy) {
            self.check_lock()?.is_some_and(|(pid, host, started, _)| {
                pid == runner.pid
                    && host.as_deref().unwrap_or("") == runner.host.as_deref().unwrap_or("")
                    && (host.as_deref().is_none_or(|host| {
                        host.is_empty() || crate::system::hostname() != Some(host)
                    }) || crate::system::process_started_before(pid, &started))
            })
        } else {
            false
        };
        let draining = !setting.enabled
            && (supervisor.is_some()
                || self
                    .check_watch_live()?
                    .iter()
                    .any(|watch| setting.drains_watch(&watch.started_at)));
        let status = if draining {
            QueueStatus::Draining
        } else if working {
            QueueStatus::Working
        } else {
            match (setting.enabled, runner.is_some()) {
                (true, true) => QueueStatus::Running,
                (false, true) => QueueStatus::Unmanaged,
                (true, false) if supervisor.is_some() => QueueStatus::Restarting,
                (true, false) => QueueStatus::Down,
                (false, false) => QueueStatus::Stopped,
            }
        };
        Ok(QueueState {
            setting,
            runner,
            supervisor,
            last_failure,
            status,
            scheduler,
        })
    }

    fn running_checks(
        &self,
        lock: &crate::ops::CheckLock,
        local: bool,
        executions: &[crate::execution::Execution],
    ) -> Result<Vec<RunningCheck>> {
        let (pid, host, started, _) = lock;
        let identity = if local {
            crate::system::process_identity(*pid)
        } else {
            None
        };
        let lock_start = timestamp(Some(started));
        let mut running = Vec::new();
        for execution in executions {
            let owner = &execution.owner;
            if owner.kind != crate::execution::Kind::Gate
                || matches!(execution.phase.as_str(), "reconcile" | "finished")
                || owner.pid != *pid
                || Some(&owner.host) != host.as_ref()
                || (local && identity.as_ref().is_none_or(|p| p.birth != owner.birth))
                || timestamp(Some(&owner.started_at)) < lock_start
            {
                continue;
            }
            running.push(RunningCheck {
                issue_id: execution.issue_id.clone(),
                wait_id: owner.wait_id.clone(),
                started_at: Some(owner.started_at.clone()),
            });
        }
        // Older runners published a single condition in the lock. Never mix
        // that mirror into an authoritative list of execution reservations.
        if running.is_empty()
            && let Some(legacy) = self
                .conn
                .query_row(
                    "SELECT current_issue_id, current_started_at FROM check_lock
                     WHERE id = 1 AND current_issue_id IS NOT NULL",
                    [],
                    |row| {
                        Ok(RunningCheck {
                            issue_id: row.get(0)?,
                            wait_id: None,
                            started_at: row.get(1)?,
                        })
                    },
                )
                .optional()?
        {
            running.push(legacy);
        }
        Ok(running)
    }

    /// Read runner identity once, keeping a stale queue lock distinct from a
    /// live process. Remote one-shot locks have no heartbeat to establish life.
    ///
    /// # Errors
    /// Returns an error if reservations, the lock or watcher registrations cannot be read.
    pub fn queue_runner(&self) -> Result<Option<CheckRunner>> {
        self.runner_for(&self.executions()?)
    }

    fn runner_for(
        &self,
        executions: &[crate::execution::Execution],
    ) -> Result<Option<CheckRunner>> {
        let lock = self.check_lock()?;
        let local_lock_live = lock.as_ref().and_then(|(pid, host, started, _)| {
            let host = host.as_deref()?;
            if host.is_empty() || crate::system::hostname() != Some(host) {
                return None;
            }
            Some(
                crate::system::process_liveness(*pid) == crate::system::Liveness::Alive
                    && crate::system::process_started_before(*pid, started),
            )
        });
        let owns_lock = |watch: &crate::ops::CheckWatch| {
            lock.as_ref().is_some_and(|(pid, host, _, _)| {
                watch.pid == *pid
                    && watch.host == host.as_deref().unwrap_or("")
                    && local_lock_live != Some(false)
            })
        };
        let watch = self.check_watch_live()?.into_iter().min_by(|a, b| {
            owns_lock(b)
                .cmp(&owns_lock(a))
                .then_with(|| timestamp(Some(&a.started_at)).cmp(&timestamp(Some(&b.started_at))))
                .then_with(|| a.host.cmp(&b.host))
                .then_with(|| a.pid.cmp(&b.pid))
        });
        let watcher_owns_lock = watch.as_ref().is_some_and(owns_lock);
        let running = match &lock {
            Some(lock) if watcher_owns_lock || local_lock_live == Some(true) => {
                self.running_checks(lock, local_lock_live == Some(true), executions)?
            }
            _ => Vec::new(),
        };
        if !watcher_owns_lock
            && !running.is_empty()
            && let Some((pid, host, started, _)) = lock
        {
            let heartbeat_at = started.clone();
            return Ok(Some(CheckRunner {
                pid,
                host,
                started_at: started,
                heartbeat_at,
                busy: true,
                pause_seconds: None,
                last_pass_started_at: None,
                last_pass_finished_at: None,
                next_pass_at: None,
                running,
            }));
        }
        Ok(watch.map(|watch| CheckRunner {
            pid: watch.pid,
            host: (!watch.host.is_empty()).then_some(watch.host),
            started_at: watch.started_at,
            heartbeat_at: watch.heartbeat_at,
            busy: lock.is_some(),
            pause_seconds: watch.pause_seconds,
            last_pass_started_at: watch.last_pass_started_at,
            last_pass_finished_at: watch.last_pass_finished_at,
            next_pass_at: watch.next_pass_at,
            running,
        }))
    }

    /// Shared by dashboard, show, list and queue schedule. All waiting issues
    /// participate even when the consumer filters its result, and retained
    /// history is read once. Reading never acquires queue ownership.
    ///
    /// # Errors
    /// Fails if reservations, active waits or check history cannot be read,
    /// or if the accepted gates and the runner's schedule are inconsistent.
    pub fn check_schedule(&self) -> Result<CheckSchedule> {
        let now = self.now;
        let executions = self.executions()?;
        let runner = self.runner_for(&executions)?;
        let mut durations: HashMap<String, Vec<u64>> = HashMap::new();
        let mut st = self.conn.prepare(
            "SELECT r.issue_id, max(r.duration_ms, 0) FROM check_run r
             JOIN issue i ON i.id = r.issue_id
             WHERE i.state = 'waiting'",
        )?;
        for row in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?)))? {
            let (id, duration) = row?;
            durations.entry(id).or_default().push(duration);
        }
        let mut waiting = HashMap::new();
        let mut order = Vec::new();
        let mut queued: HashMap<_, _> = self
            .resumptions()?
            .into_iter()
            .map(|pending| (pending.issue, pending.request.kind().to_owned()))
            .collect();
        let mut st = self.conn.prepare(&format!(
            "SELECT {ISSUE_COLS} FROM issue i WHERE i.state = 'waiting'
             ORDER BY i.priority, i.next_check_at COLLATE trk_timestamp, i.id"
        ))?;
        for issue in st.query_map([], row_to_issue)? {
            let issue = issue?;
            let mut wait = Waiting::from(&issue);
            wait.resumption = queued.remove(&issue.id);
            wait.accepted = self.accepted_wait(&issue.id)?;
            if let Some(accepted) = &wait.accepted {
                wait.reason = Some(accepted.pending_work.clone());
                if let crate::waits::WaitPayload::Gated { gate } = &accepted.payload {
                    wait.result = self.latest_gate_result(&accepted.wait_id)?;
                    wait.interval =
                        (!gate.observes_blockers()).then_some(gate.schedule.interval_seconds);
                } else {
                    // Manual waits never inherit executable scheduling state.
                    wait.interval = None;
                    wait.next_check_at = None;
                    wait.last_check_at = None;
                    wait.cwd = None;
                }
            }
            if wait.resumption.is_none()
                && let Some(accepted) = &wait.accepted
                && let crate::waits::WaitPayload::Gated { gate } = &accepted.payload
                && (!gate.observes_blockers() || wait.next_check_at.is_some())
            {
                order.push(issue.id.clone());
                let estimate = durations.get_mut(&issue.id).map_or(30_000, |samples| {
                    samples.sort_unstable();
                    let middle = samples.len() / 2;
                    if samples.len() % 2 == 0 {
                        samples[middle - 1] + (samples[middle] - samples[middle - 1]) / 2
                    } else {
                        samples[middle]
                    }
                });
                wait.estimated_duration_ms = Some(estimate);
                let due = timestamp(wait.next_check_at.as_deref()).unwrap_or(now);
                wait.due = due <= now;
                let running = runner.as_ref().and_then(|runner| {
                    runner.running.iter().find(|check| {
                        check.issue_id == issue.id
                            && check
                                .wait_id
                                .as_ref()
                                .is_none_or(|id| id == &accepted.wait_id)
                    })
                });
                if let Some(check) = running {
                    wait.phase = Some(CheckPhase::Running);
                    wait.started_at.clone_from(&check.started_at);
                    wait.eta_at.clone_from(&check.started_at);
                } else if wait.due {
                    wait.phase = Some(if runner.is_some() {
                        CheckPhase::Queued
                    } else {
                        CheckPhase::Stalled
                    });
                } else {
                    wait.phase = Some(CheckPhase::Scheduled);
                }
            }
            waiting.insert(issue.id, wait);
        }
        let scheduler =
            self.scheduler_snapshot(&executions, runner.as_ref(), &mut waiting, order)?;
        Ok(CheckSchedule {
            runner,
            scheduler,
            waiting,
        })
    }

    /// The snapshot. The caller probes terminal liveness from the pinned
    /// launcher, host and terminal.
    ///
    /// # Errors
    /// Fails if issue, session or queue data cannot be read or the snapshot cannot be encoded.
    pub fn dashboard(&self, activity: usize, alive: &TerminalAlive<'_>) -> Result<Dashboard> {
        let schedule = self.check_schedule()?;
        self.dashboard_with_sessions(activity, None, schedule, &|session, _| {
            if session.actor.starts_with("agent:") && session.run_id.is_none() {
                session.alive = alive(
                    session.launcher.as_deref(),
                    session.host.as_deref(),
                    session.terminal.as_deref(),
                );
            }
            Ok(())
        })
    }

    fn dashboard_sessions(
        &self,
        filter: &[&dyn rusqlite::ToSql],
        observe: &dyn Fn(&mut Session) -> Result<()>,
    ) -> Result<HashMap<String, Session>> {
        // Sessions: the active claim, or the one released to wait.
        let mut st = self.conn.prepare(&format!(
            "SELECT {CLAIM_COLS}, a.harness
             FROM claim c JOIN actor a ON a.id = c.actor JOIN issue i ON i.id = c.issue_id
             WHERE {SESSION_CLAIM_FILTER} AND (?1 OR i.repository_id = ?2)
             ORDER BY c.released_at IS NULL"
        ))?;
        let mut sessions: HashMap<String, Session> = HashMap::new();
        let rows = st.query_map(filter, |r| {
            Ok((row_to_claim(r)?, r.get::<_, Option<String>>(15)?))
        })?;
        for row in rows {
            let (c, harness) = row?;
            let mut session = Session {
                cause: self.restoration_cause(&c.issue_id, c.id)?,
                result: None,
                alive: None,
                actor: c.actor,
                agent: c.agent,
                harness,
                terminal: c.terminal,
                launcher: c.launcher,
                worktree: c.worktree,
                host: c.host,
                claimed_at: c.claimed_at,
                lease_until: c.lease_until,
                active: c.released_at.is_none(),
                run_id: c.run_id.map(String::from),
                diagnostics: None,
            };
            session.result = self.restoration_result(session.cause.as_ref())?;
            observe(&mut session)?;
            sessions.insert(c.issue_id.into(), session);
        }
        Ok(sessions)
    }

    fn dashboard_returns(&self) -> Result<HashMap<String, String>> {
        // The last lifecycle event of each open issue says how it got there.
        let mut st = self.conn.prepare(
            "SELECT e.issue_id, e.op, e.payload FROM event e
             JOIN issue i ON i.id = e.issue_id AND i.state = 'open'
             WHERE e.seq = (SELECT max(l.seq) FROM event l WHERE l.issue_id = e.issue_id
                            AND l.op IN ('create', 'claim', 'release', 'reopen', 'wait'))",
        )?;
        let returned: HashMap<String, String> = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .filter_map(|row| {
                let (id, op, payload) = row.ok()?;
                let p: Value = serde_json::from_str(&payload).ok()?;
                let why = match (op.as_str(), p["reason"].as_str()) {
                    ("reopen", _)
                        if p["cause"]["kind"] == "gate_result"
                            && p["cause"]["result"] == "pass_woken" =>
                    {
                        "gate satisfied; follow-up pending"
                    }
                    ("release", _)
                        if p["gate_wake_failed"] == true
                            && p["restoration_cause"]["result"] == "pass_woken" =>
                    {
                        "gate satisfied; follow-up pending"
                    }
                    ("reopen", _) if p["cause"]["kind"] == "gate_result" => {
                        "gate needs attention; open again"
                    }
                    ("release", Some("expired")) => "lease expired; claim ended",
                    ("release", _) if p["reaped"] == true && p["worker_attempt"].is_string() => {
                        "reservation cancelled before launch; claim ended"
                    }
                    ("release", _) if p["reaped"] == true => "session ended; claim reaped",
                    ("release", _) if p["gate_wake_failed"] == true => {
                        "gate needs attention; open again"
                    }
                    _ => return None,
                };
                Some((id, why.to_string()))
            })
            .collect();
        Ok(returned)
    }

    fn dashboard_links(&self) -> Result<HashMap<String, Vec<Link>>> {
        let mut st = self.conn.prepare(
            "SELECT l.issue_id, l.url, l.label FROM link l
             JOIN issue i ON i.id = l.issue_id AND i.state != 'closed' ORDER BY l.rowid",
        )?;
        let mut links: HashMap<String, Vec<Link>> = HashMap::new();
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                Link {
                    url: r.get(1)?,
                    label: r.get(2)?,
                },
            ))
        })?;
        for row in rows {
            let (id, link) = row?;
            links.entry(id).or_default().push(link);
        }
        Ok(links)
    }

    fn dashboard_wakes(&self) -> Result<HashMap<String, WakeDisposition>> {
        // Diagnostic notes survive the bounded check journal. Lifecycle revisions,
        // not timestamps, prevent an old failure from flagging a newer session.
        let mut st = self.conn.prepare(
            "SELECT e.issue_id, e.payload FROM event e
             WHERE e.op = 'note' AND json_type(e.payload, '$.wake') = 'object'
             AND json_extract(e.payload, '$.revision') =
                 (SELECT coalesce(max(l.seq), 0) FROM event l WHERE l.issue_id = e.issue_id
                  AND l.op IN ('wait', 'claim', 'release', 'close', 'reopen', 'set'))
             ORDER BY e.seq DESC",
        )?;
        let mut wakes = HashMap::new();
        for row in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (id, payload) = row?;
            let payload: Value = serde_json::from_str(&payload)?;
            if let Ok(wake) = serde_json::from_value::<WakeDisposition>(payload["wake"].clone()) {
                wakes.entry(id).or_insert(wake);
            }
        }
        Ok(wakes)
    }

    fn dashboard_issues(
        &self,
        issues: Vec<Issue>,
        inventory: &[Repository],
        mut sessions: HashMap<String, Session>,
        now: &str,
        schedule: &mut CheckSchedule,
    ) -> Result<Vec<DashIssue>> {
        let repositories: HashMap<_, _> = inventory
            .iter()
            .map(|repository| (repository.id.as_str(), repository))
            .collect();

        let mut returned = self.dashboard_returns()?;
        let mut links = self.dashboard_links()?;
        let mut wakes = self.dashboard_wakes()?;
        let mut out = Vec::with_capacity(issues.len());
        for i in issues {
            let blocked_by = self.edges(&i.id, false)?;
            let blocks: Vec<Edge> = self
                .edges(&i.id, true)?
                .into_iter()
                .filter(|e| e.state != State::Closed)
                .collect();
            let blocked = !i.blocker_mode.is_satisfied(&blocked_by);
            let session = sessions.remove(&i.id);
            let waiting = schedule.waiting.remove(&i.id);
            let wake = wakes.remove(&i.id);

            let mut attention = vec![];
            match i.state {
                State::Open => {
                    if let Some(wake) = wake.as_ref().filter(|w| {
                        !matches!(
                            w.status,
                            WakeStatus::NotRequested
                                | WakeStatus::Delivered
                                | WakeStatus::ReplacementStarted
                                | WakeStatus::Queued
                                | WakeStatus::Stale
                        )
                    }) {
                        attention.push(format!("automation: {}", wake.detail));
                        if let Some(action) = &wake.next_action {
                            attention.push(format!("Next action: {action}"));
                        }
                    }
                    // A past run ending does not make blocked work actionable.
                    if !blocked && let Some(why) = returned.remove(&i.id) {
                        attention.push(why);
                    }
                }
                State::Claimed => {
                    if let Some(s) = &session {
                        if s.alive == Some(false) {
                            attention.push(
                                if s.run_id.is_some() {
                                    "session ended; inspect recorded run before recovery"
                                } else {
                                    "session ended; reap to release"
                                }
                                .into(),
                            );
                        }
                        if s.lease_until.as_deref().is_some_and(|t| t < now) {
                            attention.push("lease expired".into());
                        }
                    }
                }
                State::Waiting => {
                    if waiting.as_ref().is_some_and(|w| w.resumption.is_some()) {
                        // An accepted continuation no longer needs a decision or a gate check.
                    } else if waiting
                        .as_ref()
                        .and_then(|w| w.accepted.as_ref())
                        .is_some_and(|w| matches!(&w.payload, crate::waits::WaitPayload::Manual))
                    {
                        attention.push("waiting for your decision".into());
                    } else if self.opts.max_wakes > 0 && i.wake_count >= self.opts.max_wakes {
                        attention.push(
                            "wake cap reached; a gate needing attention will not wake it".into(),
                        );
                    }
                    if let Some(reason) = waiting.as_ref().and_then(|waiting| {
                        overdue_check(&i, waiting, schedule.runner.as_ref(), self.now)
                    }) {
                        attention.push(reason);
                    }
                }
                State::Closed => {}
            }
            let group = if attention.is_empty() {
                match i.state {
                    State::Claimed => Group::Running,
                    State::Waiting => Group::Waiting,
                    _ if blocked => Group::Blocked,
                    _ => Group::Ready,
                }
            } else {
                Group::Attention
            };
            let links = links.remove(&i.id).unwrap_or_default();
            let gate_result = if waiting.is_none() {
                self.issue_gate_result(&i.id)?
            } else {
                None
            };
            out.push(DashIssue {
                id: i.id,
                repository: i
                    .repository_id
                    .as_deref()
                    .map(|id| {
                        repositories
                            .get(id)
                            .copied()
                            .cloned()
                            .ok_or_else(|| crate::error::not_found("repository", id))
                    })
                    .transpose()?,
                title: i.title,
                priority: i.priority,
                epic: i.epic,
                tags: i.tags,
                issue_type: i.issue_type,
                state: i.state,
                blocker_mode: i.blocker_mode,
                group,
                attention,
                blocked_by,
                blocks,
                links,
                session,
                gate_result,
                waiting,
                wake,
                wake_count: i.wake_count,
                created_at: i.created_at,
                updated_at: i.updated_at,
            });
        }
        // Stable: keeps priority, then age, inside each group.
        out.sort_by_key(|i| i.group);
        Ok(out)
    }

    /// Apply session observations before deriving attention, groups, counts and
    /// the content token. Managed runs must be inspected by their recorded identity.
    /// Pass the global schedule built in this same transaction. Observers see
    /// it before issue projection consumes its waiting views.
    ///
    /// # Errors
    /// Propagates errors resolving the checkout, reading tracker data, observing
    /// a session or encoding the snapshot.
    pub fn dashboard_with_sessions(
        &self,
        activity: usize,
        checkout: Option<&Checkout>,
        mut schedule: CheckSchedule,
        observe: &dyn Fn(&mut Session, &CheckSchedule) -> Result<()>,
    ) -> Result<Dashboard> {
        let now = self.ts();
        // Resolve identity without registering an empty checkout. An unknown
        // checkout must match nothing, not the unassociated issues.
        let repository_id = checkout
            .map(|r| self.repository_id(r))
            .transpose()?
            .flatten();
        let filter = rusqlite::params![checkout.is_none(), repository_id];
        let mut st = self.conn.prepare(&format!(
            "SELECT {ISSUE_COLS} FROM issue i WHERE i.state != 'closed'
             AND (?1 OR i.repository_id = ?2)
             ORDER BY i.priority, i.created_at, i.id"
        ))?;
        let issues: Vec<Issue> = st
            .query_map(filter, row_to_issue)?
            .collect::<std::result::Result<_, _>>()?;
        drop(st);

        let inventory = self.repositories()?;
        let sessions = self.dashboard_sessions(filter, &|session| observe(session, &schedule))?;
        let out = self.dashboard_issues(issues, &inventory, sessions, &now, &mut schedule)?;

        let mut counts = Counts {
            closed: self.conn.query_row(
                "SELECT count(*) FROM issue WHERE state = 'closed' AND (?1 OR repository_id = ?2)",
                filter,
                |row| row.get(0),
            )?,
            ..Default::default()
        };
        for i in &out {
            match i.group {
                Group::Attention => counts.attention += 1,
                Group::Running => counts.running += 1,
                Group::Waiting => counts.waiting += 1,
                Group::Ready => counts.ready += 1,
                Group::Blocked => counts.blocked += 1,
            }
        }

        let mut st = self.conn.prepare(
            "SELECT seq, issue_id, actor, at, op, payload FROM event
             WHERE (issue_id IS NOT NULL AND (?1 OR issue_id IN
                 (SELECT id FROM issue WHERE repository_id = ?2)))
                OR (op = 'set' AND json_type(payload, '$.queue.to') IN ('true', 'false'))
             ORDER BY seq DESC LIMIT ?3",
        )?;
        let activity = st
            .query_map(
                rusqlite::params![checkout.is_none(), repository_id, activity],
                |r| {
                    let payload: String = r.get(5)?;
                    Ok(Event {
                        seq: r.get(0)?,
                        issue_id: r.get(1)?,
                        actor: r.get(2)?,
                        at: r.get(3)?,
                        op: r.get(4)?,
                        payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
                    })
                },
            )?
            .collect::<std::result::Result<_, _>>()?;

        let mut st = self.conn.prepare(
            "SELECT seq, issue_id, result, at, duration_ms, exit, timed_out, output, output_truncated, wake
             FROM check_run WHERE ?1 OR issue_id IN (SELECT id FROM issue WHERE repository_id = ?2)
             ORDER BY seq DESC LIMIT 100",
        )?;
        let check_runs = st
            .query_map(filter, |r| {
                Ok(RecentCheckRun {
                    seq: r.get(0)?,
                    issue_id: r.get(1)?,
                    result: r.get(2)?,
                    at: r.get(3)?,
                    duration_ms: r.get(4)?,
                    exit: r.get(5)?,
                    timed_out: r.get(6)?,
                    output: r.get(7)?,
                    output_truncated: r.get(8)?,
                    wake: r
                        .get::<_, Option<String>>(9)?
                        .and_then(|s| serde_json::from_str(&s).ok()),
                })
            })?
            .collect::<std::result::Result<_, _>>()?;

        let mut st = self.conn.prepare(
            "SELECT COALESCE(repository_id, 'none'), epic, count(*)
             FROM issue WHERE epic IS NOT NULL
             GROUP BY repository_id, epic ORDER BY epic",
        )?;
        let memberships = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, usize>(2)?,
            ))
        })?;
        let mut epic_totals = BTreeMap::new();
        let mut epics_by_repository = BTreeMap::<_, Vec<_>>::new();
        for membership in memberships {
            let (repository, epic, count) = membership?;
            *epic_totals.entry(epic.clone()).or_default() += count;
            epics_by_repository
                .entry(repository)
                .or_default()
                .push(epic);
        }

        let mut dashboard = Dashboard {
            etag: String::new(),
            generated_at: now,
            max_wakes: self.opts.max_wakes,
            counts,
            repository_filter: checkout.map(|r| r.primary_root.clone()),
            repositories: inventory,
            issues: out,
            epic_totals,
            epics_by_repository,
            tags: self.opts.tags.clone(),
            queue: self.queue_state(schedule.runner.clone(), schedule.scheduler)?,
            workers: Vec::new(),
            check_runner: schedule.runner,
            check_runs,
            activity,
        };
        dashboard.etag = dashboard.content_etag()?;
        Ok(dashboard)
    }

    /// The parts of one issue the snapshot leaves out.
    ///
    /// # Errors
    /// Fails if the issue does not exist or its notes or history cannot be read.
    pub fn dashboard_detail(&self, id: &str) -> Result<Detail> {
        let issue = self.issue(id)?;
        Ok(Detail {
            description: issue.description,
            content: issue.content,
            created_by: issue.created_by,
            notes: self.notes(id)?,
            events: self.events(id)?,
        })
    }
}
