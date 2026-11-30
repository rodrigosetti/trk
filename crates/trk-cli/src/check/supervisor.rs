//! One managed watcher child, with durable diagnostics and bounded restart delay.

use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;
use trk_core::config::parse_duration;
use trk_core::error::Result;
use trk_core::ops::CHECK_WATCH_HEARTBEAT_SECS;
use trk_core::queue::{QueueFailure, QueueSupervisor};
use trk_core::system::hostname;

use crate::env::Env;
use crate::render::Out;

const POLL: Duration = Duration::from_secs(1);
const SHUTDOWN_POLL: Duration = Duration::from_millis(100);
const STABLE: Duration = Duration::from_secs(300);
const MAX_BACKOFF: Duration = Duration::from_secs(300);

#[derive(Default)]
struct Backoff {
    failures: u32,
}

impl Backoff {
    fn failed(&mut self, uptime: Duration) -> Duration {
        if uptime >= STABLE {
            self.failures = 0;
        }
        self.failures = self.failures.saturating_add(1);
        Duration::from_secs(10 * (1_u64 << (self.failures - 1).min(5))).min(MAX_BACKOFF)
    }
}

/// Drop also handles errors in the supervisor: never abandon a live child.
struct Supervisor<'a> {
    env: &'a Env,
    store: trk_core::Store,
    identity: QueueSupervisor,
    child: Option<Child>,
    _lock: File,
}

impl Supervisor<'_> {
    fn stop_child(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        // SAFETY: the unreaped Child owns this positive pid, so it cannot be reused.
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
        let deadline = Instant::now() + super::lifecycle::STOP_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(SHUTDOWN_POLL),
                _ => break,
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    fn project_exists(&self) -> bool {
        self.env.root.is_dir() && self.env.dir.is_dir() && self.env.dir.join("trk.db").is_file()
    }

    fn heartbeat(&mut self) -> Result<()> {
        self.identity.heartbeat_at = jiff::Timestamp::now().to_string();
        self.store.write(self.env.actor()?, false, |c| {
            c.set_queue_supervisor(Some(&self.identity))
        })
    }
}

impl Drop for Supervisor<'_> {
    fn drop(&mut self) {
        self.stop_child();
        // Do not reopen a removed project or recreate its runtime files.
        if self.project_exists()
            && let Err(error) = self
                .store
                .write(self.env.actor().unwrap_or(""), false, |c| {
                    c.set_queue_supervisor(None)?;
                    c.clear_queue_retry()
                })
        {
            eprintln!("trk queue: supervisor cleanup failed: {error}");
        }
    }
}

fn worker(env: &Env, pause: &str, no_gc: bool) -> Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .current_dir(&env.root)
        .args([
            "--as",
            env.actor()?,
            "--format",
            "pretty",
            "queue",
            "run",
            "--watch",
            pause,
        ])
        .env("TRK_DIR", env.dir_env())
        .env(
            super::lifecycle::SUPERVISOR_PID,
            std::process::id().to_string(),
        )
        .stdin(Stdio::null());
    if no_gc {
        command.arg("--no-gc");
    }
    // Separate session keeps child signal handling independent of the supervisor.
    // SAFETY: setsid is async-signal-safe and this closure allocates nothing.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(command)
}

