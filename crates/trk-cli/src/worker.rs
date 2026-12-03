//! Explicit ticks and independently opted-in supervised admissions.

use serde_json::{Value, json};
use trk_core::error::{Code, Error, Result};
use trk_core::system::{hostname, process_started_before};
use trk_core::worker::WorkerAttempt;

use crate::env::Env;
use crate::render::Out;
use crate::run::{self, RunArgs};

fn describe(attempt: WorkerAttempt) -> Result<Value> {
    let diagnostic = match attempt.phase.as_str() {
        "reserved" => {
            format!(
                "launch preparation reservation; slot retained. A real tick recovers it only after confirming its local owner exited. For unknown or remote ownership, inspect the preparing process on the recorded host before releasing `trk release {} -m 'preparation inspected'` (as the claimant or an authorized human)",
                attempt.issue,
            )
        }
        "launching" => {
            let status = match attempt.host.as_deref().zip(hostname()) {
                Some((recorded, local)) if recorded == local => {
                    if process_started_before(attempt.pid, &attempt.created_at) {
                        "launch in progress or ownership unconfirmed"
                    } else {
                        "launch ownership uncertain after interruption"
                    }
                }
                _ => "launch ownership uncertain on an unverified host",
            };
            format!(
                "{status}; slot retained. Inspect `trk sessions` and the launcher for {}; only after confirming no session started, release its claim with `trk release {} -m 'launch inspected'` (as the claimant or an authorized human)",
                attempt.issue, attempt.issue,
            )
        }
        _ => "owned session occupies a slot, including while waiting".to_string(),
    };
    let mut value = serde_json::to_value(attempt)?;
    value["diagnostic"] = json!(diagnostic);
    Ok(value)
}

pub fn tick(env: &Env, name: &str, dry_run: bool) -> Result<Out> {
    tick_inner(env, name, dry_run, false)
}

fn tick_inner(env: &Env, name: &str, dry_run: bool, supervised: bool) -> Result<Out> {
    let worker = env.user.workers.get(name).ok_or_else(|| {
        Error::new(Code::NotFound, format!("no project worker '{name}'"))
            .with_hint("define [workers.NAME] with query and positive slots in project config.toml")
    })?;
    let slots = worker.slots.get();
    let actor = env.actor()?;
    let query = crate::query::resolve(env, &worker.query, None, None, None, true)?;
    let mut store = if dry_run {
        trk_core::Store::open_read_only(&env.db, env.store_opts()?)?
    } else {
        env.store()?
    };
    if !dry_run {
        // Only the reserved phase proves that no external launch was invoked.
        // The core rechecks phase and process ownership in the same transaction.
        let outstanding = store.read(Some(actor), |c| c.worker_attempts(name))?;
        store.write(actor, false, |c| {
            for attempt in &outstanding {
                if attempt.phase == "reserved" {
                    c.worker_cancel_reserved(&attempt.id)?;
                }
            }
            Ok(())
        })?;
    }
    let (occupied, issues) = store.read(Some(actor), |c| {
        let occupied = c.worker_attempts(name)?.len();
        let available = slots
            .saturating_sub(occupied)
            .min(if supervised { 1 } else { usize::MAX });
        // Parse and validate even when capacity or the saved view limit is zero.
        let issues = c.list(
            &query.query,
            query.sort.as_deref(),
            Some(query.limit.unwrap_or(available).min(available)),
        )?;
        Ok((occupied, issues))
    })?;
    let args = RunArgs {
        id: None,
        query: None,
        limit: None,
        agent: None,
        harness: None,
        model: None,
        foreground: false,
        print: false,
        dry_run: false,
    };
    let mut results = Vec::with_capacity(issues.len());
    let mut first_error = None;
    let mut failure_message = None;
    for issue in issues {
        let id = issue.id.clone();
        if dry_run {
            results.push(json!({"issue": id, "status": "preview"}));
            continue;
        }
        match run::run_one(env, &args, issue, Some((name, slots, supervised))) {
            Ok(Out::Data(data) | Out::Text(_, data)) => {
                results.push(json!({"issue": id, "status": "started", "data": data}));
            }
            Ok(_) => unreachable!("run returns a session outcome"),
            Err(error) => {
                // Capacity and readiness can change after the ordered snapshot.
                // Do not replace a lost candidate or undo another launch.
                let skipped = matches!(
                    error.code(),
                    Code::Busy | Code::ClaimedByOther | Code::Blocked | Code::InvalidState
                );
                if !skipped {
                    first_error.get_or_insert(error.code());
                    if supervised {
                        failure_message = Some(format!("{id}: {}", error.message()));
                    }
                }
                results.push(json!({"issue": id, "status": if skipped { "skipped" } else { "failed" }, "error": error.to_json()}));
            }
        }
    }
    let attempts = store.read(Some(actor), |c| c.worker_attempts(name))?;
    let occupied_after = attempts.len();
    let attempts = attempts
        .into_iter()
        .map(describe)
        .collect::<Result<Vec<_>>>()?;
    let data = json!({
        "worker": name, "slots": slots, "occupied": occupied,
        "available": slots.saturating_sub(occupied), "occupied_after": occupied_after,
        "dry_run": dry_run, "attempts": attempts, "results": results,
    });
    if let Some(code) = first_error {
        return Err(Error::new(
            code,
            failure_message.unwrap_or_else(|| {
                "some worker launches failed; inspect retained ownership before retrying".into()
            }),
        )
        .with_detail("worker", name)
        .with_detail("tick", data.clone())
        .with_detail("results", data["results"].clone())
        .with_detail("attempts", data["attempts"].clone()));
    }
    let mut text = format!(
        "Worker {name}: {occupied_after}/{slots} slots occupied{}",
        if dry_run { " (preview)" } else { "" }
    );
    for result in &results {
        text.push_str(&format!(
            "\n  {} {}",
            result["issue"].as_str().unwrap_or_default(),
            result["status"].as_str().unwrap_or_default()
        ));
    }
    for attempt in data["attempts"].as_array().into_iter().flatten() {
        text.push_str(&format!(
            "\n  {} [{}]: {}",
            attempt["issue"].as_str().unwrap_or_default(),
            attempt["phase"].as_str().unwrap_or_default(),
            attempt["diagnostic"].as_str().unwrap_or_default()
        ));
    }
    Ok(Out::Text(text, data))
}

