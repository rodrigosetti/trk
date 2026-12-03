//! Explicit, bounded pulling. Configuration never schedules this command.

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
        let available = slots.saturating_sub(occupied);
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
    for issue in issues {
        let id = issue.id.clone();
        if dry_run {
            results.push(json!({"issue": id, "status": "preview"}));
            continue;
        }
        match run::run_one(env, &args, issue, Some((name, slots))) {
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
            "some worker launches failed; inspect retained ownership before retrying",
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
