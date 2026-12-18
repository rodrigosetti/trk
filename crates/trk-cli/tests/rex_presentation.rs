//! Opt-in, real Rex transport trial. The reporting harness is a deterministic
//! protocol fixture, NOT evidence that any particular native harness emits events.
#![allow(
    clippy::unwrap_used,
    reason = "Integration fixture setup and assertions fail the test on unexpected input or I/O"
)]

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use trk_core::Store;
use trk_core::gate::{DisplaySchema, GateObservation, GateOutcome, GateProtocol};
use trk_core::model::OnPass;
use trk_core::ops::{NewIssue, WaitOpts};
use trk_core::waits::{GateEvidence, GatePurpose, GateSchedule, GatedWait};

fn rex(args: &[&str]) -> Value {
    let output = Command::new("rex").args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

struct Window(String);
impl Drop for Window {
    fn drop(&mut self) {
        let _ = Command::new("rex")
            .args(["window", "close", &self.0])
            .output();
    }
}

fn until(label: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !check() {
        assert!(Instant::now() < deadline, "timed out: {label}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn records(block: &str) -> Value {
    rex(&["block", "call", "-b", block, "program_status"])["records"].clone()
}

fn wait_status(block: &str, id: &str, state: Option<&str>) {
    until(&format!("{id}: {state:?}"), || {
        let values = records(block);
        let record = values
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"].as_str() == Some(id));
        record.and_then(|r| r["state"].as_str()) == state
    });
}

fn fixture_report(path: &Path, block: &str, state: &str) {
    std::fs::write(path, state).unwrap();
    let expected = state.split(':').next().unwrap();
    wait_status(block, "fixture", Some(expected));
}

fn exercise_gate_wakes(
    store: &mut Store,
    actor: &str,
    issue: &str,
    block: &str,
    record_id: &str,
    status_path: &Path,
) {
    for wake in [true, false] {
        store
            .write(actor, false, |c| {
                c.wait_gated(
                    issue,
                    "Automated CI",
                    GatedWait {
                        gate: "fixture".into(),
                        definition_fingerprint: "fixture-v1".into(),
                        inputs: json!({}),
                        context: json!({}),
                        handler: json!({}),
                        display: DisplaySchema::default(),
                        schedule: GateSchedule {
                            interval_seconds: 1,
                            timeout_ms: 1000,
                            next_check_at: "2026-01-01T00:00:00Z".into(),
                            deadline: None,
                        },
                        on_pass: OnPass::Wake,
                        purpose: GatePurpose::Prerequisite,
                        obligations: json!({}),
                    },
                )
            })
            .unwrap();
        wait_status(block, record_id, None);
        store
            .write("human:fixture@example.test", false, |c| {
                let wait = c.accepted_wait(issue)?.unwrap();
                let (attempt, started, _) = c.begin_gate_attempt(issue, &wait.wait_id)?.unwrap();
                let result = c
                    .record_gate_result(
                        issue,
                        &wait.wait_id,
                        &attempt,
                        &started,
                        GateEvidence::Observation {
                            observation: GateObservation {
                                protocol: GateProtocol::V1,
                                outcome: GateOutcome::NeedsAttention,
                                summary: "Fixture gate failure".into(),
                                primary_link: None,
                                facts: std::collections::BTreeMap::new(),
                                receipt: None,
                            },
                        },
                    )?
                    .unwrap();
                c.restore_gate_result(
                    issue,
                    &result.result_id,
                    if wake {
                        wait.original_claim.map(|c| c.id)
                    } else {
                        None
                    },
                )?;
                Ok(())
            })
            .unwrap();
        if wake {
            fixture_report(status_path, block, "working");
            wait_status(block, record_id, None);
            fixture_report(status_path, block, "idle");
        } else {
            wait_status(block, record_id, Some("error"));
        }
    }
}

#[test]
#[ignore = "requires a live local Rex session; creates and removes only isolated test tabs"]
fn isolated_rex_lifecycle_presentation() {
    let identity = rex(&["whoami", "--json"]);
    let session = identity["session_id"]
        .as_str()
        .expect("invoke from a Rex session");
    let before = rex(&["session", "inspect", session, "--json"])["active_window_id"].clone();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let tracker = root.join(".trk");
    std::fs::create_dir(&tracker).unwrap();
    std::fs::write(tracker.join("home-version"), "1\n").unwrap();
    let mut store =
        Store::install(&tracker.join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    let script = root.join("harness.py");
    std::fs::write(
        &script,
        r"import os, sys, time
from pathlib import Path
root = Path(sys.argv[1])
last = None
sys.stderr.write('\x1b]7501;state=idle:app=unrelated\x1b\\')
sys.stderr.flush()
while not (root / 'exit').exists():
    state = (root / 'status').read_text() if (root / 'status').exists() else 'idle'
    if state != last and state:
        sys.stderr.write('\x1b]7501;state=' + state + ':id=fixture:app=fixture\x1b\\')
        sys.stderr.flush()
        last = state
    time.sleep(.02)
sys.exit(int((root / 'exit').read_text()))
",
    )
    .unwrap();
    let config = json!({
        "schema": 2,
        "issues": {"prefix": "trial", "default_type": "change"},
        "types": {"change": {"fields": []}},
        "routes": {"change": {"agent": "agents.worker", "workflow": "workflows.work"}},
        "agents": {"worker": {"instructions": ["prompts.role"], "tools": {"mode": "unrestricted"}}},
        "prompts": {"role": {"source": "inline", "text": "Isolated presentation fixture."}},
        "workflows": {"work": {"workspace": "project_root", "deliverable": "notes"}},
        "compute": {"default": "compute.fixture", "profiles": {"fixture": {"harness": "harnesses.omp"}}},
        "harnesses": {"omp": {"command": "python3", "args": [script, root], "tool_policy": {"unrestricted": []}}},
        "launcher": {"use": ["rex"], "profiles": {"rex": {"driver": "rex", "server": identity["endpoint"]}}}
    });
    std::fs::write(
        tracker.join("config.toml"),
        toml::to_string(&config).unwrap(),
    )
    .unwrap();
    let actor = "agent:fixture:launcher";
    let issue = store
        .write(actor, false, |c| {
            c.create(NewIssue {
                title: "Isolated Rex acceptance".into(),
                ..Default::default()
            })
        })
        .unwrap();
    let launch = || {
        let output = Command::new(assert_cmd::cargo::cargo_bin!("trk"))
            .current_dir(root)
            .env_remove("TRK_DIR")
            .env("TRK_HOME", &tracker)
            .env("TRK_USER_DIR", root.join("user"))
            .env("TRK_ACTOR", actor)
            .env_remove("TRK_RUN_ID")
            .env_remove("TRK_AUTHORITY_GENERATION")
            .env_remove("TRK_NOW")
            .args(["run", &issue, "--json"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"].clone()
    };
    let launched = launch();
    let run = store
        .read(None, |c| c.run_record(launched["run_id"].as_str().unwrap()))
        .unwrap();
    let bound = run.rex.as_ref().unwrap();
    let window = Window(bound.window_id.clone().unwrap());
    let block = bound.block_id.as_deref().unwrap();
    let record_id = format!("trk/{}", uuid::Uuid::parse_str(&run.id).unwrap().simple());
    let status_path = root.join("status");
    let windows = rex(&["session", "inspect", session, "--json"]);
    assert_eq!(windows["active_window_id"], before, "launch stole focus");
    assert!(
        windows["windows"].as_array().unwrap().iter().any(|w| {
            w["window_id"] == window.0 && w["label"] == format!("{issue} · Isolated Rex acceptance")
        }),
        "{windows}"
    );
    wait_status(block, "fixture", Some("idle"));
    wait_status(block, &record_id, None);
    fixture_report(&status_path, block, "working");
    for kind in ["question", "permission", "auth"] {
        fixture_report(&status_path, block, &format!("blocked:kind={kind}"));
        until(kind, || {
            records(block)
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["id"] == "fixture" && r["kind"] == kind)
        });
        fixture_report(&status_path, block, "working");
    }
    fixture_report(&status_path, block, "idle");
    let renamed = Command::new("rex")
        .args(["window", "rename", &window.0, "My manual name"])
        .output()
        .unwrap();
    assert!(renamed.status.success());
    store
        .write(&run.actor, false, |c| {
            c.wait(
                &issue,
                WaitOpts {
                    reason: Some("Fixture question".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    wait_status(block, &record_id, Some("blocked"));
    store
        .write(&run.actor, false, |c| {
            c.resume_chat(&issue, "Fixture-only simulated reply")
        })
        .unwrap();
    wait_status(block, &record_id, None);
    exercise_gate_wakes(
        &mut store,
        &run.actor,
        &issue,
        block,
        &record_id,
        &status_path,
    );
    let windows = rex(&["session", "inspect", session, "--json"]);
    assert_eq!(windows["active_window_id"], before);
    assert!(
        windows["windows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["window_id"] == window.0 && w["label"] == "My manual name")
    );
    assert!(
        records(block)
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r.get("id").is_none() && r["app"] == "unrelated" && r["state"] == "idle")
    );
    drop(window);
    // A replacement gets a separate tab and cannot repaint the old attempt done.
    let launched = launch();
    let replacement = store
        .read(None, |c| c.run_record(launched["run_id"].as_str().unwrap()))
        .unwrap();
    let bound = replacement.rex.as_ref().unwrap();
    let replacement_window = Window(bound.window_id.clone().unwrap());
    let replacement_block = bound.block_id.as_deref().unwrap();
    let replacement_id = format!(
        "trk/{}",
        uuid::Uuid::parse_str(&replacement.id).unwrap().simple()
    );
    store
        .write(&replacement.actor, false, |c| {
            c.close(&issue, "done", None, false)
        })
        .unwrap();
    wait_status(replacement_block, &replacement_id, Some("done"));
    eprintln!(
        "real Rex: idle/activity/input kinds, manual wait/resume, quiet automation, repair/stopped failure, confirmed completion, isolated records, stable manual title and unchanged focus verified; fixture events are not native-harness qualification"
    );
    drop(replacement_window);
}