pub(crate) fn start(env: &Env, names: &[String]) -> Result<Out> {
    let actor = crate::check::lifecycle::human(env)?;
    let _control = crate::check::lifecycle::control(env)?;
    let mut store = env.store()?;
    // Validate the whole request before changing any intent.
    for name in names {
        let worker = env
            .user
            .workers
            .get(name)
            .ok_or_else(|| Error::new(Code::NotFound, format!("no project worker '{name}'")))?;
        let query = crate::query::resolve(env, &worker.query, None, None, None, true)?;
        store.read(Some(actor), |c| {
            c.list(&query.query, query.sort.as_deref(), Some(0))
        })?;
    }
    let workers = store.write(actor, false, |c| {
        names
            .iter()
            .map(|name| c.set_worker_enabled(name, true))
            .collect::<Result<Vec<_>>>()
    })?;
    let started = crate::check::lifecycle::start_runner(env, &mut store, actor, false)?;
    let supervisor_pid = match started {
        Out::Text(_, data) | Out::Data(data) => data["supervisor_pid"].clone(),
        _ => unreachable!("start returns supervisor identity"),
    };
    Ok(Out::Text(
        format!("workers enabled: {}", names.join(", ")),
        json!({"workers": workers, "supervisor_pid": supervisor_pid}),
    ))
}

pub(crate) fn stop(env: &Env, names: &[String]) -> Result<Out> {
    let actor = crate::check::lifecycle::human(env)?;
    let _control = crate::check::lifecycle::control(env)?;
    let mut store = env.store()?;
    let workers = store.write(actor, false, |c| {
        names
            .iter()
            .map(|name| c.set_worker_enabled(name, false))
            .collect::<Result<Vec<_>>>()
    })?;
    Ok(Out::Text(
        format!(
            "workers disabled; existing sessions unchanged: {}",
            names.join(", ")
        ),
        json!({"workers": workers}),
    ))
}

