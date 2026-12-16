//! Ephemeral read-only observation, deliberately separate from durable waits.
use std::os::unix::fs::MetadataExt;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use serde_json::json;
use trk_app::tracking::queries::{Observation, Read, observation_ids, outcome};
use trk_core::error::{Code, Error, Result, bad_args};

use crate::{env::Env, render::Out};

struct Cancellation {
    flag: Arc<AtomicBool>,
    handlers: Vec<signal_hook::SigId>,
}

impl Cancellation {
    fn new() -> Result<Self> {
        let mut this = Self {
            flag: Arc::new(AtomicBool::new(false)),
            handlers: Vec::new(),
        };
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            this.handlers
                .push(signal_hook::flag::register(signal, Arc::clone(&this.flag))?);
        }
        Ok(this)
    }
}

impl Drop for Cancellation {
    fn drop(&mut self) {
        for handler in self.handlers.drain(..) {
            signal_hook::low_level::unregister(handler);
        }
    }
}

pub(super) fn run(env: &Env, target: &str, timeout: &str, observer: Option<&str>) -> Result<Out> {
    let cancellation = Cancellation::new()?;
    let duration =
        trk_core::config_v2::gates::parse_duration(timeout).map_err(|e| bad_args(e.to_string()))?;
    let duration = Duration::from_millis(
        duration
            .as_millis()
            .try_into()
            .map_err(|_| bad_args("timeout is too large"))?,
    );
    observation_ids(target, observer)?;
    let database = std::fs::canonicalize(&env.loc.home.db)?;
    let metadata = std::fs::metadata(&database)?;
    let identity = (metadata.dev(), metadata.ino());
    let check_tracker = || -> Result<()> {
        let metadata =
            std::fs::metadata(&database).map_err(|_| outcome(target, "tracker_changed"))?;
        if identity != (metadata.dev(), metadata.ino())
            || std::fs::canonicalize(&env.loc.home.db)
                .map_err(|_| outcome(target, "tracker_changed"))?
                != database
        {
            return Err(outcome(target, "tracker_changed"));
        }
        Ok(())
    };
    // Always resolve the initial state and authority. Starting a cold
    // service can take longer than a short wait budget; this must not mask
    // an already-done target or an invalid observer. Charge that time to
    // pending observations without granting another interval per sample.
    let deadline = Instant::now()
        .checked_add(duration)
        .ok_or_else(|| bad_args("timeout is too large"))?;
    // Pin even an implicit generation. Each poll revalidates authority and the
    // dependency graph in the same snapshot as the target revision.
    let mut original = None;
    loop {
        if cancellation.flag.load(Ordering::Relaxed) {
            return Err(outcome(target, "cancelled"));
        }
        if original.is_some() && Instant::now() >= deadline {
            return Err(outcome(target, "timeout"));
        }
        check_tracker()?;
        let observed = crate::server::read::<Observation>(
            env,
            Read::Observe {
                target: target.to_owned(),
                observer: observer.map(str::to_owned),
            },
        );
        check_tracker()?;
        // Cancellation wins even during the initial read. Once pending,
        // never accept a response that arrived after the deadline.
        if cancellation.flag.load(Ordering::Relaxed) {
            return Err(outcome(target, "cancelled"));
        }
        if original.is_some() && Instant::now() >= deadline {
            return Err(outcome(target, "timeout"));
        }
        let observed = observed?;
        if let Some(original) = &original {
            if *original != observed.claim {
                return Err(Error::new(
                    Code::NotPermitted,
                    "observer claim changed during observation",
                ));
            }
        } else {
            original = Some(observed.claim);
        }
        if let Some(revision) = observed.revision {
            return Ok(Out::Data(json!({
                "issue": target, "tracker": database, "revision": revision,
                "close_reason": "done", "observed_at": jiff::Timestamp::now().to_string()
            })));
        }
        std::thread::sleep(
            Duration::from_millis(50).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}
