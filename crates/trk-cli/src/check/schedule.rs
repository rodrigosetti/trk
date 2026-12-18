//! Read-only presentation of the installation-wide scheduler snapshot.

use std::fmt::Write;

use serde_json::{Value, json};
use trk_core::dashboard::{CheckPhase, CheckSchedule};
use trk_core::error::{Code, Error, Result};
use trk_core::execution::Kind;
use trk_core::scheduler::{Admission, SchedulerSnapshot};

use crate::env::Env;
use crate::render::Out;

pub(crate) fn schedule(env: &Env) -> Result<Out> {
    inspect(env, true)
}

pub(crate) fn locks(env: &Env) -> Result<Out> {
    inspect(env, false)
}

fn inspect(env: &Env, include_groups: bool) -> Result<Out> {
    let (at, snapshot) = env
        .store()?
        .read(None, |c| Ok((c.ts(), c.check_schedule()?)))?;
    let mut data = json!({"at": at, "runner": snapshot.runner, "scheduler": snapshot.scheduler});
    if include_groups {
        groups(&mut data, &snapshot)?;
    }
    let mut text = String::new();
    if let Some(runner) = &snapshot.runner {
        let _ = writeln!(
            text,
            "runner: pid {} on {} ({}); next pass: {}; pause: {}",
            runner.pid,
            runner.host.as_deref().unwrap_or("?"),
            if runner.busy { "busy" } else { "idle" },
            runner.next_pass_at.as_deref().unwrap_or("unknown"),
            runner
                .pause_seconds
                .map_or_else(|| "none (one-shot)".to_owned(), |s| format!("{s}s")),
        );
    } else {
        text.push_str("no runner\n");
    }
    describe(&mut text, &snapshot.scheduler);
    Ok(Out::Text(text, data))
}

const GROUPS: [(CheckPhase, &str); 4] = [
    (CheckPhase::Running, "Running"),
    (CheckPhase::Queued, "Queued"),
    (CheckPhase::Scheduled, "Scheduled"),
    (CheckPhase::Stalled, "Stalled"),
];

// Preserve the schedule groups without flattening an accepted wait (which
// includes the handler, context, typed inputs and potentially sensitive output).
fn groups(data: &mut Value, snapshot: &CheckSchedule) -> Result<()> {
    for (phase, _) in GROUPS {
        data[phase.as_str()] = Value::Array(Vec::new());
    }
    for check in &snapshot.scheduler.checks {
        let wait = snapshot
            .waiting
            .get(&check.issue_id)
            .ok_or_else(|| Error::new(Code::Internal, "scheduled check has no wait"))?;
        let elapsed = if check.phase == CheckPhase::Running {
            snapshot
                .scheduler
                .operations
                .iter()
                .find(|op| {
                    op.kind == Kind::Gate
                        && op.issue_id == check.issue_id
                        && op.wait_id.as_ref().is_none_or(|id| id == &check.wait_id)
                })
                .and_then(|op| op.elapsed_ms)
        } else {
            None
        };
        let group = data[check.phase.as_str()]
            .as_array_mut()
            .ok_or_else(|| Error::new(Code::Internal, "unrecognized check phase"))?;
        group.push(json!({
            "issue": check.issue_id,
            "repository_id": check.repository_id,
            "wait_id": check.wait_id,
            "gate": check.gate,
            "phase": check.phase,
            "due": wait.due,
            "next_run_at": check.next_run_at,
            "started_at": wait.started_at,
            "elapsed_ms": elapsed,
            "timeout_ms": check.timeout_ms,
            "admission": check.admission,
        }));
    }
    Ok(())
}

pub(crate) fn admission_state(text: &mut String, admission: &Admission) {
    if let Some(stage) = &admission.stage {
        let _ = write!(text, " · stage {stage}");
    }
    for blocker in &admission.blockers {
        let _ = write!(text, " · blocked: {blocker}");
    }
}

fn resources(text: &mut String, pool: Option<&str>, keys: &[String]) {
    if let Some(pool) = pool {
        let _ = write!(text, " pool={pool}");
    }
    if !keys.is_empty() {
        text.push_str(" keys:");
        for key in keys {
            let _ = write!(text, " {key}");
        }
    }
}

pub(super) fn describe(text: &mut String, snapshot: &SchedulerSnapshot) {
    let _ = write!(
        text,
        "capacity: global {}/{} · non-timer {}/{}",
        snapshot.global.used,
        snapshot.global.limit,
        snapshot.non_timer.used,
        snapshot.non_timer.limit
    );
    for (pool, usage) in &snapshot.pools {
        let _ = write!(text, " · pool {pool} {}/{}", usage.used, usage.limit);
    }
    let counts = &snapshot.counts;
    let _ = writeln!(
        text,
        "\ngates: {} running, {} queued, {} scheduled, {} stalled · {} blocked · {} recovery",
        counts.running,
        counts.queued,
        counts.scheduled,
        counts.stalled,
        counts.blocked,
        counts.recovery
    );
    text.push_str("\nOperations and lock holders:\n");
    if snapshot.operations.is_empty() {
        text.push_str("  none\n");
    }
    for op in &snapshot.operations {
        let kind = match op.kind {
            Kind::Gate => "gate",
            Kind::Resume => "resume",
            Kind::Send => "send",
            Kind::Gc => "gc",
        };
        let _ = write!(text, "  #{} {kind}", op.issue_id);
        if let Some(gate) = &op.gate {
            let _ = write!(text, " {gate}");
        }
        let _ = write!(
            text,
            " repo={} stage={} started={}",
            op.repository_id.as_deref().unwrap_or("none"),
            op.stage,
            op.started_at.as_deref().unwrap_or("unknown")
        );
        if let Some(ms) = op.elapsed_ms {
            let _ = write!(text, " elapsed={ms}ms");
        }
        if let Some(ms) = op.timeout_ms {
            let _ = write!(text, " timeout={ms}ms");
        }
        if op.recovery {
            text.push_str(" · recovery: ownership uncertain");
        }
        resources(text, op.pool.as_deref(), &op.keys);
        text.push('\n');
    }
    for (phase, label) in GROUPS {
        let _ = writeln!(text, "\n{label}:");
        let mut checks = snapshot
            .checks
            .iter()
            .filter(|c| c.phase == phase)
            .peekable();
        if checks.peek().is_none() {
            text.push_str("  none\n");
        }
        for check in checks {
            let admission = &check.admission;
            let _ = write!(
                text,
                "  #{} {} repo={}",
                check.issue_id,
                check.gate,
                check.repository_id.as_deref().unwrap_or("none")
            );
            if let Some(order) = admission.order {
                let _ = write!(text, " scan={order}");
            }
            if let Some(at) = &check.next_run_at {
                let label = if admission.timer { "deadline" } else { "due" };
                let _ = write!(text, " {label}={at}");
            }
            let _ = write!(text, " timeout={}ms", check.timeout_ms);
            admission_state(text, admission);
            resources(text, admission.pool.as_deref(), &admission.keys);
            text.push('\n');
        }
    }
}
