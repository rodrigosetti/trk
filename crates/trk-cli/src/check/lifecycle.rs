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
use trk_core::system::{hostname, process_started_before};

use crate::env::Env;
use crate::render::Out;

pub(super) const MANAGED_PID: &str = "_TRK_QUEUE_MANAGED_PID";
const LOG_CAP: u64 = 1024 * 1024;
const START_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_TIMEOUT: Duration = Duration::from_secs(8);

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
    use crate::server::workers;
    let state = store.read(None, |c: &trk_core::Ctx<'_>| c.queue())?;
    if let Some(supervisor) = state.supervisor {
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
        return Ok(started(env, Some(watch.pid), &watch.host, true, None));
    }
    bound_log(&env.loc.home.dir)?;
    if !in_server {
        workers::ensure(env)?;
    }
    let home = &env.loc.home.dir;
    let mut owner = match workers::health(home)? {
        workers::Health::Running(owner) => owner,
        workers::Health::Conflict => return Err(Error::new(Code::Busy, workers::CONFLICT)),
        workers::Health::Down => {
            return Err(Error::new(
                Code::InvalidState,
                "local scheduler unavailable",
            ));
        }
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
        if !supervisor.is_some_and(|s| s.pid == owner.pid && s.started_at == owner.started_at) {
            return Err(Error::new(
                Code::InvalidState,
                "queue coordinator exited during startup",
            ));
        }
        if pid.is_some()
            || failure.is_some_and(|f| f.next_retry_at.is_some())
            || Instant::now() >= deadline
        {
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

pub(crate) fn stop(env: &Env) -> Result<Out> {
    let actor = human(env)?;
    let _control = control(env)?;
    let mut store = env.store()?;
    store.write(actor, false, |c| c.set_queue_enabled(false))?;
    stop_disabled(env, &mut store, actor)
}

/// Caller holds the lifecycle lock and has committed disabled queue intent.
pub(crate) fn stop_disabled(env: &Env, store: &mut trk_core::Store, actor: &str) -> Result<Out> {
    let watches = store.read(None, |c: &trk_core::Ctx<'_>| c.queue_watchers())?;
    let (local, remote): (Vec<_>, Vec<_>) = watches
        .into_iter()
        .partition(|watch| !watch.host.is_empty() && hostname() == Some(watch.host.as_str()));
    // Never signal the shared server. Revocation interrupts only its watch;
    // foreground watchers have their own process and signal handlers.
    let server = crate::server::workers::health(&env.loc.home.dir)?;
    let server_pid = server.identity().map(|s| s.pid);
    let supervisor = store
        .read(None, |c: &trk_core::Ctx<'_>| c.queue_registration())?
        .filter(|s| hostname() == Some(s.host.as_str()));
    if let Some(owner) = &supervisor
        && !owner.host.is_empty()
        && (server_pid == Some(owner.pid) || local.iter().any(|w| w.pid == owner.pid))
    {
        store.write(actor, false, |c| c.set_queue_supervisor(None))?;
    }
    for watch in &local {
        if Some(watch.pid) == server_pid || supervisor.as_ref().is_some_and(|s| s.pid == watch.pid)
        {
            continue;
        }
        signal(watch.pid, &watch.started_at)?;
    }
    let deadline = Instant::now() + STOP_TIMEOUT;
    let stopped = loop {
        let remaining = store.read(None, |c: &trk_core::Ctx<'_>| c.queue_watchers())?;
        let supervisor_alive = store
            .read(None, |c: &trk_core::Ctx<'_>| c.queue_supervisor())?
            .is_some_and(|s| {
                supervisor
                    .as_ref()
                    .is_some_and(|old| old.pid == s.pid && old.started_at == s.started_at)
            });
        let releasing = supervisor
            .as_ref()
            .is_some_and(|s| Some(s.pid) == server_pid)
            && runner_lock(&env.loc.home.dir)?.is_none();
        if !supervisor_alive
            && !releasing
            && !remaining.iter().any(|watch| {
                local.iter().any(|old| {
                    old.pid == watch.pid
                        && old.host == watch.host
                        && old.started_at == watch.started_at
                })
            })
        {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    if stopped {
        store.write(actor, false, |c| c.clear_queue_retry())?;
    }
    let outcome = if !stopped {
        "timeout"
    } else if !remote.is_empty() {
        "remote"
    } else {
        "stopped"
    };
    let mut text = if stopped {
        "queue disabled; local runner stopped".to_owned()
    } else {
        "queue disabled; timed out waiting for local runner to stop".to_owned()
    };
    for watch in &remote {
        let _ = write!(
            text,
            "\nremote runner {} on {} not signalled; exits at its next pass boundary",
            watch.pid, watch.host
        );
    }
    Ok(Out::Text(
        text,
        json!({"enabled": false, "stopped": stopped && remote.is_empty(), "outcome": outcome, "remote": remote}),
    ))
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
