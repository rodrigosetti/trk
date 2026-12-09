//! Read-only presentation of the shared check schedule.

use std::fmt::Write;

use serde::Serialize;
use trk_core::dashboard::{CheckPhase, CheckRunner, Waiting};
use trk_core::error::Result;

use crate::env::Env;
use crate::render::{Format, Out, Renderer};

#[derive(Serialize)]
struct ScheduleCheck {
    issue: String,
    title: String,
    #[serde(flatten)]
    waiting: Waiting,
    elapsed_ms: Option<u64>,
}

#[derive(Serialize)]
struct Schedule {
    at: String,
    runner: Option<CheckRunner>,
    running: Option<ScheduleCheck>,
    queued: Vec<ScheduleCheck>,
    scheduled: Vec<ScheduleCheck>,
    stalled: Vec<ScheduleCheck>,
}

pub(crate) fn schedule(env: &Env, renderer: &Renderer) -> Result<Out> {
    let store = env.store()?;
    let snapshot = store.read(None, |c| {
        let mut shared = c.check_schedule()?;
        let mut snapshot = Schedule {
            at: c.ts(),
            runner: shared.runner,
            running: None,
            queued: Vec::new(),
            scheduled: Vec::new(),
            stalled: Vec::new(),
        };
        // Reuse execution order, not HashMap iteration order. Manual waits are
        // deliberately absent: they never execute.
        for issue in c.check_queue(true)? {
            let waiting = shared
                .waiting
                .remove(&issue.id)
                .expect("waiting check is present in the same schedule snapshot");
            let elapsed_ms = waiting
                .started_at
                .as_deref()
                .and_then(|start| start.parse::<jiff::Timestamp>().ok())
                .map(|start| {
                    // Runner execution timestamps use physical time, not TRK_NOW.
                    let elapsed = jiff::Timestamp::now().as_millisecond() - start.as_millisecond();
                    elapsed.max(0) as u64
                });
            let check = ScheduleCheck {
                issue: issue.id,
                title: issue.title,
                waiting,
                elapsed_ms,
            };
            match check
                .waiting
                .phase
                .expect("named gate has a schedule phase")
            {
                CheckPhase::Running => snapshot.running = Some(check),
                CheckPhase::Queued => snapshot.queued.push(check),
                CheckPhase::Scheduled => snapshot.scheduled.push(check),
                CheckPhase::Stalled => snapshot.stalled.push(check),
            }
        }
        let next_instant = |check: &ScheduleCheck| {
            check.waiting.next_check_at.as_deref().map(|timestamp| {
                timestamp
                    .parse::<jiff::Timestamp>()
                    .expect("accepted check schedule has a valid timestamp")
            })
        };
        snapshot.scheduled.sort_unstable_by(|a, b| {
            next_instant(a)
                .cmp(&next_instant(b))
                .then_with(|| a.issue.cmp(&b.issue))
        });
        Ok(snapshot)
    })?;
    if renderer.format != Format::Pretty {
        return Ok(Out::Data(serde_json::to_value(snapshot)?));
    }
    let text = pretty(&snapshot);
    Ok(Out::Text(text, serde_json::to_value(snapshot)?))
}

fn pretty(snapshot: &Schedule) -> String {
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
    section(
        &mut text,
        "Running",
        snapshot.running.as_slice(),
        CheckPhase::Running,
    );
    section(&mut text, "Queued", &snapshot.queued, CheckPhase::Queued);
    section(
        &mut text,
        "Scheduled",
        &snapshot.scheduled,
        CheckPhase::Scheduled,
    );
    section(
        &mut text,
        "Stalled (no runner)",
        &snapshot.stalled,
        CheckPhase::Stalled,
    );
    text
}

fn section(text: &mut String, label: &str, checks: &[ScheduleCheck], phase: CheckPhase) {
    let _ = writeln!(text, "\n{label}:");
    if checks.is_empty() {
        text.push_str("  none\n");
        return;
    }
    let mut table = comfy_table::Table::new();
    table.load_style(comfy_table::presets::NOTHING);
    let mut header = vec!["ISSUE", "TITLE", "GATE"];
    match phase {
        CheckPhase::Running => header.push("ELAPSED"),
        CheckPhase::Queued => header.extend(["POSITION", "ETA"]),
        CheckPhase::Scheduled => header.extend(["NEXT RUN", "ETA"]),
        CheckPhase::Stalled => {}
    }
    table.set_header(header);
    for check in checks {
        let wait = &check.waiting;
        let mut row = vec![
            comfy_table::Cell::new(&check.issue),
            comfy_table::Cell::new(&check.title),
            comfy_table::Cell::new(match wait.accepted.as_ref().map(|wait| &wait.payload) {
                Some(trk_core::waits::WaitPayload::Gated { gate }) => gate.gate.as_str(),
                _ => "",
            }),
        ];
        match phase {
            CheckPhase::Running => row.push(comfy_table::Cell::new(check.elapsed_ms.map_or_else(
                || "unknown".to_owned(),
                |ms| format!("{}.{:03}s", ms / 1000, ms % 1000),
            ))),
            CheckPhase::Queued => row.extend([
                comfy_table::Cell::new(
                    wait.queue_position
                        .map(|p| p.to_string())
                        .unwrap_or_default(),
                ),
                comfy_table::Cell::new(wait.eta_at.as_deref().unwrap_or("unknown")),
            ]),
            CheckPhase::Scheduled => row.extend([
                comfy_table::Cell::new(wait.next_check_at.as_deref().unwrap_or("unknown")),
                comfy_table::Cell::new(wait.eta_at.as_deref().unwrap_or("unknown (no runner)")),
            ]),
            CheckPhase::Stalled => {}
        }
        table.add_row(row);
    }
    let _ = writeln!(text, "{table}");
}
