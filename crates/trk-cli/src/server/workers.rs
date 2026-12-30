//! The local listener lock elects one scheduler. Keep the legacy supervisor
//! excluded for the lifetime of the local coordinator.
use std::fs::{File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use trk_core::queue::QueueSupervisor;
use trk_core::system::hostname;
use trk_core::{Code, Error, Result, Store};

use super::{Client, Mode, socket};
use crate::check::lifecycle;
use crate::env::Env;
use crate::worker::{record_failure, retry_pending};

pub(crate) const CONFLICT: &str = "Legacy supervisor owns automatic admissions. Stop workers and queue with the old binary before starting them here. Do not remove locks.";

pub(crate) enum Health {
    Running(QueueSupervisor),
    Conflict,
    Down,
}

impl Health {
    pub(crate) fn identity(&self) -> Option<&QueueSupervisor> {
        match self {
            Self::Running(owner) => Some(owner),
            _ => None,
        }
    }
}

// A locked, atomically published observation, never an election mechanism.
// A crash leaves an unlocked file; a new owner never adopts its contents.
pub(crate) fn health(home: &Path) -> Result<Health> {
    observed_health(home, None)
}

fn observed_health(home: &Path, draining_owner: Option<i64>) -> Result<Health> {
    let path = home.join(Mode::Local.directory()).join("workers");
    match socket::private_file(&path, false) {
        Ok(file) => match file.try_lock_shared() {
            Err(TryLockError::WouldBlock) => {
                let modified = file.metadata()?.modified()?;
                if let Ok(at) = jiff::Timestamp::try_from(modified) {
                    let fresh = jiff::Timestamp::now() - at
                        < jiff::SignedDuration::from_secs(trk_core::ops::CHECK_WATCH_EXPIRY_SECS);
                    if fresh || draining_owner.is_some() {
                        let mut owner: QueueSupervisor = serde_json::from_reader(file)?;
                        if fresh || draining_owner == Some(owner.pid) {
                            owner.heartbeat_at = at.to_string();
                            return Ok(Health::Running(owner));
                        }
                    }
                }
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
            Ok(()) => (),
        },
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    if lifecycle::legacy_active(home)? {
        Ok(Health::Conflict)
    } else {
        Ok(Health::Down)
    }
}

pub(crate) fn require(home: &Path) -> Result<i64> {
    Ok(require_observation(home, None)?.pid)
}

fn require_observation(home: &Path, draining_owner: Option<i64>) -> Result<QueueSupervisor> {
    match observed_health(home, draining_owner)? {
        Health::Running(owner) => Ok(owner),
        Health::Conflict => Err(Error::new(Code::Busy, CONFLICT)),
        Health::Down => Err(Error::new(Code::InvalidState, "worker coordinator unavailable")
            .with_hint("Inspect `trk server status` and `trk server logs` before restarting the local server.")),
    }
}

pub(crate) fn draining_owner(env: &Env) -> Result<Option<i64>> {
    let Some(owner) = super::tracking::executor_owner() else {
        return Ok(None);
    };
    Ok(Client::status(env)?
        .and_then(|client| client.hello.shutdown)
        .filter(|shutdown| shutdown.pid == owner)
        .map(|shutdown| i64::from(shutdown.pid)))
}

pub(crate) struct ListenerInstance(String);

#[derive(PartialEq, Eq)]
pub(crate) enum ListenerState {
    Running,
    Draining,
    Retired,
}

impl ListenerInstance {
    pub(crate) fn state(&self, env: &Env) -> Result<ListenerState> {
        // Observe only; a replacement can never take over this startup.
        Ok(match Client::status(env)? {
            Some(client) if client.hello.instance == self.0 => {
                if client.hello.shutdown.is_some() {
                    ListenerState::Draining
                } else {
                    ListenerState::Running
                }
            }
            _ => ListenerState::Retired,
        })
    }
}

pub(crate) fn ensure(env: &Env) -> Result<(QueueSupervisor, ListenerInstance)> {
    let executor = super::tracking::executor_owner();
    let client = if executor.is_some() {
        // This child has verified its executor parent. A start that was
        // admitted there can save intent, but cannot start a replacement.
        Client::status(env)?.ok_or_else(|| super::client::incompatible("executor owner exited"))?
    } else {
        Client::ensure(env, Mode::Local)?
    };
    // An admitted probe can stall the heartbeat. During verified drain,
    // accept a stale observation only from the same still-locked owner.
    let draining_owner = client
        .hello
        .shutdown
        .filter(|shutdown| Some(shutdown.pid) == executor)
        .map(|shutdown| i64::from(shutdown.pid));
    let owner = require_observation(&env.loc.home.dir, draining_owner)?;
    if executor.is_some_and(|pid| owner.pid != i64::from(pid)) {
        return Err(super::client::incompatible("executor owner changed"));
    }
    Ok((owner, ListenerInstance(client.hello.instance)))
}

/// A one-shot admission may have no enabled worker or queue. Never turn
/// a committed authorization into a retryable error if startup fails.
pub(crate) fn schedule_resume(env: &Env) {
    if super::tracking::executor_owner().is_some()
        || matches!(health(&env.loc.home.dir), Ok(Health::Running(_)))
    {
        return;
    }
    // Darwin socket discovery changes the process-wide working directory.
    if !super::reads::start_local(env).unwrap_or(false) {
        eprintln!("trk: continuation saved; local server unavailable");
    }
}

fn next_heartbeat() -> Instant {
    Instant::now() + Duration::from_secs(trk_core::ops::CHECK_WATCH_HEARTBEAT_SECS)
}

struct Admission {
    name: String,
    actor: String,
    resumption: Option<(String, i64)>,
    child: Child,
    started_at: jiff::Timestamp,
    _continuation: super::drain::Continuation,
}

// Run only nonblocking child observation on the store loop. The short-lived
// executor loads current scope/configuration and owns worker-dispatch.lock
// through launch, even if this server exits. It never owns the server socket.
pub(super) struct Coordinator {
    database: (u64, u64),
    fence: Option<File>,
    observation: Option<File>,
    pub(super) started_at: String,
    heartbeat: Instant,
    next: Instant,
    last: String,
    admission: Option<Admission>,
}

impl Coordinator {
    pub(super) fn new(home: &Path, database: (u64, u64)) -> Result<Self> {
        let now = Instant::now();
        let mut scheduler = Self {
            database,
            fence: None,
            observation: None,
            started_at: jiff::Timestamp::now().to_string(),
            heartbeat: now,
            next: now,
            last: String::new(),
            admission: None,
        };
        scheduler.acquire(home)?;
        Ok(scheduler)
    }

    fn acquire(&mut self, home: &Path) -> Result<bool> {
        if self.fence.is_none() {
            self.fence = lifecycle::migration_fence(home)?;
            if self.fence.is_none() {
                return Ok(false);
            }
        }
        if self.observation.is_some() {
            self.refresh()?;
        } else {
            let dir = home.join(Mode::Local.directory());
            let file = tempfile::NamedTempFile::new_in(&dir)?;
            file.as_file().try_lock().map_err(std::io::Error::from)?;
            serde_json::to_writer(
                file.as_file(),
                &QueueSupervisor {
                    pid: std::process::id().into(),
                    host: hostname().unwrap_or("").to_owned(),
                    started_at: self.started_at.clone(),
                    heartbeat_at: jiff::Timestamp::now().to_string(),
                },
            )?;
            self.observation = Some(file.persist(dir.join("workers")).map_err(|e| e.error)?);
            self.heartbeat = next_heartbeat();
        }
        Ok(true)
    }

    fn refresh(&mut self) -> Result<()> {
        if let Some(file) = &self.observation
            && Instant::now() >= self.heartbeat
        {
            // Keep a single locked inode for this owner; don't rewrite JSON.
            file.set_modified(std::time::SystemTime::now())?;
            self.heartbeat = next_heartbeat();
        }
        Ok(())
    }

    pub(super) fn has_admission(&self) -> bool {
        self.admission.is_some()
    }

    pub(super) fn poll(&mut self, env: &Env, store: &Store, drain: &super::Drain) -> Result<()> {
        if (!drain.stopping() || self.admission.is_none()) && Instant::now() < self.next {
            return Ok(());
        }
        self.next = Instant::now() + Duration::from_secs(1);
        let home = &env.loc.home;
        let database = self.database;
        let same_database = || super::client::identity(&home.db).is_ok_and(|id| id == database);
        if let Some(mut current) = self.admission.take() {
            let exit = match current.child.try_wait() {
                Ok(Some(exit)) => exit,
                Ok(None) => {
                    self.admission = Some(current);
                    if same_database() {
                        self.acquire(&home.dir)?;
                    }
                    return Ok(());
                }
                Err(error) => {
                    self.admission = Some(current);
                    return Err(error.into());
                }
            };
            let settled = (|| {
                if !exit.success() && same_database() {
                    // Keep the executor's specific diagnostic. Only synthesize one
                    // for an interrupted admission that didn't record its own.
                    let setting = store.read(None, |c| c.worker_setting(&current.name))?;
                    if current.resumption.is_some()
                        || !setting.last_failure.is_some_and(|f| {
                            f.at.parse::<jiff::Timestamp>()
                                .is_ok_and(|at| at >= current.started_at)
                        })
                    {
                        record_failure(
                            env,
                            &current.actor,
                            &current.name,
                            current.resumption.as_ref(),
                            format!("worker admission exited unexpectedly: {exit}"),
                            exit.code(),
                            exit.signal(),
                        )?;
                    }
                }
                Ok::<_, Error>(())
            })();
            drain.worker_finished();
            settled?;
        }
        if drain.stopping() {
            if self.observation.is_some() && Instant::now() >= self.heartbeat && same_database() {
                self.refresh()?;
            }
            return Ok(());
        }
        if !same_database() {
            self.observation = None;
            return Err(Error::new(Code::InvalidState, "worker database replaced"));
        }
        if !self.acquire(&home.dir)? {
            return Ok(());
        }
        // A paused or one-shot worker still owns its waiting sessions. Use
        // the author of the accepted request, never an enabling operator.
        let mut pending = trk_core::worker::has_resumptions(store.conn())?;
        if pending {
            let (expired, lock) =
                store.read(None, |c| Ok((c.expired_worker_claim()?, c.check_lock()?)))?;
            // Keep the observer read-only. Open a writer for the normal lease
            // sweep only when a started session could be holding a stale slot.
            if expired {
                Store::open(&home.db, store.opts.clone())?.write(
                    trk_core::wake::QUEUE_WAKE_ACTOR,
                    false,
                    |_| Ok(()),
                )?;
            }
            // A live queue pass excludes all resumes, not fresh launches.
            // Leave stale-owner recovery and the authoritative check to lock().
            if let Some((pid, host, _, _)) = lock {
                pending = host.as_deref() == hostname()
                    && trk_core::system::process_liveness(pid) == trk_core::system::Liveness::Gone;
            }
        }
        let next = store.read(None, |c| {
            if pending && let Some(pending) = c.next_resumption()? {
                return Ok(Some((
                    pending.worker,
                    pending.actor,
                    Some((pending.issue, pending.seq)),
                )));
            }
            let workers = c.worker_settings()?;
            let eligible = || workers.iter().filter(|w| w.enabled && !retry_pending(w));
            let Some(worker) = eligible()
                .find(|w| w.name > self.last)
                .or_else(|| eligible().next())
            else {
                return Ok(None);
            };
            let actor = worker
                .set_by
                .clone()
                .ok_or_else(|| Error::new(Code::InvalidState, "enabled worker has no operator"))?;
            Ok(Some((worker.name.clone(), actor, None)))
        })?;
        let Some((name, actor, resumption)) = next else {
            return Ok(());
        };
        if resumption.is_none() {
            self.last.clone_from(&name);
        }
        if !drain.admit_worker(&name) {
            return Ok(());
        }
        let started_at = jiff::Timestamp::now();
        let continuation = drain.continuation();
        let seq = resumption.as_ref().map(|(_, seq)| *seq);
        match launch(&home.dir, &actor, &name, seq, &continuation) {
            Ok(child) => {
                self.admission = Some(Admission {
                    name,
                    actor,
                    resumption,
                    child,
                    started_at,
                    _continuation: continuation,
                });
            }
            Err(e) => {
                let result = record_failure(
                    env,
                    &actor,
                    &name,
                    resumption.as_ref(),
                    format!("could not start worker admission: {e}"),
                    None,
                    None,
                );
                drain.worker_finished();
                result?;
            }
        }
        Ok(())
    }
}

impl Drop for Coordinator {
    fn drop(&mut self) {
        // A real admission can outlive a server restart. A disposable fixture
        // cannot: this child and its process group were started by this owner.
        if crate::fixture_lifetime::ended()
            && let Some(admission) = &mut self.admission
            && matches!(admission.child.try_wait(), Ok(None))
        {
            let group = rustix::process::Pid::from_child(&admission.child);
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
            let _ = admission.child.wait();
        }
    }
}

fn launch(
    home: &Path,
    actor: &str,
    name: &str,
    resumption: Option<i64>,
    continuation: &super::drain::Continuation,
) -> std::io::Result<Child> {
    lifecycle::bound_log(home)?;
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(home.join("queue.log"))?;
    let mut command = Command::new(std::env::current_exe()?);
    crate::env::clear_git_context(&mut command);
    continuation.configure(&mut command);
    command
        .current_dir(home)
        .process_group(0)
        .args(["--as", actor, "--format", "pretty", "worker", "admit", name]);
    if let Some(seq) = resumption {
        command.arg("--resumption").arg(seq.to_string());
    }
    command
        .env("TRK_HOME", home)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()
}
