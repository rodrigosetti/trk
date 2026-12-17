//! Presence, not ownership: the queue lock alone still serializes passes.

use std::cell::Cell;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use trk_core::error::Result;
use trk_core::ops::CHECK_WATCH_HEARTBEAT_SECS;
use trk_core::system::hostname;

use crate::env::Env;

const HEARTBEAT: Duration = Duration::from_secs(CHECK_WATCH_HEARTBEAT_SECS);

/// Exec keeps the PID and durable row, but discards this guard and its thread
/// without running Drop. The replacement refreshes the same registration.
pub(super) struct Watch<'a> {
    env: &'a Env,
    actor: String,
    managed: Cell<bool>,
    stop: Option<mpsc::Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

impl<'a> Watch<'a> {
    pub(super) fn register(env: &'a Env, pause_seconds: i64, scheduled: bool) -> Result<Self> {
        let actor = env.actor()?.to_owned();
        let pid = i64::from(std::process::id());
        let host = hostname();
        let mut store = env.store()?;
        let managed = scheduled
            || store
                .read(None, |c: &trk_core::Ctx<'_>| c.queue_setting())?
                .enabled
            || std::env::var(super::lifecycle::MANAGED_PID)
                .ok()
                .and_then(|pid| pid.parse::<u32>().ok())
                == Some(std::process::id());
        store.write(&actor, false, |c| {
            if scheduled {
                if !c.queue_setting()?.enabled
                    || c.queue_registration()?.is_none_or(|s| s.pid != pid)
                {
                    return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
                }
                c.clear_queue_retry()?;
            }
            c.check_watch_register(pid, host)?;
            c.check_watch_pause(pid, host, pause_seconds)
        })?;
        let mut watch = Self {
            env,
            actor: actor.clone(),
            managed: Cell::new(managed),
            stop: None,
            worker: None,
        };
        let (stop, receiver) = mpsc::channel();
        watch.stop = Some(stop);
        // A separate connection also refreshes during long checks and GC.
        let dir = env.loc.home.dir.clone();
        watch.worker = Some(
            thread::Builder::new()
                .name("check-heartbeat".into())
                .spawn(move || {
                    loop {
                        match receiver.recv_timeout(HEARTBEAT) {
                            Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                            Err(RecvTimeoutError::Timeout) => {
                                if let Err(error) = super::lifecycle::bound_log(&dir) {
                                    eprintln!("trk queue: log truncation failed: {error}");
                                }
                                if let Err(error) = store
                                    .write(&actor, false, |c| c.check_watch_heartbeat(pid, host))
                                {
                                    eprintln!(
                                        "trk queue: watcher heartbeat failed: {}",
                                        error.message()
                                    );
                                }
                            }
                        }
                    }
                })?,
        );
        Ok(watch)
    }

    pub(super) fn managed(&self) -> bool {
        self.managed.get()
    }

    /// Disabled manual watches retain their old behavior until first enabled.
    pub(super) fn enabled(&self, store: &trk_core::Store) -> Result<bool> {
        let enabled = store
            .read(None, |c: &trk_core::Ctx<'_>| c.queue_setting())?
            .enabled;
        if enabled {
            self.managed.set(true);
        }
        Ok(enabled || !self.managed.get())
    }

    pub(super) fn pass(&self, finished: bool) -> Result<()> {
        self.env.store()?.write(&self.actor, false, |c| {
            c.check_watch_pass(i64::from(std::process::id()), hostname(), finished)
        })
    }

    pub(super) fn next_pass(&self, deadline: Instant) -> Result<()> {
        let delay = deadline.saturating_duration_since(Instant::now());
        let millis = i64::try_from(delay.as_millis()).map_err(std::io::Error::other)?;
        let next = jiff::Timestamp::now()
            .checked_add(jiff::SignedDuration::from_millis(millis))
            .map_err(std::io::Error::other)?;
        self.env.store()?.write(&self.actor, false, |c| {
            c.check_watch_next_pass(i64::from(std::process::id()), hostname(), next)
        })
    }
}

impl Drop for Watch<'_> {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if let Err(error) = self.env.store().and_then(|mut store| {
            store.write(&self.actor, false, |c| {
                c.check_watch_release(i64::from(std::process::id()), hostname())
            })
        }) {
            eprintln!("trk queue: watcher cleanup failed: {}", error.message());
        }
    }
}
