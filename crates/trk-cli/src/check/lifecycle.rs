//! Human controls persist intent. Local server startup only reconciles it.

use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use trk_core::config::parse_duration;
use trk_core::error::{Code, Error, Result};
use trk_core::model::ActorId;
use trk_core::queue::{QueueSupervisor, QueueWatcher};
use trk_core::system::{hostname, process_started_before};

use crate::env::Env;
use crate::render::Out;

pub(super) const MANAGED_PID: &str = "_TRK_QUEUE_MANAGED_PID";
const LOG_CAP: u64 = 1024 * 1024;
const START_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_TIMEOUT: Duration = Duration::from_secs(8);
const STOP_POLL: Duration = Duration::from_millis(250);
const STOP_UPDATE: Duration = Duration::from_secs(5);

pub(crate) fn human(env: &Env) -> Result<&str> {
    let actor = env.actor()?;
    if !matches!(ActorId::parse(actor)?, ActorId::Human { .. }) {
        return Err(Error::new(
            Code::NotPermitted,
            "only a human may control queue or worker scheduling",
        )
        .with_hint("ask the human to run `trk queue start/stop` or `trk worker start/stop`"));
    }
    Ok(actor)
}

/// Retain fatal runner errors as well as the recoverable per-pass errors.
pub(crate) fn run(
    env: &Env,
    args: super::CheckArgs,
    completed: Vec<super::CheckView>,
    renderer: &crate::render::Renderer,
) -> Result<Out> {
    let watching = args.watch.is_some();
    if watching {
        human(env)?;
    }
    let result = super::check(env, args, completed, renderer);
    if watching
        && let Err(error) = &result
        && !matches!(error, Error::Io(error) if error.kind() == std::io::ErrorKind::Interrupted)
        && let Err(recording) = failure(env, &error.message())
    {
        eprintln!("trk queue: could not record runner failure: {recording}");
    }
    result
}

// Never unlink this file: concurrent callers must lock the same inode. Rust's
// File is close-on-exec, so a spawned runner cannot retain the control lock.
pub(crate) fn control(env: &Env) -> Result<File> {
    // A disconnected CLI no longer owns this process. Bound admission so a
    // competing lock holder cannot pin the server's shutdown drain forever.
    // Once admitted, the operation keeps its lock through completion.
    control_lock(&env.loc.home.dir, Some(Instant::now() + START_TIMEOUT))?
        .ok_or_else(|| Error::new(Code::Busy, "another queue or worker control is pending"))
}

pub(crate) fn try_control(home: &Path) -> Result<Option<File>> {
    control_lock(home, None)
}

fn control_lock(home: &Path, deadline: Option<Instant>) -> Result<Option<File>> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join("queue-control.lock"))?;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) => {
                let Some(until) = deadline else {
                    return Ok(None);
                };
                let remaining = until.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Ok(None);
                }
                std::thread::sleep(remaining.min(Duration::from_millis(20)));
            }
            Err(std::fs::TryLockError::Error(e)) if e.kind() == std::io::ErrorKind::Interrupted => {
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

// Legacy queue supervisors took this lock exclusively and also scheduled
// workers. New owners coexist with each other, never with the old scheduler.
pub(crate) fn migration_fence(home: &Path) -> Result<Option<File>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(home.join("queue-supervisor.lock"))?;
    shared_fence(file)
}

