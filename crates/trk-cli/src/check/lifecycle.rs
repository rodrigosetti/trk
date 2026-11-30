//! CLI-owned lifecycle; the condition queue lock still serializes actual work.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use trk_core::config::parse_duration;
use trk_core::error::{Code, Error, Result};
use trk_core::model::ActorId;
use trk_core::system::{hostname, process_started_before};

use crate::env::{Env, git_exclude};
use crate::render::Out;

pub(super) const MANAGED_PID: &str = "_TRK_QUEUE_MANAGED_PID";
const LOG_CAP: u64 = 1024 * 1024;
const START_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_TIMEOUT: Duration = Duration::from_secs(8);

fn human(env: &Env) -> Result<&str> {
    let actor = env.actor()?;
    if !matches!(ActorId::parse(actor)?, ActorId::Human { .. }) {
        return Err(Error::new(
            Code::NotPermitted,
            "only a human may start or stop the queue",
        )
        .with_hint("ask the human to run `trk queue start` or `trk queue stop`"));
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

fn exclude_runtime(env: &Env) {
    for name in ["queue.log", "queue-control.lock", "queue-failure.json"] {
        if let Ok(path) = env.dir.join(name).strip_prefix(&env.root) {
            git_exclude(&env.root, &format!("/{}", path.display()));
        }
    }
}

// Never unlink this file: concurrent callers must lock the same inode. Rust's
// File is close-on-exec, so a spawned runner cannot retain the control lock.
fn control(env: &Env) -> Result<File> {
    exclude_runtime(env);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(env.dir.join("queue-control.lock"))?;
    loop {
        // SAFETY: flock borrows this owned descriptor for the duration of the call.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(file);
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error.into());
        }
    }
}

