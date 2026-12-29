//! Each local listener resumes human-enabled checks. Registration identifies
//! the current coordinator for stop and heartbeat, not permission to enable.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use tokio::sync::watch::Receiver;
use trk_core::ops::CHECK_WATCH_HEARTBEAT_SECS;
use trk_core::queue::{QueueFailure, QueueSupervisor};
use trk_core::system::hostname;
use trk_core::{Code, Error, Result, Store, StoreOpts};

use super::{CheckArgs, Interrupt, WatchRuntime, lifecycle, watch_loop};
use crate::env::{Env, Location};
use crate::render::{Format, Renderer};

const POLL: Duration = Duration::from_millis(250);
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

fn current(loc: &Location, database: (u64, u64), shutdown: &Receiver<bool>) -> bool {
    shutdown.has_changed().is_ok()
        && !*shutdown.borrow()
        && loc
            .home
            .db
            .metadata()
            .is_ok_and(|m| (m.dev(), m.ino()) == database)
}

fn matches(owner: &QueueSupervisor, started: &str) -> bool {
    owner.pid == i64::from(std::process::id())
        && owner.host == hostname().unwrap_or("")
        && owner.started_at == started
}

fn activation(
    loc: &Location,
    reader: &Store,
    started: &str,
    current: impl Fn() -> bool,
) -> Result<Option<(QueueSupervisor, File, Store)>> {
    use crate::server::workers;

    let home = &loc.home.dir;
    let setting = reader.read(None, |c: &trk_core::Ctx<'_>| c.queue_setting())?;
    if !setting.enabled {
        return Ok(None);
    }
    // Explicit start holds control while waiting for our watch to register.
    // Consume its handoff without waiting on the very same lock.
    if let Some(owner) = reader.read(None, |c: &trk_core::Ctx<'_>| c.queue_registration())?
        && matches(&owner, started)
    {
        let Some(lock) = lifecycle::runner_lock(home)? else {
            return Ok(None);
        };
        let store = Store::open(&loc.home.db, StoreOpts::default())?;
        return Ok(Some((owner, lock, store)));
    }

    // Reconcile only under the local listener's migration fence. Don't wait
    // for a competing control: a worker or queue start may be starting us.
    let Some(_control) = lifecycle::try_control(home)? else {
        return Ok(None);
    };
    let workers::Health::Running(mut owner) = workers::health(home)? else {
        return Ok(None);
    };
    if !matches(&owner, started) {
        return Ok(None);
    }
    let Some(lock) = lifecycle::runner_lock(home)? else {
        return Ok(None);
    };
    // A one-shot pass owns the gate lock, not the watch. Never replace a
    // live local or remote watch or supervisor, including a retrying one.
    if reader.read(None, |c| {
        Ok(c.queue_supervisor()?.is_some() || !c.queue_watchers()?.is_empty())
    })? {
        return Ok(None);
    }
    let actor = setting
        .set_by
        .as_deref()
        .ok_or_else(|| Error::new(Code::InvalidState, "queue has no operator"))?;
    owner.heartbeat_at = jiff::Timestamp::now().to_string();
    let mut store = Store::open(&loc.home.db, StoreOpts::default())?;
    let registered = store.write(actor, false, |c| {
        if !current() || c.queue_setting()? != setting {
            return Ok(false);
        }
        c.set_queue_supervisor(Some(&owner))?;
        Ok(true)
    })?;
    Ok(registered.then_some((owner, lock, store)))
}

pub(crate) fn serve(
    loc: &Location,
    database: (u64, u64),
    started: &str,
    shutdown: &Receiver<bool>,
    interrupt: &Arc<AtomicUsize>,
) {
    let open = || Store::open_read_only(&loc.home.db, StoreOpts::default());
    while current(loc, database, shutdown) {
        let result = (|| -> Result<()> {
            let reader = open()?;
            let active = || current(loc, database, shutdown);
            while active() {
                if let Some((owner, _lock, mut store)) = activation(loc, &reader, started, active)?
                {
                    coordinate(&mut store, loc, database, owner, shutdown, interrupt)?;
                }
                thread::sleep(POLL);
            }
            Ok(())
        })();
        if let Err(error) = result {
            eprintln!("trk queue coordinator: {error}");
            thread::sleep(POLL);
        }
    }
}

fn log(home: &std::path::Path) -> Result<File> {
    lifecycle::bound_log(home)?;
    Ok(OpenOptions::new()
        .create(true)
        .append(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(home.join("queue.log"))?)
}

// Build the installation catalog on the queue thread. Neither the browser
// principal nor the caller that happened to start the server is a gate actor.
fn run(
    actor: &str,
    pause: String,
    no_gc: bool,
    signal: Arc<AtomicUsize>,
    server_signal: Arc<AtomicUsize>,
    drain: &Receiver<bool>,
) -> Result<()> {
    let env = Env::installation(&crate::Global {
        actor: Some(actor.to_owned()),
        ..Default::default()
    })?;
    lifecycle::human(&env)?;
    let mut output = log(&env.loc.home.dir)?;
    let mut diagnostics = output.try_clone()?;
    let interrupt = Interrupt {
        signal,
        server_signal: Some(server_signal),
        handlers: Vec::new(),
    };
    interrupt.check()?;
    watch_loop(
        &env,
        CheckArgs {
            id: None,
            all: false,
            watch: Some(Some(pause)),
            dry_run: false,
            no_gc,
        },
        Vec::new(),
        &Renderer {
            format: Format::Pretty,
            color: false,
        },
        WatchRuntime {
            interrupt: &interrupt,
            executable: None,
            drain: Some(drain),
            output: &mut output,
            diagnostics: &mut diagnostics,
        },
    )?;
    Ok(())
}

fn coordinate(
    store: &mut Store,
    loc: &Location,
    database: (u64, u64),
    mut owner: QueueSupervisor,
    shutdown: &Receiver<bool>,
    signal: &Arc<AtomicUsize>,
) -> Result<()> {
    let home = &loc.home.dir;
    let admitting = || current(loc, database, shutdown);
    let (setting, failure) = store.read(None, |c| Ok((c.queue_setting()?, c.queue_failure()?)))?;
    let actor = setting
        .set_by
        .ok_or_else(|| Error::new(Code::InvalidState, "queue has no operator"))?;
    let mut backoff = Backoff::default();
    let mut retry = failure.and_then(|f| {
        let at = f.next_retry_at?.parse::<jiff::Timestamp>().ok()?;
        backoff.failures = f.consecutive_failures;
        Some(at)
    });
    let mut heartbeat = Instant::now();
    let interval = Duration::from_secs(CHECK_WATCH_HEARTBEAT_SECS);
    let started_at = owner.started_at.clone();
    let active = |c: &trk_core::Ctx| -> Result<bool> {
        Ok(c.queue_registration()?
            .is_some_and(|s| matches(&s, &started_at)))
    };
    let mut tick = |store: &mut Store| -> Result<bool> {
        // A drain keeps this registration and its heartbeat alive until
        // the watch and its reserved gates finish. Only ownership loss cancels.
        if !loc
            .home
            .db
            .metadata()
            .is_ok_and(|m| (m.dev(), m.ino()) == database)
            || !store.read(None, active)?
        {
            return Ok(false);
        }
        if heartbeat.elapsed() >= interval {
            owner.heartbeat_at = jiff::Timestamp::now().to_string();
            store.write(&actor, false, |c| {
                if active(c)? {
                    c.set_queue_supervisor(Some(&owner))?;
                }
                Ok(())
            })?;
            heartbeat = Instant::now();
        }
        Ok(true)
    };
    while admitting() && tick(store)? && store.read(None, |c| Ok(c.queue_setting()?.enabled))? {
        if retry.is_some_and(|at| at > jiff::Timestamp::now()) {
            thread::sleep(POLL);
            continue;
        }
        let (pause, no_gc) = store.read(None, |c: &trk_core::Ctx<'_>| c.queue_watch_options())?;
        let started = Instant::now();
        let result = thread::scope(|scope| -> Result<_> {
            // Ownership loss cancels this watch as before. A server force
            // request also sets this signal, even if the scheduler is in SQLite.
            let cancel = Arc::new(AtomicUsize::new(0));
            let watch_signal = Arc::clone(&cancel);
            let actor = &actor;
            let runner = thread::Builder::new()
                .name("queue-watch".into())
                .spawn_scoped(scope, move || {
                    run(
                        actor,
                        pause,
                        no_gc,
                        watch_signal,
                        Arc::clone(signal),
                        shutdown,
                    )
                })?;
            // Poll independently of a slow handler, launcher or GC. A disabled
            // flag drains reserved work; only force stop revokes the
            // registration and interrupts the verified process group.
            while !runner.is_finished() {
                thread::sleep(POLL);
                let running = tick(store);
                if !matches!(running, Ok(true)) {
                    cancel.store(libc::SIGTERM as usize, Ordering::Relaxed);
                    running?;
                    break;
                }
            }
            Ok(runner
                .join()
                .unwrap_or_else(|_| Err(Error::new(Code::Internal, "queue watch panicked"))))
        })?;
        let Err(error) = result else { break };
        if !admitting() || !store.read(None, |c| Ok(active(c)? && c.queue_setting()?.enabled))? {
            break;
        }
        let delay = backoff.failed(started.elapsed());
        let now = jiff::Timestamp::now();
        let seconds = i64::try_from(delay.as_secs()).map_err(std::io::Error::other)?;
        retry = Some(now + jiff::SignedDuration::from_secs(seconds));
        let failure = QueueFailure {
            at: now.to_string(),
            message: error.message().clone(),
            exit: None,
            signal: None,
            consecutive_failures: backoff.failures,
            next_retry_at: retry.map(|at| at.to_string()),
        };
        store.write(&actor, false, |c| {
            if active(c)? && c.queue_setting()?.enabled {
                c.record_queue_failure(&failure)?;
            }
            Ok(())
        })?;
        if let Ok(mut file) = log(home) {
            let _ = writeln!(
                file,
                "trk queue: {}; restarting in {}s after {} failures",
                failure.message,
                delay.as_secs(),
                backoff.failures
            );
        }
    }
    if store.read(None, active)? {
        store.write(&actor, false, |c| {
            if active(c)? {
                c.set_queue_supervisor(None)?;
            }
            Ok(())
        })?;
    }
    Ok(())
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
            backoff.failed(STABLE.checked_sub(Duration::from_nanos(1)).unwrap()),
            Duration::from_secs(20)
        );
        assert_eq!(backoff.failed(STABLE), Duration::from_secs(10));
        assert_eq!(backoff.failures, 1);
        assert_eq!(backoff.failed(Duration::ZERO), Duration::from_secs(20));
    }
}