fn shared_fence(file: File) -> Result<Option<File>> {
    match file.try_lock_shared() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

pub(crate) fn legacy_active(home: &Path) -> Result<bool> {
    match File::open(home.join("queue-supervisor.lock")) {
        Ok(file) => Ok(shared_fence(file)?.is_none()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// Admissions may overlap; retirement must wait for all dispatch diagnostics.
/// This is separate from control so human stop never waits for a launcher.
pub(crate) fn worker_records(env: &Env, shared: bool) -> Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(env.loc.home.dir.join("worker-retirement.lock"))?;
    loop {
        match if shared {
            file.lock_shared()
        } else {
            file.lock()
        } {
            Ok(()) => return Ok(file),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// Truncate in place so active writers and followers keep the same inode.
pub(crate) fn bound_log(dir: &Path) -> std::io::Result<()> {
    let path = dir.join("queue.log");
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if !metadata.is_file() => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "expected a regular queue log",
        )),
        Ok(metadata) if metadata.len() > LOG_CAP => {
            OpenOptions::new().write(true).open(path)?.set_len(0)
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub(super) fn failure(env: &Env, message: &str) -> Result<()> {
    let mut store = env.store()?;
    store.write(env.actor()?, false, |c| {
        let previous = c.queue_failure()?;
        c.record_queue_failure(&trk_core::queue::QueueFailure {
            at: jiff::Timestamp::now().to_string(),
            message: message.to_owned(),
            exit: None,
            signal: None,
            consecutive_failures: previous.as_ref().map_or(0, |f| f.consecutive_failures),
            next_retry_at: None,
        })
    })
}

pub(crate) fn status(env: &Env) -> Result<Out> {
    let queue = env.store()?.read(None, |c: &trk_core::Ctx<'_>| c.queue())?;
    let mut data = serde_json::to_value(&queue)?;
    data["log_path"] = json!(env.loc.home.dir.join("queue.log"));
    let mut text = format!(
        "queue: {} (enabled: {})",
        data["status"]
            .as_str()
            .ok_or_else(|| Error::new(Code::Internal, "queue status is missing"))?,
        queue.setting.enabled
    );
    if data["status"] == "down" {
        text.push_str(
            "\nCheck `trk server status` and `trk server logs`. Local server startup resumes enabled checks, including merges.",
        );
    }
    if let Some(supervisor) = &queue.supervisor {
        let _ = write!(
            text,
            "\nsupervisor pid: {}\nhost: {}",
            supervisor.pid, supervisor.host
        );
    }
    if let Some(runner) = queue.runner {
        let _ = write!(
            text,
            "\npid: {}\nhost: {}\nstarted: {}\nheartbeat: {}\nlast pass started: {}\nlast pass finished: {}\nnext pass: {}",
            runner.pid,
            runner.host.as_deref().unwrap_or("?"),
            runner.started_at,
            runner.heartbeat_at,
            runner.last_pass_started_at.as_deref().unwrap_or("-"),
            runner.last_pass_finished_at.as_deref().unwrap_or("-"),
            runner.next_pass_at.as_deref().unwrap_or("-")
        );
    }
    let _ = write!(
        text,
        "\nlog: {}",
        env.loc.home.dir.join("queue.log").display()
    );
    if let Some(failure) = &queue.last_failure {
        let _ = write!(text, "\nlast failure: {} ({})", failure.message, failure.at);
        if let Some(retry) = failure.next_retry_at.as_deref()
            && let Ok(retry) = retry.parse::<jiff::Timestamp>()
            && queue.supervisor.is_some()
            && queue.setting.enabled
        {
            let _ = write!(
                text,
                "\nrestarting in {}s after {} failures",
                (retry.as_second() - jiff::Timestamp::now().as_second()).max(0),
                failure.consecutive_failures
            );
        }
    }
    text.push('\n');
    super::schedule::describe(&mut text, &queue.scheduler);
    Ok(Out::Text(text, data))
}

pub(crate) fn start(env: &Env, pause: &str, no_gc: bool) -> Result<Out> {
    let actor = human(env)?;
    parse_duration(pause)?;
    let _control = control(env)?;
    let mut store = env.store()?;
    store.write(actor, false, |c| {
        ensure_startable(env, c)?;
        c.set_queue_watch_options(pause, no_gc)?;
        c.set_queue_enabled(true)
    })?;
    start_runner(env, &mut store, actor, false)
}

/// Optional human recovery on an already running server; never change intent.
pub(crate) fn revive(env: &Env) -> Result<()> {
    let actor = human(env)?;
    let _control = control(env)?;
    let mut store = env.store()?;
    let state = store.read(None, |c: &trk_core::Ctx<'_>| c.queue())?;
    if state.setting.enabled && state.runner.is_none() && state.supervisor.is_none() {
        start_runner(env, &mut store, actor, false)?;
    }
    Ok(())
}

pub(crate) fn start_runner(
    env: &Env,
    store: &mut trk_core::Store,
    actor: &str,
    in_server: bool,
) -> Result<Out> {
    use crate::server::workers::{self, ListenerState};
    let home = &env.loc.home.dir;
    let draining_owner = || {
        if in_server {
            Ok(crate::server::drain::Drain::launcher_scope_draining()
                .then(|| i64::from(std::process::id())))
        } else {
            workers::draining_owner(env)
        }
    };
    let deferred = || {
        Out::Text(
            "Queue enabled; it will resume on the next server start.".into(),
            json!({
                "enabled": true, "deferred": true, "pid": null, "supervisor_pid": null,
                "host": hostname(), "log_path": home.join("queue.log"), "adopted": false,
            }),
        )
    };
    let state = store.read(None, |c: &trk_core::Ctx<'_>| c.queue())?;
    if let Some(supervisor) = state.supervisor {
        if Some(supervisor.host.as_str()) == hostname() && draining_owner()? == Some(supervisor.pid)
        {
            return Ok(deferred());
        }
        return Ok(started(
            env,
            store.read(None, |c| {
                Ok(c.queue_watchers()?
                    .into_iter()
                    .find(|w| w.pid == supervisor.pid && w.host == supervisor.host)
                    .map(|w| w.pid))
            })?,
            &supervisor.host,
            true,
            Some(supervisor.pid),
        ));
    }
    if let Some(watch) = store
        .read(None, |c: &trk_core::Ctx<'_>| c.queue_watchers())?
        .into_iter()
        .next()
    {
        if Some(watch.host.as_str()) == hostname() && draining_owner()? == Some(watch.pid) {
            return Ok(deferred());
        }
        return Ok(started(env, Some(watch.pid), &watch.host, true, None));
    }
    if draining_owner()?.is_some() {
        return Ok(deferred());
    }
    bound_log(home)?;
    let (mut owner, listener) = if in_server {
        let owner = match workers::health(home)? {
            workers::Health::Running(owner) => owner,
            workers::Health::Conflict => return Err(Error::new(Code::Busy, workers::CONFLICT)),
            workers::Health::Down => {
                return Err(Error::new(
                    Code::InvalidState,
                    "local scheduler unavailable",
                ));
            }
        };
        (owner, None)
    } else {
        let (owner, listener) = workers::ensure(env)?;
        if listener.state(env)? != ListenerState::Running {
            return Ok(deferred());
        }
        (owner, Some(listener))
    };
    // A pre-cutover queue-only supervisor used this second fence. Never
    // overwrite its registration, even with a stale heartbeat.
    let fence = runner_lock(home)?.ok_or_else(|| {
        Error::new(
            Code::Busy,
            "queue coordinator already active; inspect queue status before starting",
        )
    })?;
    owner.heartbeat_at = jiff::Timestamp::now().to_string();
    store.write(actor, false, |c| c.set_queue_supervisor(Some(&owner)))?;
    drop(fence);
    let deadline = Instant::now() + START_TIMEOUT;
    let matches_owner = |s: &trk_core::queue::QueueSupervisor| {
        s.pid == owner.pid && s.started_at == owner.started_at && s.host == owner.host
    };
    loop {
        // The public runner snapshot can show a concurrent one-shot instead
        // of the watcher. Only acknowledge this coordinator's registration.
        let (supervisor, pid, failure) = store.read(None, |c| {
            let watcher = c
                .queue_watchers()?
                .into_iter()
                .find(|w| w.pid == owner.pid && w.host == owner.host);
            Ok((
                c.queue_supervisor()?,
                watcher.map(|w| w.pid),
                c.queue_failure()?,
            ))
        })?;
        let still_owned = supervisor.as_ref().is_some_and(matches_owner);
        if !still_owned
            || pid.is_some()
            || failure.is_some_and(|f| f.next_retry_at.is_some())
            || Instant::now() >= deadline
        {
            if let Some(listener) = &listener {
                match listener.state(env)? {
                    ListenerState::Running => (),
                    ListenerState::Draining => return Ok(deferred()),
                    ListenerState::Retired => {
                        // The old listener may have exited before consuming our
                        // handoff. Clear only its registration, not a successor's.
                        store.write(actor, false, |c| {
                            if c.queue_registration()?.as_ref().is_some_and(matches_owner) {
                                c.set_queue_supervisor(None)?;
                            }
                            Ok(())
                        })?;
                        return Ok(deferred());
                    }
                }
            } else if draining_owner()? == Some(owner.pid) {
                return Ok(deferred());
            }
            if !still_owned {
                return Err(Error::new(
                    Code::InvalidState,
                    "queue coordinator exited during startup",
                ));
            }
            return Ok(started(env, pid, &owner.host, false, Some(owner.pid)));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub(super) fn runner_lock(home: &Path) -> Result<Option<File>> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join("queue-runner.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

fn started(
    env: &Env,
    pid: Option<i64>,
    host: &str,
    adopted: bool,
    supervisor_pid: Option<i64>,
) -> Out {
    let log = env.loc.home.dir.join("queue.log");
    Out::Text(
        format!(
            "{} queue runner {} on {host}{}\nlog: {}",
            if adopted { "adopted" } else { "started" },
            pid.map_or_else(|| "pending".to_owned(), |pid| pid.to_string()),
            supervisor_pid.map_or_else(String::new, |pid| format!(" (supervisor {pid})")),
            log.display()
        ),
        json!({"enabled": true, "pid": pid, "supervisor_pid": supervisor_pid, "host": host, "log_path": log, "adopted": adopted}),
    )
}

/// Start cannot re-enable admission while an earlier stop still owns a watch.
pub(crate) fn ensure_startable(env: &Env, c: &trk_core::Ctx<'_>) -> Result<()> {
    let setting = c.queue_setting()?;
    if !setting.enabled
        && (c.queue_supervisor()?.is_some()
            || c.queue_watchers()?
                .iter()
                .any(|w| setting.drains_watch(&w.started_at))
            || runner_lock(&env.loc.home.dir)?.is_none())
    {
        return Err(Error::new(Code::Busy, "queue is still stopping").with_hint(
            "check `trk queue status`; use `trk queue stop --force` to interrupt local checks",
        ));
    }
    Ok(())
}

pub(crate) fn stop(env: &Env, force: bool, pretty: bool) -> Result<Out> {
    let actor = human(env)?;
    let mut store = env.store()?;
    store.conn().pragma_update(None, "synchronous", "FULL")?;
    let targets = {
        let _control = control(env)?;
        store.write(actor, false, |c| c.request_queue_stop())?;
        stop_disabled(env, &mut store, actor, force)?
    };

    let started = Instant::now();
    let mut previous = None;
    let mut last_update = started;
    loop {
        let observation = targets.observe(env, &store, pretty)?;
        if !observation.local {
            return Ok(observation.finish(force, false));
        }
        if force && started.elapsed() >= STOP_TIMEOUT {
            return Ok(observation.finish(force, true));
        }
        if pretty {
            let now = Instant::now();
            let changed = previous.as_ref() != Some(&observation.active);
            if changed || now.duration_since(last_update) >= STOP_UPDATE {
                let mut stderr = std::io::stderr().lock();
                // Closing the progress sink must not undo or shorten the stop.
                if previous.is_none() && !force {
                    let _ = writeln!(
                        stderr,
                        "Queue disabled. To interrupt local checks, run `trk queue stop --force` in another terminal."
                    );
                }
                let _ = writeln!(
                    stderr,
                    "{} ({}s): {} active gate(s){}",
                    if force {
                        "Interrupting queue"
                    } else if changed {
                        "Draining queue"
                    } else {
                        "Still waiting for queue drain"
                    },
                    started.elapsed().as_secs(),
                    observation.active.len(),
                    if observation.active.is_empty() {
                        "; waiting for local watcher shutdown".to_owned()
                    } else {
                        format!(": {}", observation.active.join(", "))
                    }
                );
                let _ = stderr.flush();
                last_update = now;
                previous = Some(observation.active);
            }
        }
        std::thread::sleep(STOP_POLL);
    }
}

/// Commit intent before dispatch. Only the short interruption request runs
/// under the lifecycle lock; observers never hold that lock while waiting.
pub(crate) fn stop_disabled(
    env: &Env,
    store: &mut trk_core::Store,
    actor: &str,
    force: bool,
) -> Result<StopTargets> {
    let is_local = |host: &str| !host.is_empty() && hostname() == Some(host);
    let (local, remote, supervisor) = store.read(None, |c| {
        let setting = c.queue_setting()?;
        let mut local = Vec::new();
        let mut remote = Vec::new();
        for watch in c.queue_watchers()? {
            if !is_local(&watch.host) {
                remote.push(watch);
            } else if setting.drains_watch(&watch.started_at) {
                // A foreground watcher can register after the stop write
                // without taking the lifecycle lock. It is not this stop's target.
                local.push(watch);
            }
        }
        Ok((local, remote, c.queue_supervisor()?))
    })?;
    let (supervisor, remote_supervisor) = match supervisor {
        Some(owner) if is_local(&owner.host) => (Some(owner), None),
        owner => (None, owner),
    };
    if force {
        // Never signal the shared server. Revocation interrupts only its watch.
        let server = crate::server::workers::health(&env.loc.home.dir)?;
        let server_pid = server.identity().map(|s| s.pid);
        if let Some(owner) = &supervisor
            && (server_pid == Some(owner.pid) || local.iter().any(|w| w.pid == owner.pid))
        {
            store.write(actor, false, |c| c.set_queue_supervisor(None))?;
        }
        for watch in &local {
            if Some(watch.pid) != server_pid
                && supervisor.as_ref().is_none_or(|s| s.pid != watch.pid)
            {
                signal(watch.pid, &watch.started_at)?;
            }
        }
    }
    Ok(StopTargets {
        local,
        remote,
        supervisor,
        remote_supervisor,
        releasing: runner_lock(&env.loc.home.dir)?.is_none(),
    })
}

pub(crate) struct StopTargets {
    local: Vec<QueueWatcher>,
    remote: Vec<QueueWatcher>,
    supervisor: Option<QueueSupervisor>,
    remote_supervisor: Option<QueueSupervisor>,
    releasing: bool,
}

impl StopTargets {
    pub(crate) fn observe(
        &self,
        env: &Env,
        store: &trk_core::Store,
        progress: bool,
    ) -> Result<StopObservation> {
        let (local, enabled, unresolved, active) = store.read(None, |c| {
            let watches = c.queue_watchers()?;
            let supervisor = c.queue_supervisor()?;
            let registered = |old: &QueueSupervisor| {
                supervisor.as_ref().is_some_and(|s| {
                    s.pid == old.pid && s.host == old.host && s.started_at == old.started_at
                })
            };
            let local = self.local.iter().any(|w| watches.contains(w))
                || self.supervisor.as_ref().is_some_and(registered);
            let targeted = |pid, host: Option<&str>, started: &str| {
                self.local.iter().any(|w| {
                    w.pid == pid
                        && Some(w.host.as_str()) == host
                        && w.started_at
                            .parse::<jiff::Timestamp>()
                            .ok()
                            .zip(started.parse::<jiff::Timestamp>().ok())
                            .is_some_and(|(watch, lock)| watch <= lock)
                })
            };
            let unresolved = !local
                && c.check_lock()?.is_some_and(|(pid, host, started, _)| {
                    targeted(pid, host.as_deref(), &started)
                });
            let active = if progress && local {
                active_gates(c, targeted)?
            } else {
                Vec::new()
            };
            Ok((local, c.queue_setting()?.enabled, unresolved, active))
        })?;
        // Remote expiry isn't proof of shutdown. Report the remote identities
        // observed when stop was requested, even if the local wait took longer.
        let mut remote = self.remote.clone();
        if let Some(s) = &self.remote_supervisor
            && !remote.iter().any(|w| w.pid == s.pid && w.host == s.host)
        {
            remote.push(QueueWatcher {
                pid: s.pid,
                host: s.host.clone(),
                started_at: s.started_at.clone(),
            });
        }
        let local =
            local || (!enabled && self.releasing && runner_lock(&env.loc.home.dir)?.is_none());
        Ok(StopObservation {
            local,
            enabled,
            unresolved,
            remote,
            active,
        })
    }
}

pub(crate) fn active_gates(
    c: &trk_core::Ctx<'_>,
    targeted: impl FnOnce(i64, Option<&str>, &str) -> bool,
) -> Result<Vec<String>> {
    let Some(runner) = c
        .queue_runner()?
        .filter(|r| targeted(r.pid, r.host.as_deref(), &r.started_at))
        .filter(|r| !r.running.is_empty())
    else {
        return Ok(Vec::new());
    };
    let executions = c.executions()?;
    let mut active = Vec::with_capacity(runner.running.len());
    for running in &runner.running {
        let stage = executions
            .iter()
            .find(|e| {
                e.owner.pid == runner.pid
                    && e.owner.wait_id == running.wait_id
                    && e.issue_id == running.issue_id
            })
            .map_or("running", |e| e.phase.as_str());
        active.push(format!("{} ({stage})", running.issue_id));
    }
    active.sort_unstable();
    Ok(active)
}

pub(crate) struct StopObservation {
    local: bool,
    enabled: bool,
    unresolved: bool,
    remote: Vec<QueueWatcher>,
    active: Vec<String>,
}

impl StopObservation {
    pub(crate) fn receipt(&self, force: bool, timed_out: bool) -> Value {
        let outcome = if timed_out {
            "timeout"
        } else if self.local && force {
            "interrupting"
        } else if self.local {
            "draining"
        } else if self.enabled {
            "restarted"
        } else if self.unresolved {
            "incomplete"
        } else if !self.remote.is_empty() {
            "remote"
        } else {
            "stopped"
        };
        json!({
            "enabled": self.enabled,
            "stopped": !self.enabled && !self.local && !self.unresolved && self.remote.is_empty(),
            "outcome": outcome,
            "force_requested": force,
            "remote": self.remote,
        })
    }

    fn finish(self, force: bool, timed_out: bool) -> Out {
        let mut text = if timed_out {
            "queue disabled; timed out waiting for local runner to stop".to_owned()
        } else if self.enabled {
            "queue was enabled again by a concurrent start".to_owned()
        } else if self.unresolved {
            "queue disabled; local watcher is gone but its queue lock remains. Inspect `trk queue status` and `trk queue locks`.".to_owned()
        } else if force {
            "queue disabled; local runner stopped (force requested)".to_owned()
        } else {
            "queue disabled; local runner stopped".to_owned()
        };
        for watch in &self.remote {
            let _ = write!(
                text,
                "\nremote runner {} on {} not signalled; shutdown not confirmed",
                watch.pid, watch.host
            );
        }
        Out::Text(text, self.receipt(force, timed_out))
    }
}

fn signal(pid: i64, started_at: &str) -> Result<()> {
    // Recheck birth time immediately before signalling; never kill a reused pid.
    if pid <= 0 || !process_started_before(pid, started_at) {
        return Ok(());
    }
    let pid = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .ok_or_else(|| Error::new(Code::InvalidState, "invalid queue process pid"))?;
    match rustix::process::kill_process(pid, rustix::process::Signal::TERM) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(error) => Err(std::io::Error::from(error).into()),
    }
}

pub(crate) fn log(env: &Env, follow: bool, lines: usize) -> Result<Out> {
    let path = env.loc.home.dir.join("queue.log");
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !follow => {
            return Ok(Out::Silent(Value::Null));
        }
        Err(error) => return Err(error.into()),
    };
    // Read backwards in fixed blocks: -n 0 and a small tail never load the log.
    let length = file.metadata()?.len();
    let mut position = length;
    let mut count = 0;
    let mut start = length;
    let mut buffer = [0; 8192];
    while position > 0 && lines > 0 {
        let size =
            usize::try_from(position.min(buffer.len() as u64)).map_err(std::io::Error::other)?;
        position -= size as u64;
        file.seek(SeekFrom::Start(position))?;
        file.read_exact(&mut buffer[..size])?;
        for index in (0..size).rev() {
            let offset = position + index as u64;
            if buffer[index] == b'\n' && offset + 1 != length {
                count += 1;
                if count == lines {
                    start = offset + 1;
                    break;
                }
            }
            start = offset;
        }
        if count == lines {
            break;
        }
    }
    file.seek(SeekFrom::Start(start))?;
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    std::io::copy(&mut file, &mut out)?;
    out.flush()?;
    if follow {
        let interrupt = super::Interrupt::new()?;
        loop {
            interrupt.check()?;
            if file.metadata()?.len() < file.stream_position()? {
                file.rewind()?;
            }
            std::io::copy(&mut file, &mut out)?;
            out.flush()?;
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(Out::Silent(Value::Null))
}