pub(crate) fn status(env: &Env, name: &str) -> Result<Out> {
    let store = env.store()?;
    let (setting, supervisor, attempts) = store.read(None, |c| {
        Ok((
            c.worker_setting(name)?,
            c.queue_supervisor()?,
            c.worker_attempts(name)?,
        ))
    })?;
    let slots = env.user.workers.get(name).map(|worker| worker.slots.get());
    let mut data = serde_json::to_value(&setting)?;
    data["worker"] = json!(name);
    data["supervisor"] = serde_json::to_value(supervisor)?;
    data["slots"] = json!(slots);
    data["occupied"] = json!(attempts.len());
    data["attempts"] = json!(
        attempts
            .into_iter()
            .map(describe)
            .collect::<Result<Vec<_>>>()?
    );
    data["log_path"] = json!(env.dir.join("queue.log"));
    let mut text = format!(
        "worker {name}: enabled: {}; {} slots occupied",
        setting.enabled, data["occupied"]
    );
    if let Some(failure) = setting.last_failure {
        text.push_str(&format!(
            "\nlast failure: {} ({})",
            failure.message, failure.at
        ));
        if let Some(retry) = failure.next_retry_at {
            text.push_str(&format!("\nnext retry: {retry}"));
        }
    }
    Ok(Out::Text(text, data))
}

/// One automatic admission, separately serialized from waiting conditions.
pub(crate) fn admit(env: &Env, name: &str) -> Result<Out> {
    use std::os::fd::AsRawFd;
    crate::check::lifecycle::human(env)?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(env.dir.join("worker-dispatch.lock"))?;
    // SAFETY: the owned descriptor retains this admission lock until return.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == -1 {
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::WouldBlock {
            return Ok(Out::Silent(json!({"busy": true})));
        }
        return Err(error.into());
    }
    let setting = env.store()?.read(None, |c| c.worker_setting(name))?;
    if !setting.enabled || retry_pending(&setting) {
        return Ok(Out::Silent(json!({"skipped": true})));
    }
    let result = tick_inner(env, name, false, true);
    match &result {
        Ok(_) => env
            .store()?
            .write(env.actor()?, false, |c| c.clear_worker_retry(name))?,
        Err(error) => record_failure(env, name, error.message(), None, None)?,
    }
    result
}

pub(crate) fn retry_pending(setting: &trk_core::worker::WorkerSetting) -> bool {
    setting
        .last_failure
        .as_ref()
        .and_then(|failure| failure.next_retry_at.as_deref())
        .and_then(|at| at.parse::<jiff::Timestamp>().ok())
        .is_some_and(|at| at > jiff::Timestamp::now())
}

pub(crate) fn record_failure(
    env: &Env,
    name: &str,
    message: impl Into<String>,
    exit: Option<i32>,
    signal: Option<i32>,
) -> Result<()> {
    let mut store = env.store()?;
    let message = message.into();
    store.write(env.actor()?, false, |c| {
        let setting = c.worker_setting(name)?;
        if !setting.enabled {
            return Ok(());
        }
        let now = jiff::Timestamp::now();
        let consecutive_failures = setting
            .last_failure
            .as_ref()
            .filter(|failure| {
                failure
                    .at
                    .parse::<jiff::Timestamp>()
                    .is_ok_and(|at| now - at < jiff::SignedDuration::from_secs(300))
            })
            .map_or(1, |failure| failure.consecutive_failures.saturating_add(1));
        let seconds = retry_seconds(consecutive_failures);
        c.record_worker_failure(
            name,
            &trk_core::queue::QueueFailure {
                at: now.to_string(),
                message,
                exit,
                signal,
                consecutive_failures,
                next_retry_at: Some((now + jiff::SignedDuration::from_secs(seconds)).to_string()),
            },
        )
    })
}

fn retry_seconds(consecutive_failures: u32) -> i64 {
    (10 * (1_i64 << consecutive_failures.saturating_sub(1).min(5))).min(300)
}

#[cfg(test)]
mod tests {
    #[test]
    fn worker_retry_delay_doubles_and_caps() {
        for (failures, seconds) in [
            (1, 10),
            (2, 20),
            (3, 40),
            (4, 80),
            (5, 160),
            (6, 300),
            (u32::MAX, 300),
        ] {
            assert_eq!(super::retry_seconds(failures), seconds);
        }
    }
}