pub(crate) fn run(env: &Env, pause: &str, no_gc: bool) -> Result<Out> {
    super::lifecycle::human(env)?;
    parse_duration(pause)?;
    let interrupt = super::Interrupt::new()?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(env.dir.join("queue-supervisor.lock"))?;
    // A second supervisor must never contend for the same project's children.
    // SAFETY: flock borrows the owned descriptor retained until supervisor exit.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == -1 {
        return Err(std::io::Error::last_os_error().into());
    }
    let now = jiff::Timestamp::now().to_string();
    let mut supervisor = Supervisor {
        env,
        store: env.store()?,
        identity: QueueSupervisor {
            pid: i64::from(std::process::id()),
            host: hostname().unwrap_or("").to_owned(),
            started_at: now.clone(),
            heartbeat_at: now,
        },
        child: None,
        _lock: lock,
    };
    supervisor
        .store
        .write(env.actor()?, false, |c| c.clear_queue_retry())?;
    supervisor.heartbeat()?;
    let mut backoff = Backoff::default();
    let mut retry_at = Instant::now();
    let mut started = Instant::now();
    let mut started_at = jiff::Timestamp::now();
    let heartbeat_interval = Duration::from_secs(CHECK_WATCH_HEARTBEAT_SECS);
    let mut heartbeat_at = Instant::now() + heartbeat_interval;
    let mut poll_at = Instant::now();
    loop {
        if interrupt.check().is_err() {
            break;
        }
        // Signals stay responsive without probing the child, paths, or SQLite.
        if Instant::now() < poll_at {
            std::thread::sleep(SHUTDOWN_POLL);
            continue;
        }
        poll_at = Instant::now() + POLL;
        if !supervisor.project_exists() {
            break;
        }
        if Instant::now() >= heartbeat_at {
            supervisor.heartbeat()?;
            heartbeat_at = Instant::now() + heartbeat_interval;
        }
        super::lifecycle::bound_log(&env.dir)?;
        let failure = if let Some(child) = supervisor.child.as_mut() {
            if let Some(exit) = child.try_wait()? {
                supervisor.child.take();
                // Disable is a graceful boundary, including an exit racing it.
                if !supervisor.store.read(None, |c| c.queue_setting())?.enabled {
                    break;
                }
                let previous = supervisor.store.read(None, |c| c.queue_failure())?;
                let message = previous
                    .filter(|f| {
                        f.at.parse::<jiff::Timestamp>()
                            .is_ok_and(|at| at >= started_at)
                    })
                    .map_or_else(
                        || format!("queue runner exited unexpectedly: {exit}"),
                        |f| f.message,
                    );
                Some((message, exit.code(), exit.signal()))
            } else {
                None
            }
        } else if !supervisor.store.read(None, |c| c.queue_setting())?.enabled {
            break;
        } else if Instant::now() >= retry_at {
            started = Instant::now();
            started_at = jiff::Timestamp::now();
            match worker(env, pause, no_gc)?.spawn() {
                Ok(child) => {
                    supervisor.child = Some(child);
                    supervisor
                        .store
                        .write(env.actor()?, false, |c| c.clear_queue_retry())?;
                    None
                }
                Err(error) => Some((format!("could not start queue runner: {error}"), None, None)),
            }
        } else {
            None
        };
        if let Some((message, exit, signal)) = failure {
            let delay = backoff.failed(started.elapsed());
            retry_at = Instant::now() + delay;
            let now = jiff::Timestamp::now();
            let failure = QueueFailure {
                at: now.to_string(),
                message,
                exit,
                signal,
                consecutive_failures: backoff.failures,
                next_retry_at: Some(
                    (now + jiff::SignedDuration::from_secs(delay.as_secs() as i64)).to_string(),
                ),
            };
            eprintln!(
                "trk queue: {}; restarting in {}s after {} failures",
                failure.message,
                delay.as_secs(),
                backoff.failures
            );
            supervisor
                .store
                .write(env.actor()?, false, |c| c.record_queue_failure(&failure))?;
        }
        std::thread::sleep(SHUTDOWN_POLL);
    }
    Ok(Out::Silent(json!({"supervisor_stopped": true})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_and_caps_at_five_minutes() {
        let mut backoff = Backoff::default();
        for seconds in [10, 20, 40, 80, 160, 300, 300, 300] {
            assert_eq!(backoff.failed(Duration::ZERO), Duration::from_secs(seconds));
        }
        assert_eq!(backoff.failures, 8);
        backoff.failures = u32::MAX;
        assert_eq!(backoff.failed(Duration::ZERO), MAX_BACKOFF);
    }

    #[test]
    fn stable_period_resets_the_consecutive_failure_count() {
        let mut backoff = Backoff::default();
        assert_eq!(backoff.failed(Duration::ZERO), Duration::from_secs(10));
        assert_eq!(
            backoff.failed(STABLE - Duration::from_nanos(1)),
            Duration::from_secs(20)
        );
        assert_eq!(backoff.failed(STABLE), Duration::from_secs(10));
        assert_eq!(backoff.failures, 1);
        assert_eq!(backoff.failed(Duration::ZERO), Duration::from_secs(20));
    }
}
