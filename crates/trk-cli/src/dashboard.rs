//! Dashboard observations shared with the server, snapshots and bounded long polls.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use trk_app::tracking::runtime::Query;
use trk_app::{POLL, snapshot};
use trk_core::Store;
use trk_core::dashboard::{CheckSchedule, Dashboard};
use trk_core::error::Result;
use trk_core::repository::Checkout;

use crate::env::Env;
use crate::render::Out;
use crate::run;

/// Hand the validated pairing URL to the desktop's opener.
pub(crate) fn open_url(url: &str) -> std::io::Result<std::process::Child> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    Command::new(opener)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

impl trk_app::Observations for Env {
    fn workers(
        &self,
        c: &trk_core::Ctx<'_>,
        schedule: &CheckSchedule,
    ) -> Result<Vec<trk_core::worker::WorkerStatus>> {
        crate::worker::snapshot(self, c, schedule)
    }

    fn diagnostics(
        &self,
        c: &trk_core::Ctx<'_>,
        id: &str,
        schedule: &CheckSchedule,
    ) -> Result<Value> {
        let status = crate::run_status::inspect_with_probes(
            self,
            c,
            c.run_record(id)?,
            true,
            Some(schedule),
        )?;
        Ok(serde_json::to_value(status)?)
    }

    fn alive(
        &self,
        session: &trk_core::dashboard::Session,
        terminal: &str,
    ) -> Result<Option<bool>> {
        let launcher = crate::launcher::for_claim(self, session.launcher.as_deref())?;
        Ok(launcher.and_then(|launcher| {
            run::session_alive(&launcher, session.host.as_deref(), Some(terminal))
        }))
    }
}

/// Keep cancellation tied to the consumer's pipe, not the service process.
/// Bound each sample so an abandoned terminal never leaves a long-lived
/// request holding the server open through shutdown.
pub(crate) fn client(
    env: &Env,
    checkout: Option<Checkout>,
    wait_change: Option<String>,
    timeout: Option<&str>,
) -> Result<Out> {
    let Some(etag) = wait_change else {
        return crate::server::query(
            env,
            Query::Dashboard {
                checkout,
                wait_change: None,
                timeout: None,
            },
            false,
        )
        .map(crate::server::output);
    };
    let timeout = timeout
        .map(wait_timeout)
        .transpose()?
        .unwrap_or(Duration::from_secs(240));
    let started = Instant::now();
    let pipe = PipeSignal::new()?;
    loop {
        pipe.check()?;
        let result = crate::server::query(
            env,
            Query::Dashboard {
                checkout: checkout.clone(),
                wait_change: Some(etag.clone()),
                timeout: Some(if timeout.is_zero() { "0s" } else { "1s" }.into()),
            },
            false,
        )?;
        pipe.check()?;
        if result.data["etag"] != etag || started.elapsed() >= timeout {
            return Ok(crate::server::output(result));
        }
    }
}

/// One machine-readable snapshot, optionally waiting for a changed token.
pub(crate) fn dashboard(
    env: &Env,
    checkout: Option<&Checkout>,
    wait_change: Option<&str>,
    timeout: Option<&str>,
) -> Result<Out> {
    let timeout = timeout.map(wait_timeout).transpose()?;
    if let Some(etag) = wait_change {
        let timeout = timeout.unwrap_or(Duration::from_secs(240));
        let snap = wait_snapshot(env, checkout, etag, timeout)?;
        return Ok(Out::Data(serde_json::to_value(snap)?));
    }
    let store = Store::open_read_only(&env.loc.home.db, env.store_opts()?)?;
    Ok(Out::Data(serde_json::to_value(snapshot(
        &store, env, checkout,
    )?)?))
}

fn wait_timeout(value: &str) -> Result<Duration> {
    let timeout = trk_core::config::parse_duration(value)?;
    Ok(Duration::from_secs(
        timeout.as_secs().clamp(0, 300).unsigned_abs(),
    ))
}

struct PipeSignal {
    handler: signal_hook::SigId,
    flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for PipeSignal {
    fn drop(&mut self) {
        signal_hook::low_level::unregister(self.handler);
    }
}

impl PipeSignal {
    fn new() -> Result<Self> {
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let handler = signal_hook::flag::register(libc::SIGPIPE, flag.clone())?;
        Ok(Self { handler, flag })
    }

    fn check(&self) -> Result<()> {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        let pipe = &self.flag;
        // A closed stdout pipe does not deliver SIGPIPE until the next write.
        // Detect an abandoned consumer while idle instead of waiting for timeout.
        let stdout = std::io::stdout();
        let mut fds = [PollFd::new(&stdout, PollFlags::OUT)];
        if matches!(poll(&mut fds, Some(&Timespec::default())), Ok(1))
            && fds[0]
                .revents()
                .intersects(PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL)
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "dashboard output closed",
            )
            .into());
        }
        if pipe.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "dashboard wait interrupted by SIGPIPE",
            )
            .into());
        }
        Ok(())
    }
}

fn wait_snapshot(
    env: &Env,
    checkout: Option<&Checkout>,
    etag: &str,
    timeout: Duration,
) -> Result<Dashboard> {
    let store = Store::open_read_only(&env.loc.home.db, env.store_opts()?)?;
    let mut changes = trk_app::Changes::default();
    let started = Instant::now();
    let mut snap = changes.refresh(&store, || snapshot(&store, env, checkout))?;
    loop {
        if snap.etag != etag || started.elapsed() >= timeout {
            return Ok(snap);
        }
        std::thread::sleep(POLL.min(timeout.saturating_sub(started.elapsed())));
        if started.elapsed() >= timeout || changes.due(&store)? {
            snap = changes.refresh(&store, || snapshot(&store, env, checkout))?;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_poll_timeout_stays_below_remote_exec_deadline() {
        for value in ["301s", "10m", "1h", "1d"] {
            assert_eq!(
                super::wait_timeout(value).unwrap(),
                std::time::Duration::from_secs(300),
                "{value}"
            );
        }
        assert_eq!(
            super::wait_timeout("4m").unwrap(),
            std::time::Duration::from_secs(240)
        );
        assert_eq!(
            super::wait_timeout("0s").unwrap(),
            std::time::Duration::ZERO
        );
    }
}