/// Truncate in place: detached stdout/stderr and log followers retain the inode
/// across passes and exec. Append mode prevents holes after truncation.
pub(super) fn bound_log(dir: &Path) -> std::io::Result<()> {
    let path = dir.join("queue.log");
    match std::fs::metadata(&path) {
        Ok(metadata) if metadata.len() > LOG_CAP => {
            OpenOptions::new().write(true).open(path)?.set_len(0)
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub(super) fn failure(env: &Env, message: &str) -> Result<()> {
    exclude_runtime(env);
    let value = json!({"at": jiff::Timestamp::now().to_string(), "message": message});
    // Atomic replacement keeps concurrent read-only status calls consistent.
    let mut file = tempfile::NamedTempFile::new_in(&env.dir)?;
    serde_json::to_writer(&mut file, &value)?;
    file.persist(env.dir.join("queue-failure.json"))
        .map_err(|e| e.error)?;
    Ok(())
}

pub(crate) fn status(env: &Env) -> Result<Out> {
    let queue = env.store()?.read(None, |c| c.queue())?;
    let mut data = serde_json::to_value(&queue)?;
    data["log_path"] = json!(env.dir.join("queue.log"));
    data["last_failure"] = match File::open(env.dir.join("queue-failure.json")) {
        Ok(file) => serde_json::from_reader(file)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Value::Null,
        Err(error) => return Err(error.into()),
    };
    let mut text = format!(
        "queue: {} (enabled: {})",
        data["status"].as_str().unwrap(),
        queue.setting.enabled
    );
    if let Some(runner) = queue.runner {
        text.push_str(&format!("\npid: {}\nhost: {}\nstarted: {}\nheartbeat: {}\nlast pass started: {}\nlast pass finished: {}\nnext pass: {}",
            runner.pid, runner.host.as_deref().unwrap_or("?"), runner.started_at, runner.heartbeat_at,
            runner.last_pass_started_at.as_deref().unwrap_or("-"),
            runner.last_pass_finished_at.as_deref().unwrap_or("-"),
            runner.next_pass_at.as_deref().unwrap_or("-")));
    }
    text.push_str(&format!("\nlog: {}", env.dir.join("queue.log").display()));
    if !data["last_failure"].is_null() {
        text.push_str(&format!(
            "\nlast failure: {} ({})",
            data["last_failure"]["message"].as_str().unwrap_or("?"),
            data["last_failure"]["at"].as_str().unwrap_or("?")
        ));
    }
    Ok(Out::Text(text, data))
}

pub(crate) fn start(env: &Env, pause: &str, no_gc: bool) -> Result<Out> {
    let actor = human(env)?;
    parse_duration(pause)?;
    let _control = control(env)?;
    let mut store = env.store()?;
    store.write(actor, false, |c| c.set_queue_enabled(true))?;
    if let Some(watch) = store
        .read(None, |c| c.queue_watchers())?
        .into_iter()
        .find(|watch| !watch.host.is_empty() && hostname() == Some(watch.host.as_str()))
    {
        return started(env, watch.pid, &watch.host, true);
    }
    bound_log(&env.dir)?;
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(env.dir.join("queue.log"))?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .current_dir(&env.root)
        .args([
            "--as", actor, "--format", "pretty", "queue", "run", "--watch", pause,
        ])
        .env("TRK_DIR", env.dir_env())
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    if no_gc {
        command.arg("--no-gc");
    }
    // SAFETY: setsid is async-signal-safe; no allocation or locks in the child.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    let pid = i64::from(child.id());
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if let Some(exit) = child.try_wait()? {
            let message = format!(
                "queue runner exited during startup: {exit}; see {}",
                env.dir.join("queue.log").display()
            );
            failure(env, &message)?;
            return Err(Error::new(Code::InvalidState, message));
        }
        if let Some(watch) = store
            .read(None, |c| c.queue_watchers())?
            .into_iter()
            .find(|watch| watch.pid == pid && hostname() == Some(watch.host.as_str()))
        {
            return started(env, pid, &watch.host, false);
        }
        if Instant::now() >= deadline {
            // A delayed child must remain adoptable after releasing the control
            // lock. Publish its real identity; registration refreshes this same
            // row when startup completes, and a crash is filtered as down.
            store.write(actor, false, |c| {
                c.check_watch_register(pid, hostname())?;
                c.check_watch_pause(pid, hostname(), parse_duration(pause)?.as_secs().max(1))
            })?;
            return started(env, pid, hostname().unwrap_or(""), false);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn started(env: &Env, pid: i64, host: &str, adopted: bool) -> Result<Out> {
    let log = env.dir.join("queue.log");
    Ok(Out::Text(
        format!(
            "{} queue runner {pid} on {host}\nlog: {}",
            if adopted { "adopted" } else { "started" },
            log.display()
        ),
        json!({"enabled": true, "pid": pid, "host": host, "log_path": log, "adopted": adopted}),
    ))
}

pub(crate) fn stop(env: &Env) -> Result<Out> {
    let actor = human(env)?;
    let _control = control(env)?;
    let mut store = env.store()?;
    store.write(actor, false, |c| c.set_queue_enabled(false))?;
    let watches = store.read(None, |c| c.queue_watchers())?;
    let (local, remote): (Vec<_>, Vec<_>) = watches
        .into_iter()
        .partition(|watch| !watch.host.is_empty() && hostname() == Some(watch.host.as_str()));
    for watch in &local {
        // Recheck birth time immediately before signalling; never kill a reused pid.
        if process_started_before(watch.pid, &watch.started_at) {
            let pid = i32::try_from(watch.pid)
                .map_err(|_| Error::new(Code::InvalidState, "invalid queue runner pid"))?;
            // SAFETY: only a verified local positive runner pid is signalled.
            if unsafe { libc::kill(pid, libc::SIGTERM) } == -1 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(error.into());
                }
            }
        }
    }
    let deadline = Instant::now() + STOP_TIMEOUT;
    let stopped = loop {
        let remaining = store.read(None, |c| c.queue_watchers())?;
        if !remaining.iter().any(|watch| {
            local.iter().any(|old| {
                old.pid == watch.pid && old.host == watch.host && old.started_at == watch.started_at
            })
        }) {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        std::thread::sleep(Duration::from_millis(25));
    };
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
        text.push_str(&format!(
            "\nremote runner {} on {} not signalled; exits at its next pass boundary",
            watch.pid, watch.host
        ));
    }
    Ok(Out::Text(
        text,
        json!({"enabled": false, "stopped": stopped && remote.is_empty(), "outcome": outcome, "remote": remote}),
    ))
}

pub(crate) fn log(env: &Env, follow: bool, lines: usize) -> Result<Out> {
    let path = env.dir.join("queue.log");
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !follow => {
            return Ok(Out::Silent(Value::Null));
        }
        Err(error) => return Err(error.into()),
    };
    // Read backwards in fixed blocks: -n 0 and a small tail never load the log.
    let end = file.metadata()?.len();
    let mut position = end;
    let mut count = 0;
    let mut start = end;
    let mut buffer = [0; 8192];
    while position > 0 && lines > 0 {
        let size = position.min(buffer.len() as u64) as usize;
        position -= size as u64;
        file.seek(SeekFrom::Start(position))?;
        file.read_exact(&mut buffer[..size])?;
        for index in (0..size).rev() {
            let offset = position + index as u64;
            if buffer[index] == b'\n' && offset + 1 != end {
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
