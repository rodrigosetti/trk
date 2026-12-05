//! One project supervisor; dispatch never shares the serialized condition lock.

use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;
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

struct Admission {
    name: String,
    child: Child,
    started_at: jiff::Timestamp,
}

/// Drop also handles errors in the supervisor: never abandon a live child.
struct Supervisor<'a> {
    env: &'a Env,
    store: trk_core::Store,
    identity: QueueSupervisor,
    child: Option<Child>,
    admission: Option<Admission>,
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
        .env_remove("TRK_RUN_ID")
        .env_remove("TRK_AUTHORITY_GENERATION")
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

fn admission(env: &Env, name: &str) -> Result<Child> {
    // A short-lived child reloads current worker/launcher configuration. It has
    // no condition lock, so slow verification cannot delay dispatch.
    Ok(Command::new(std::env::current_exe()?)
        .current_dir(&env.root)
        .args([
            "--as",
            env.actor()?,
            "--format",
            "pretty",
            "worker",
            "admit",
            name,
        ])
        .env("TRK_DIR", env.dir_env())
        .env_remove("TRK_RUN_ID")
        .env_remove("TRK_AUTHORITY_GENERATION")
        .stdin(Stdio::null())
        .spawn()?)
}

pub(crate) fn run(env: &Env) -> Result<Out> {
    super::lifecycle::human(env)?;
    let interrupt = super::Interrupt::new()?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(env.dir.join("queue-supervisor.lock"))?;
    // SAFETY: the owned descriptor retains sole project supervision.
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
        admission: None,
        _lock: lock,
    };
    supervisor.heartbeat()?;
    let mut backoff = Backoff {
        failures: supervisor
            .store
            .read(None, |c| c.queue_failure())?
            .map_or(0, |failure| failure.consecutive_failures),
    };
    let mut started = Instant::now();
    let mut started_at = jiff::Timestamp::now();
    let heartbeat_interval = Duration::from_secs(CHECK_WATCH_HEARTBEAT_SECS);
    let mut heartbeat_at = Instant::now() + heartbeat_interval;
    let mut poll_at = Instant::now();
    let mut last_worker = String::new();
    let mut stopping = false;
    loop {
        stopping |= interrupt.check().is_err();
        if stopping {
            supervisor.stop_child();
            // Stop promptly even when idle polling is deferred. Already admitted
            // sessions finish their launch instead of being cancelled.
            if supervisor.admission.is_none() {
                break;
            }
        }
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

        if let Some(current) = supervisor.admission.as_mut()
            && let Some(exit) = current.child.try_wait()?
        {
            let current = supervisor.admission.take().unwrap();
            let setting = supervisor
                .store
                .read(None, |c| c.worker_setting(&current.name))?;
            // The child records launch errors with their useful diagnostic.
            // Crashes/spawn failures are recorded here instead.
            let recorded = setting.last_failure.as_ref().is_some_and(|failure| {
                failure
                    .at
                    .parse::<jiff::Timestamp>()
                    .is_ok_and(|at| at >= current.started_at)
            });
            if !exit.success() && !recorded {
                crate::worker::record_failure(
                    env,
                    &current.name,
                    format!("worker admission exited unexpectedly: {exit}"),
                    exit.code(),
                    exit.signal(),
                )?;
            }
        }
        let (enabled, workers) = supervisor.store.read(None, |c| {
            Ok((c.queue_setting()?.enabled, c.worker_settings()?))
        })?;
        if stopping {
            continue;
        }
        if !enabled
            && !workers.iter().any(|worker| worker.enabled)
            && supervisor.admission.is_none()
        {
            // Serialize idle exit with start: it must either adopt a supervisor
            // that will observe its intent, or create one after identity clears.
            let Some(_control) = super::lifecycle::try_control(env)? else {
                // A stop holds this lock while waiting for us; never wait on it.
                continue;
            };
            let desired = supervisor.store.read(None, |c| {
                Ok(c.queue_setting()?.enabled || c.worker_settings()?.iter().any(|w| w.enabled))
            })?;
            if !desired {
                drop(supervisor);
                return Ok(Out::Silent(json!({"supervisor_stopped": true})));
            }
            continue;
        }

        let failure = if let Some(child) = supervisor.child.as_mut() {
            if let Some(exit) = child.try_wait()? {
                supervisor.child.take();
                if !enabled {
                    None
                } else {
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
                }
            } else {
                None
            }
        } else if enabled
            && !supervisor
                .store
                .read(None, |c| c.queue_failure())?
                .and_then(|failure| failure.next_retry_at)
                .and_then(|at| at.parse::<jiff::Timestamp>().ok())
                .is_some_and(|at| at > jiff::Timestamp::now())
            && supervisor
                .store
                .read(None, |c| c.queue_watchers())?
                .is_empty()
        {
            if supervisor
                .store
                .read(None, |c| c.queue_failure())?
                .is_none_or(|failure| failure.next_retry_at.is_none())
            {
                backoff.failures = 0;
            }
            started = Instant::now();
            started_at = jiff::Timestamp::now();
            let (pause, no_gc) = supervisor.store.read(None, |c| c.queue_watch_options())?;
            match worker(env, &pause, no_gc)?.spawn() {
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
        if supervisor.admission.is_none() {
            let eligible = || {
                workers
                    .iter()
                    .filter(|worker| worker.enabled && !crate::worker::retry_pending(worker))
            };
            if let Some(next) = eligible()
                .find(|worker| worker.name > last_worker)
                .or_else(|| eligible().next())
            {
                last_worker.clone_from(&next.name);
                let admission_started = jiff::Timestamp::now();
                match admission(env, &next.name) {
                    Ok(child) => {
                        supervisor.admission = Some(Admission {
                            name: next.name.clone(),
                            child,
                            started_at: admission_started,
                        })
                    }
                    Err(error) => crate::worker::record_failure(
                        env,
                        &next.name,
                        format!("could not start worker admission: {error}"),
                        None,
                        None,
                    )?,
                }
            }
        }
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
