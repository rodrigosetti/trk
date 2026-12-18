use super::*;
use serde_json::json;
use trk_core::gate::{DisplaySchema, GateObservation, GateProtocol};
use trk_core::model::OnPass;
use trk_core::ops::{ClaimOpts, NewIssue, WaitOpts};
use trk_core::run::RunRecord;
use trk_core::waits::{GatePurpose, GateSchedule, GatedWait};

const AGENT: &str = "agent:omp:presentation";
const HUMAN: &str = "human:presentation@example.test";

fn fixture() -> (tempfile::TempDir, Store, RunRecord) {
    let dir = tempfile::tempdir().unwrap();
    let mut store =
        Store::install(&dir.path().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    let run = store
        .write(AGENT, false, |c| {
            let issue = c.create(NewIssue {
                title: "Presentation evidence".into(),
                ..Default::default()
            })?;
            let claim = c.claim(
                &issue,
                ClaimOpts {
                    terminal: Some("fixture-terminal".into()),
                    launcher: Some("fixture".into()),
                    host: trk_core::system::hostname().map(str::to_owned),
                    ..Default::default()
                },
            )?;
            let run = c.prepare_run(claim.id, trk_core::run::RunOpts::default())?;
            c.run_phase(&run.id, "launching")?;
            c.run_phase(&run.id, "started")?;
            Ok(run)
        })
        .unwrap();
    (dir, store, run)
}

fn status(store: &Store, run: &RunRecord, stopped: Option<bool>) -> Status {
    store.read(None, |c| observe(c, &run.id, stopped)).unwrap()
}

fn gate_wait(store: &mut Store, run: &RunRecord) {
    store
        .write(AGENT, false, |c| {
            c.wait_gated(
                &run.issue_id,
                "CI / merge automation",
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
}

fn gate_result(store: &mut Store, run: &RunRecord, outcome: GateOutcome, wake: bool) {
    store
        .write(HUMAN, false, |c| {
            let wait = c.accepted_wait(&run.issue_id)?.unwrap();
            let (attempt, started, _) =
                c.begin_gate_attempt(&run.issue_id, &wait.wait_id)?.unwrap();
            let result = c
                .record_gate_result(
                    &run.issue_id,
                    &wait.wait_id,
                    &attempt,
                    &started,
                    GateEvidence::Observation {
                        observation: GateObservation {
                            protocol: GateProtocol::V1,
                            outcome,
                            summary: "Gate observation".into(),
                            primary_link: None,
                            facts: std::collections::BTreeMap::new(),
                            receipt: None,
                        },
                    },
                )?
                .unwrap();
            c.restore_gate_result(
                &run.issue_id,
                &result.result_id,
                if wake {
                    wait.original_claim.map(|claim| claim.id)
                } else {
                    None
                },
            )?;
            Ok(())
        })
        .unwrap();
}

#[test]
fn idle_claim_and_successful_exit_are_not_work_or_completion() {
    let (_dir, mut store, run) = fixture();
    assert_eq!(status(&store, &run, None), Status::Clear);
    assert_eq!(status(&store, &run, Some(false)), Status::Clear);
    store
        .write(AGENT, false, |c| c.run_session_ended())
        .unwrap();
    assert_eq!(status(&store, &run, Some(false)), Status::Clear);
    assert_eq!(status(&store, &run, Some(true)), Status::Error);
}

#[test]
fn manual_question_clears_on_resume_and_automated_waits_stay_quiet() {
    let (_dir, mut store, run) = fixture();
    store
        .write(AGENT, false, |c| {
            c.wait(
                &run.issue_id,
                WaitOpts {
                    reason: Some("Choose a design".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(status(&store, &run, None), Status::Question);
    store
        .write(AGENT, false, |c| {
            c.resume_chat(&run.issue_id, "Use the safe design")
        })
        .unwrap();
    assert_eq!(status(&store, &run, None), Status::Clear);
    gate_wait(&mut store, &run);
    assert_eq!(status(&store, &run, None), Status::Clear);
    gate_result(&mut store, &run, GateOutcome::Pending, false);
    assert_eq!(status(&store, &run, None), Status::Clear);
    assert_eq!(status(&store, &run, Some(false)), Status::Clear);
}

#[test]
fn active_repair_does_not_inherit_error_but_unresolved_stopped_failure_does() {
    for wake in [false, true] {
        let (_dir, mut store, run) = fixture();
        gate_wait(&mut store, &run);
        gate_result(&mut store, &run, GateOutcome::NeedsAttention, wake);
        assert_eq!(
            status(&store, &run, None),
            if wake { Status::Clear } else { Status::Error }
        );
        if wake {
            gate_wait(&mut store, &run);
            assert_eq!(status(&store, &run, None), Status::Clear);
        }
    }
}

#[test]
fn confirmed_completion_is_done_but_abandonment_is_not() {
    for reason in ["done", "abandoned"] {
        let (_dir, mut store, run) = fixture();
        store
            .write(AGENT, false, |c| {
                c.close(&run.issue_id, reason, None, false)
            })
            .unwrap();
        for stopped in [None, Some(false), Some(true)] {
            assert_eq!(
                status(&store, &run, stopped),
                if reason == "done" {
                    Status::Done
                } else {
                    Status::Clear
                }
            );
        }
    }
}

#[test]
fn old_supervisor_never_adopts_replacement_wait_or_completion() {
    let (_dir, mut store, run) = fixture();
    store
        .write(AGENT, false, |c| c.run_session_ended())
        .unwrap();
    let replacement = "agent:omp:replacement";
    store
        .write(replacement, false, |c| {
            let claim = c.claim(&run.issue_id, ClaimOpts::default())?;
            c.prepare_run(claim.id, trk_core::run::RunOpts::default())?;
            c.wait(
                &run.issue_id,
                WaitOpts {
                    reason: Some("Replacement decision".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(status(&store, &run, None), Status::Clear);
    assert_eq!(status(&store, &run, Some(true)), Status::Clear);
    store
        .write(HUMAN, false, |c| {
            c.close(&run.issue_id, "done", None, false)
        })
        .unwrap();
    assert_eq!(status(&store, &run, None), Status::Clear);
}
