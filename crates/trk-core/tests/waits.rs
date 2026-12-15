use serde_json::{Value, json};
use trk_core::gate::{DisplaySchema, GateObservation, RunnerError, RunnerErrorKind};
use trk_core::model::OnPass;
use trk_core::ops::{CheckResult, ClaimOpts, Edit, NewIssue, WaitOpts};
use trk_core::repository::Checkout;
use trk_core::view::With;
use trk_core::waits::{GateEvidence, GatePurpose, GateSchedule, GatedWait, WaitPayload};
use trk_core::{Code, State, Store, StoreOpts};

const HUMAN: &str = "human:alice@example.com";
const AGENT: &str = "agent:omp:wait-records";
const NOW: &str = "2026-12-07T10:00:00Z";

fn setup() -> (tempfile::TempDir, Store, String, i64) {
    setup_with_repo(None)
}

fn setup_with_repo(repository: Option<Checkout>) -> (tempfile::TempDir, Store, String, i64) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some(NOW.parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    let id = store
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                title: "Wait evidence".into(),
                repository,
                ..Default::default()
            })
        })
        .unwrap();
    let claim = store
        .write(AGENT, false, |c| {
            c.claim(
                &id,
                ClaimOpts {
                    terminal: Some("original-terminal".into()),
                    host: trk_core::system::hostname().map(String::from),
                    launcher: Some("test".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    (dir, store, id, claim.id)
}

fn reopen(dir: &tempfile::TempDir, store: Store) -> Store {
    let opts = store.opts.clone();
    drop(store);
    Store::open(&dir.path().join("trk.db"), opts).unwrap()
}

fn display() -> DisplaySchema {
    serde_json::from_value(json!({
        "fields": [
            {"key":"count", "label":"Count", "type":"integer"},
            {"key":"ready", "label":"Ready", "type":"boolean"}
        ], "link_hosts": ["reports.example.org"]
    }))
    .unwrap()
}

fn gate(on_pass: OnPass) -> GatedWait {
    GatedWait {
        gate: "team.gates.report-ready".into(),
        definition_fingerprint: "sha256:pinned".into(),
        inputs: json!({"report":"rpt-42"}),
        context: json!({"workflow":"research"}),
        handler: json!({"kind":"executable","argv":["./report-ready"],"protocol":"gate-v1"}),
        display: display(),
        schedule: GateSchedule {
            interval_seconds: 300,
            timeout_ms: 30_000,
            next_check_at: NOW.into(),
            deadline: None,
        },
        on_pass,
        purpose: if on_pass == OnPass::Wake {
            GatePurpose::Prerequisite
        } else {
            GatePurpose::Completion
        },
        obligations: json!({"workflow":"research", "required_delivery":"findings"}),
    }
}

#[test]
fn relocation_refuses_current_executable_wait_and_preserves_its_snapshot() {
    let original = Checkout {
        primary_root: "/original".into(),
        git_common_dir: "/original/.git".into(),
        git_identity: "physical-checkout".into(),
    };
    let moved = Checkout {
        primary_root: "/moved".into(),
        git_common_dir: "/moved/.git".into(),
        ..original.clone()
    };
    let (_dir, mut store, id, _) = setup_with_repo(Some(original.clone()));
    let mut selected = gate(OnPass::Close);
    selected.context["repository"] = json!(original.primary_root);
    store
        .write(AGENT, false, |c| {
            c.wait_gated(&id, "Report pending", selected)
        })
        .unwrap();
    let accepted = store.read(None, |c| c.accepted_wait(&id)).unwrap().unwrap();
    assert_eq!(accepted.repository.as_ref().unwrap().checkout, original);
    let error = store
        .write(HUMAN, false, |c| {
            c.move_repository(&original.primary_root, &moved)
        })
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidState);
    assert!(error.message().contains("executable wait"));
    let repository = store
        .write(HUMAN, false, |c| {
            c.reopen(&id, None)?;
            c.move_repository(&original.primary_root, &moved)
        })
        .unwrap();
    store
        .read(None, |c| {
            assert_eq!(c.issue(&id)?.repository_id.as_ref(), Some(&repository.id));
            assert_eq!(
                serde_json::to_value(c.wait_record(&accepted.wait_id)?)?,
                serde_json::to_value(&accepted)?
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn landing_rejects_missing_or_mismatched_repository_without_releasing_claim() {
    let checkout = Checkout {
        primary_root: "/api".into(),
        git_common_dir: "/api/.git".into(),
        git_identity: "api-identity".into(),
    };
    for repo in [None, Some(checkout.clone())] {
        let (_dir, mut store, id, claim) = setup_with_repo(repo);
        let mut selected = gate(OnPass::Close);
        selected.obligations["receipt"] = json!({"bindings":["repository_id", "repository"]});
        selected.context = json!({
            "repository_id": "another-repository",
            "repository": checkout.git_common_dir,
            "primary_worktree": checkout.primary_root,
            "git_identity": checkout.git_identity,
        });
        let error = store
            .write(AGENT, false, |c| c.wait_gated(&id, "Land", selected))
            .unwrap_err();
        assert_eq!(error.code(), Code::InvalidState);
        assert_eq!(
            store
                .read(None, |c| c.active_claim(&id))
                .unwrap()
                .unwrap()
                .id,
            claim
        );
    }
}

#[test]
fn wait_payload_preserves_flattened_snapshot_format() {
    let expected = json!({
        "kind": "gated",
        "gate": "team.gates.report-ready",
        "definition_fingerprint": "sha256:pinned",
        "inputs": {"report": "rpt-42"},
        "context": {"workflow": "research"},
        "handler": {"kind": "executable", "argv": ["./report-ready"], "protocol": "gate-v1"},
        "display": display(),
        "schedule": {
            "interval_seconds": 300,
            "timeout_ms": 30_000,
            "next_check_at": NOW
        },
        "on_pass": "wake",
        "purpose": "prerequisite"
    });
    let payload = WaitPayload::Gated {
        gate: Box::new(gate(OnPass::Wake)),
    };
    assert_eq!(serde_json::to_value(payload).unwrap(), expected);
    let restored: WaitPayload = serde_json::from_value(expected.clone()).unwrap();
    let WaitPayload::Gated { gate } = &restored else {
        panic!("persisted gated wait changed kind");
    };
    gate.validate().unwrap();
    assert_eq!(gate.on_pass, OnPass::Wake);
    assert_eq!(gate.purpose, GatePurpose::Prerequisite);
    assert_eq!(serde_json::to_value(restored).unwrap(), expected);
    let manual: WaitPayload = serde_json::from_value(json!({"kind": "manual"})).unwrap();
    assert!(matches!(manual, WaitPayload::Manual));
    assert_eq!(
        serde_json::to_value(manual).unwrap(),
        json!({"kind": "manual"})
    );
}

fn observe(
    store: &mut Store,
    id: &str,
    attempt: &str,
    outcome: &str,
    count: Value,
    ready: Value,
) -> String {
    let wait = store.read(None, |c| c.accepted_wait(id)).unwrap().unwrap();
    let observation = GateObservation::from_bytes(&display(), &serde_json::to_vec(&json!({
        "protocol":"gate-v1", "outcome":outcome, "summary":format!("observation {attempt}"),
        "primary_link":{"label":"rpt-42", "url":"https://reports.example.org/reports/rpt-42"},
        "facts":{"count":{"type":"integer","value":count}, "ready":{"type":"boolean","value":ready}}
    })).unwrap()).unwrap();
    store
        .write(HUMAN, false, |c| {
            c.record_gate_result(
                id,
                &wait.wait_id,
                attempt,
                NOW,
                GateEvidence::Observation { observation },
            )
        })
        .unwrap()
        .unwrap()
        .result_id
}

#[test]
fn manual_wait_identity_survives_restart_and_replacement_without_execution_defaults() {
    let (dir, mut store, id, claim) = setup();
    store.opts.routable_launchers = Some(vec![]);
    store
        .write(AGENT, false, |c| {
            c.wait(
                &id,
                WaitOpts {
                    reason: Some("Which report?".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let mut store = reopen(&dir, store);
    let before = store.read(None, |c| c.show(&id, With::default())).unwrap();
    let waiting = &before["waiting"];
    assert_eq!(waiting["kind"], "manual");
    assert_eq!(waiting["original_claim"]["id"], claim);
    assert_eq!(waiting["pending_work"], "Which report?");
    for key in [
        "gate",
        "handler",
        "inputs",
        "schedule",
        "on_pass",
        "interval",
        "condition",
        "result",
        "due",
        "last_checked_at",
    ] {
        assert!(waiting.get(key).is_none(), "{key}: {waiting}");
    }
    store.opts.now = Some("2027-01-01T10:00:00Z".parse().unwrap());
    assert!(
        !store.read(None, |c| c.show(&id, With::default())).unwrap()["derived"]["due"]
            .as_bool()
            .unwrap()
    );
    assert!(
        store
            .read(None, |c| c.list("due", None, None))
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .write(HUMAN, false, |c| c
                .begin_gate_attempt(&id, waiting["wait_id"].as_str().unwrap()))
            .is_err()
    );
    store
        .write(HUMAN, false, |c| {
            c.wait(
                &id,
                WaitOpts {
                    reason: Some("Which report?".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let after = store.read(None, |c| c.accepted_wait(&id)).unwrap().unwrap();
    assert_ne!(json!(after.wait_id), waiting["wait_id"]);
    let original = store
        .read(None, |c| {
            c.wait_record(waiting["wait_id"].as_str().unwrap())
        })
        .unwrap();
    assert_eq!(original.pending_work, "Which report?");
}

#[test]
fn invalid_acceptance_keeps_exact_claim() {
    let (_dir, mut store, id, claim) = setup();
    for opts in [
        WaitOpts::default(),
        WaitOpts {
            reason: Some(" ".into()),
            ..Default::default()
        },
    ] {
        assert!(store.write(AGENT, false, |c| c.wait(&id, opts)).is_err());
        assert_eq!(
            store
                .read(None, |c| c.active_claim(&id))
                .unwrap()
                .unwrap()
                .id,
            claim
        );
    }
    let mut invalid = gate(OnPass::Close);
    invalid.purpose = GatePurpose::Prerequisite;
    assert_eq!(
        store
            .write(AGENT, false, |c| c.wait_gated(
                &id,
                "inspect report",
                invalid
            ))
            .unwrap_err()
            .code(),
        Code::InvalidField
    );
    assert_eq!(
        store
            .read(None, |c| c.active_claim(&id))
            .unwrap()
            .unwrap()
            .id,
        claim
    );
}

#[test]
fn exact_typed_observations_and_errors_remain_readable_without_provider() {
    let (dir, mut store, id, _claim) = setup();
    store
        .write(AGENT, false, |c| {
            c.wait_gated(&id, "read snapshot", gate(OnPass::Close))
        })
        .unwrap();
    let result = observe(
        &mut store,
        &id,
        "attempt-1",
        "pending",
        json!(0),
        Value::Null,
    );
    assert_eq!(
        store
            .write(HUMAN, false, |c| c.restore_gate_result(&id, &result, None))
            .unwrap(),
        CheckResult::Retry
    );
    let wait = store.read(None, |c| c.accepted_wait(&id)).unwrap().unwrap();
    store.opts.now = Some("2026-12-07T10:01:00Z".parse().unwrap());
    let failure = store
        .write(HUMAN, false, |c| {
            c.record_gate_result(
                &id,
                &wait.wait_id,
                "attempt-2",
                NOW,
                GateEvidence::RunnerError {
                    error: RunnerError::new(
                        RunnerErrorKind::Protocol,
                        "invalid_json",
                        "malformed result",
                    ),
                },
            )
        })
        .unwrap()
        .unwrap();
    let store = reopen(&dir, store);
    let prior =
        serde_json::to_value(store.read(None, |c| c.gate_result(&result)).unwrap()).unwrap();
    assert_eq!(
        prior["evidence"]["observation"]["facts"]["count"]["value"],
        0
    );
    assert!(prior["evidence"]["observation"]["facts"]["ready"]["value"].is_null());
    assert_eq!(
        prior["evidence"]["observation"]["primary_link"]["url"],
        "https://reports.example.org/reports/rpt-42"
    );
    assert_eq!(
        prior["accepted"]["display"],
        serde_json::to_value(display()).unwrap()
    );
    assert_eq!(prior["last_checked_at"], NOW);
    assert_eq!(prior["disposition"]["disposition"], "retry");
    let shown = store.read(None, |c| c.show(&id, With::default())).unwrap();
    assert_eq!(shown["waiting"]["result"]["result_id"], failure.result_id);
    assert_eq!(
        shown["waiting"]["result"]["last_checked_at"],
        "2026-12-07T10:01:00Z"
    );
    assert_eq!(
        shown["waiting"]["result"]["evidence"]["kind"],
        "runner_error"
    );
    assert!(
        shown["waiting"]["result"]["evidence"]
            .get("observation")
            .is_none()
    );
    assert_eq!(shown["waiting"]["pending_work"], "read snapshot");
}

#[test]
fn consecutive_gate_causes_survive_restart_expiry_and_delivery_failure() {
    for (delivery_failure, runner_error) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let (dir, mut store, id, claim) = setup();
        store
            .write(AGENT, false, |c| {
                c.wait_gated(&id, "work after A", gate(OnPass::Wake))
            })
            .unwrap();
        let a = observe(&mut store, &id, "A", "satisfied", json!(0), json!(true));
        let a_claim = match store
            .write(HUMAN, false, |c| {
                c.restore_gate_result(&id, &a, Some(claim))
            })
            .unwrap()
        {
            CheckResult::PassWoken { claim } => claim,
            other => panic!("{other:?}"),
        };
        store
            .write(AGENT, false, |c| {
                c.wait_gated(&id, "repair B", gate(OnPass::Close))
            })
            .unwrap();
        let b_wait = store.read(None, |c| c.accepted_wait(&id)).unwrap().unwrap();
        let b = if runner_error {
            store
                .write(HUMAN, false, |c| {
                    c.record_gate_result(
                        &id,
                        &b_wait.wait_id,
                        "B",
                        NOW,
                        GateEvidence::RunnerError {
                            error: RunnerError::new(
                                RunnerErrorKind::Execution,
                                "nonzero_exit",
                                "handler exited with status 7",
                            ),
                        },
                    )
                })
                .unwrap()
                .unwrap()
                .result_id
        } else {
            observe(
                &mut store,
                &id,
                "B",
                "needs_attention",
                json!(2),
                json!(false),
            )
        };
        let b_claim = match store
            .write(HUMAN, false, |c| {
                c.restore_gate_result(&id, &b, Some(a_claim))
            })
            .unwrap()
        {
            CheckResult::Woken { claim } => claim,
            other => panic!("{other:?}"),
        };
        let mut store = reopen(&dir, store);
        let shown = store.read(None, |c| c.show(&id, With::default())).unwrap();
        assert_eq!(shown["claim"]["cause"]["result_id"], b);
        assert_eq!(shown["claim"]["cause"]["wait_id"], b_wait.wait_id);
        assert_eq!(
            shown["claim"]["result"]["accepted"]["pending_work"],
            "repair B"
        );
        let original_cause = shown["claim"]["cause"].clone();
        let history = store
            .read(None, |c| c.show(&id, With::parse("claims")))
            .unwrap();
        let sessions = store.read(None, |c| c.runs()).unwrap();
        let session = serde_json::to_value(&sessions[0]).unwrap();
        for value in [&history["claims"][2], &session] {
            assert_eq!(value["cause"], shown["claim"]["cause"]);
            assert_eq!(value["result"], shown["claim"]["result"]);
        }
        assert_eq!(history["claims"][1]["cause"]["result_id"], a);
        let a_cause = store
            .read(None, |c| c.restoration_cause(&id, a_claim))
            .unwrap()
            .unwrap();
        if runner_error {
            assert_eq!(
                shown["claim"]["result"]["evidence"]["error"]["code"],
                "nonzero_exit"
            );
        } else {
            assert_eq!(
                shown["claim"]["result"]["evidence"]["observation"]["summary"],
                "observation B"
            );
        }
        if delivery_failure {
            assert!(
                store
                    .write(HUMAN, false, |c| c.check_wake_failed(&id, b_claim))
                    .unwrap()
            );
            let result = store.read(None, |c| c.gate_result(&b)).unwrap();
            assert_eq!(result.wake.unwrap()["status"], "failed");
        } else {
            store.opts.now = Some("2026-12-07T10:31:00Z".parse().unwrap());
            store.write(HUMAN, false, |_c| Ok(())).unwrap();
        }
        assert_eq!(
            store.read(None, |c| c.issue(&id)).unwrap().state,
            State::Open
        );
        let events = store.read(None, |c| c.events(&id)).unwrap();
        let handoff = events
            .iter()
            .rev()
            .find(|event| event.op == "note")
            .unwrap();
        let body = handoff.payload["body"].as_str().unwrap();
        assert!(body.contains("repair B"), "{body}");
        assert!(body.contains(&b), "{body}");
        assert!(!body.contains("work after A"), "{body}");
        assert!(!body.contains("failed waiting condition"), "{body}");
        assert!(!body.contains("Gate observation: null"), "{body}");
        if runner_error {
            assert!(body.contains("Gate runner error:"), "{body}");
            assert!(body.contains("nonzero_exit"), "{body}");
            assert!(body.contains("handler exited with status 7"), "{body}");
            assert!(!body.contains("Gate observation:"), "{body}");
        } else {
            assert!(
                body.contains("Gate observation: \"needs_attention\""),
                "{body}"
            );
            assert!(body.contains("observation B"), "{body}");
        }
        assert_eq!(
            store
                .read(None, |c| c.restoration_cause(&id, b_claim))
                .unwrap(),
            Some(original_cause)
        );
        assert_eq!(
            store
                .read(None, |c| c.restoration_cause(&id, a_claim))
                .unwrap(),
            Some(a_cause)
        );
    }
}

#[test]
fn human_and_chat_causes_reference_their_own_wait_not_an_earlier_gate() {
    let (dir, mut store, id, claim) = setup();
    store
        .write(AGENT, false, |c| {
            c.wait_gated(&id, "work after A", gate(OnPass::Wake))
        })
        .unwrap();
    let a = observe(&mut store, &id, "A", "satisfied", json!(0), json!(true));
    store
        .write(HUMAN, false, |c| {
            c.restore_gate_result(&id, &a, Some(claim))
        })
        .unwrap();
    for chat in [false, true] {
        store
            .write(AGENT, false, |c| {
                c.wait(
                    &id,
                    WaitOpts {
                        reason: Some("human decision".into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        let wait = store.read(None, |c| c.accepted_wait(&id)).unwrap().unwrap();
        let restored = if chat {
            store
                .write(AGENT, false, |c| c.resume_chat(&id, "Inspect rpt-42."))
                .unwrap()
        } else {
            store
                .write(HUMAN, false, |c| {
                    c.resume(
                        &id,
                        c.session_claim(&id)?.unwrap().id,
                        c.issue_revision(&id)?,
                        "Inspect rpt-42.",
                        false,
                    )
                })
                .unwrap()
        };
        store = reopen(&dir, store);
        let shown = store.read(None, |c| c.show(&id, With::default())).unwrap();
        assert_eq!(
            shown["claim"]["cause"]["kind"],
            if chat { "chat_reply" } else { "human_resume" }
        );
        assert_eq!(shown["claim"]["cause"]["wait_id"], wait.wait_id);
        assert!(shown["claim"]["cause"].get("result_id").is_none());
        assert!(shown["claim"].get("result").is_none());
        assert_eq!(shown["claim"]["cause"]["message"], "Inspect rpt-42.");
        assert_eq!(
            store
                .read(None, |c| c.active_claim(&id))
                .unwrap()
                .unwrap()
                .id,
            restored.id
        );
    }
}

#[test]
fn title_edits_preserve_wait_identity_at_each_execution_boundary() {
    for boundary in ["reservation", "recording", "restoration"] {
        let (_dir, mut store, id, _) = setup();
        store
            .write(AGENT, false, |c| {
                c.wait_gated(&id, "same pending work", gate(OnPass::Close))
            })
            .unwrap();
        let accepted = store.read(None, |c| c.accepted_wait(&id)).unwrap().unwrap();
        let rename = |store: &mut Store| {
            store
                .write(HUMAN, false, |c| {
                    c.edit(
                        &id,
                        Edit {
                            title: Some(format!("Renamed before {boundary}")),
                            ..Default::default()
                        },
                    )
                })
                .unwrap();
        };
        if boundary == "reservation" {
            rename(&mut store);
        }
        assert_eq!(
            store.read(None, |c| c.check_queue(false)).unwrap()[0].id,
            id
        );
        let (attempt, _, fresh) = store
            .write(HUMAN, false, |c| {
                c.begin_gate_attempt(&id, &accepted.wait_id)
            })
            .unwrap()
            .expect("the current wait remains runnable after a title edit");
        assert!(fresh);
        if boundary == "recording" {
            rename(&mut store);
        }
        let result = observe(&mut store, &id, &attempt, "pending", json!(1), json!(false));
        if boundary == "restoration" {
            rename(&mut store);
        }
        assert_eq!(
            store
                .write(HUMAN, false, |c| c.restore_gate_result(&id, &result, None))
                .unwrap(),
            CheckResult::Retry,
            "{boundary}"
        );
        let record = store.read(None, |c| c.gate_result(&result)).unwrap();
        assert_eq!(record.accepted.revision, accepted.revision);
        assert_eq!(record.wait_id, accepted.wait_id);
        assert_eq!(record.accepted.obligations, accepted.obligations);
        assert_eq!(record.accepted.pending_work, "same pending work");
        assert!(store.read(None, |c| c.issue_revision(&id)).unwrap() > accepted.revision);
        assert!(
            store
                .read(None, |c| c.check_queue(false))
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn obsolete_and_replayed_results_cannot_restore_or_replace_a_new_wait() {
    let (_dir, mut store, id, _claim) = setup();
    store
        .write(AGENT, false, |c| {
            c.wait_gated(&id, "first", gate(OnPass::Close))
        })
        .unwrap();
    let first_wait = store.read(None, |c| c.accepted_wait(&id)).unwrap().unwrap();
    let older = observe(&mut store, &id, "first", "pending", json!(1), Value::Null);
    let newer = observe(&mut store, &id, "second", "pending", json!(0), Value::Null);
    assert_eq!(
        store
            .write(HUMAN, false, |c| c.restore_gate_result(&id, &older, None))
            .unwrap(),
        CheckResult::Skipped
    );
    assert_eq!(
        store
            .write(HUMAN, false, |c| c.restore_gate_result(&id, &newer, None))
            .unwrap(),
        CheckResult::Retry
    );
    assert_eq!(
        store
            .write(HUMAN, false, |c| c.restore_gate_result(&id, &newer, None))
            .unwrap(),
        CheckResult::Skipped
    );
    store
        .write(HUMAN, false, |c| {
            c.wait(
                &id,
                WaitOpts {
                    reason: Some("new decision".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(
        store
            .write(HUMAN, false, |c| c.restore_gate_result(&id, &newer, None))
            .unwrap(),
        CheckResult::Skipped
    );
    assert!(
        store
            .write(HUMAN, false, |c| {
                c.begin_gate_attempt(&id, &first_wait.wait_id)
            })
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .write(HUMAN, false, |c| c.record_gate_result(
                &id,
                &first_wait.wait_id,
                "stale",
                NOW,
                GateEvidence::RunnerError {
                    error: RunnerError::new(RunnerErrorKind::Execution, "timeout", "late error")
                }
            ))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        store.read(None, |c| c.show(&id, With::default())).unwrap()["waiting"]["pending_work"],
        "new decision"
    );
}

#[test]
fn satisfied_handler_observation_cannot_discharge_completion_receipts() {
    let (_dir, mut store, id, _) = setup();
    store
        .write(AGENT, false, |c| {
            c.wait_gated(&id, "deliver branch", gate(OnPass::Close))
        })
        .unwrap();
    let result = observe(
        &mut store,
        &id,
        "unverified",
        "satisfied",
        json!(1),
        json!(true),
    );
    let error = store
        .write(HUMAN, false, |c| c.restore_gate_result(&id, &result, None))
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidState);
    assert_eq!(
        store.read(None, |c| c.issue(&id)).unwrap().state,
        State::Waiting
    );
    let exact = store.read(None, |c| c.gate_result(&result)).unwrap();
    assert!(exact.disposition.is_none());
}

#[test]
fn pending_deadlines_never_create_immediate_retry_loops() {
    for deadline in ["2026-12-07T10:00:30Z", "2026-12-07T09:59:00Z"] {
        let (_dir, mut store, id, _) = setup();
        let mut pinned = gate(OnPass::Close);
        pinned.schedule.deadline = Some(deadline.into());
        store
            .write(AGENT, false, |c| c.wait_gated(&id, "observe", pinned))
            .unwrap();
        assert_eq!(
            store.read(None, |c| c.check_queue(false)).unwrap()[0].id,
            id
        );
        let result = observe(
            &mut store,
            &id,
            "pending",
            "pending",
            json!(0),
            json!(false),
        );
        assert_eq!(
            store
                .write(HUMAN, false, |c| c.restore_gate_result(&id, &result, None))
                .unwrap(),
            CheckResult::Retry
        );
        let next = store
            .read(None, |c| c.issue(&id))
            .unwrap()
            .next_check_at
            .unwrap();
        assert_eq!(
            next,
            if deadline > NOW {
                deadline
            } else {
                "2026-12-07T10:05:00Z"
            }
        );
        assert!(
            store
                .read(None, |c| c.check_queue(false))
                .unwrap()
                .is_empty()
        );
        assert!(
            store.read(None, |c| c.check_delay()).unwrap().unwrap() > std::time::Duration::ZERO
        );
    }
}

#[test]
fn subsecond_attempt_clocks_are_exact_and_monotonic_on_both_sides_of_rounding() {
    for instant in ["2026-12-07T10:00:00.2Z", "2026-12-07T10:00:00.8Z"] {
        let (_dir, mut store, id, _) = setup();
        store
            .write(AGENT, false, |c| {
                c.wait_gated(&id, "observe", gate(OnPass::Close))
            })
            .unwrap();
        store.opts.now = Some(instant.parse().unwrap());
        let record = store
            .write(HUMAN, false, |c| {
                let wait = c.accepted_wait(&id)?.unwrap();
                let (attempt, started, _) = c.begin_gate_attempt(&id, &wait.wait_id)?.unwrap();
                c.record_gate_result(
                    &id,
                    &wait.wait_id,
                    &attempt,
                    &started,
                    GateEvidence::RunnerError {
                        error: RunnerError::new(
                            RunnerErrorKind::Execution,
                            "fixture",
                            "fixture failure",
                        ),
                    },
                )
            })
            .unwrap()
            .unwrap();
        assert_eq!(record.started_at, instant);
        assert_eq!(record.finished_at, instant);
        assert_eq!(record.last_checked_at, instant);
    }
}

#[test]
fn early_nonrepeating_pending_observation_keeps_its_original_deadline() {
    for restored_at in [
        "2026-12-07T10:05:00Z",
        "2026-12-07T10:10:00Z",
        "2026-12-07T10:11:00Z",
    ] {
        let (_dir, mut store, id, _) = setup();
        let mut pinned = gate(OnPass::Close);
        pinned.schedule.deadline = Some("2026-12-07T10:10:00Z".into());
        pinned.obligations["schedule"] = json!({"repeat":false});
        store
            .write(AGENT, false, |c| c.wait_gated(&id, "observe", pinned))
            .unwrap();
        let result = observe(&mut store, &id, "early", "pending", json!(0), json!(false));
        // Result application can lag the early observation across the deadline.
        store.opts.now = Some(restored_at.parse().unwrap());
        assert_eq!(
            store
                .write(HUMAN, false, |c| c.restore_gate_result(&id, &result, None))
                .unwrap(),
            CheckResult::Retry
        );
        assert_eq!(
            store
                .read(None, |c| c.issue(&id))
                .unwrap()
                .next_check_at
                .as_deref(),
            Some("2026-12-07T10:10:00Z")
        );
    }
}

#[test]
fn human_one_shot_pass_wake_authorization_survives_pending_failure_and_gate_changes() {
    let (dir, mut store, id, original) = setup();
    store
        .write(AGENT, false, |c| {
            c.wait_gated(&id, "initial pending work", gate(OnPass::Wake))
        })
        .unwrap();
    let result = observe(
        &mut store,
        &id,
        "initial",
        "satisfied",
        json!(0),
        json!(true),
    );
    assert!(matches!(
        store
            .write(HUMAN, false, |c| {
                c.restore_gate_result(&id, &result, Some(original))
            })
            .unwrap(),
        CheckResult::PassWoken { .. }
    ));
    store
        .write(AGENT, false, |c| {
            c.wait(
                &id,
                WaitOpts {
                    reason: Some("Spent allowance: human must decide whether to continue".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let waiting = store.read(None, |c| c.session_claim(&id)).unwrap().unwrap();
    let revision = store.read(None, |c| c.issue_revision(&id)).unwrap();
    assert_eq!(
        store
            .write(AGENT, false, |c| {
                c.resume(&id, waiting.id, revision, "continue", true)
            })
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
    // A failed transaction must grant neither a claim nor an allowance.
    let rolled_back: trk_core::Result<()> = store.write(HUMAN, false, |c| {
        c.resume(&id, waiting.id, revision, "continue", true)?;
        Err(trk_core::Error::new(Code::Internal, "cancel transaction"))
    });
    assert!(rolled_back.is_err());
    assert_eq!(
        store.read(None, |c| c.issue(&id)).unwrap().state,
        State::Waiting
    );
    assert!(
        !store
            .read(None, |c| c.events(&id))
            .unwrap()
            .iter()
            .any(|event| event.payload["pass_wake_authorized"].is_object())
    );
    store
        .write(HUMAN, false, |c| {
            c.resume(&id, waiting.id, revision, "Inspect the next report", true)
        })
        .unwrap();
    let mut store = reopen(&dir, store);
    let authorization = store
        .read(None, |c| c.events(&id))
        .unwrap()
        .into_iter()
        .find(|event| event.payload["pass_wake_authorized"].is_object())
        .unwrap();
    assert_eq!(authorization.actor, HUMAN);
    assert_eq!(
        authorization.payload["pass_wake_authorized"]["previous_claim"],
        waiting.id
    );
    assert_eq!(
        authorization.payload["pass_wake_authorized"]["wait_revision"],
        revision
    );
    let mut next_gate = gate(OnPass::Wake);
    next_gate.gate = "team.gates.different-prerequisite".into();
    store
        .write(AGENT, false, |c| {
            c.wait_gated(&id, "inspect next report", next_gate.clone())
        })
        .unwrap();
    let pending = observe(
        &mut store,
        &id,
        "pending",
        "pending",
        json!(2),
        json!(false),
    );
    assert_eq!(
        store
            .write(HUMAN, false, |c| c.restore_gate_result(&id, &pending, None))
            .unwrap(),
        CheckResult::Retry
    );
    // Updating the same wait and observing failure do not spend the authorization.
    next_gate.inputs = json!({"report":"updated-report"});
    store
        .write(HUMAN, false, |c| {
            c.wait_gated(&id, "updated pending work", next_gate.clone())
        })
        .unwrap();
    let previous = store.read(None, |c| c.session_claim(&id)).unwrap().unwrap();
    let failure = observe(
        &mut store,
        &id,
        "failure",
        "needs_attention",
        json!(2),
        json!(false),
    );
    assert!(matches!(
        store
            .write(HUMAN, false, |c| {
                c.restore_gate_result(&id, &failure, Some(previous.id))
            })
            .unwrap(),
        CheckResult::Woken { .. }
    ));
    assert_eq!(store.read(None, |c| c.issue(&id)).unwrap().wake_count, 1);
    store.write(AGENT, false, |c| c.renew(&id, None)).unwrap();
    store
        .write(AGENT, false, |c| {
            c.wait_gated(&id, "finish follow-up", next_gate.clone())
        })
        .unwrap();
    let previous = store.read(None, |c| c.session_claim(&id)).unwrap().unwrap();
    let success = observe(
        &mut store,
        &id,
        "success",
        "satisfied",
        json!(0),
        json!(true),
    );
    // Restoration and consumption must roll back together.
    let rolled_back: trk_core::Result<()> = store.write(HUMAN, false, |c| {
        c.restore_gate_result(&id, &success, Some(previous.id))?;
        Err(trk_core::Error::new(Code::Internal, "cancel restoration"))
    });
    assert!(rolled_back.is_err());
    assert_eq!(
        store.read(None, |c| c.issue(&id)).unwrap().state,
        State::Waiting
    );
    assert!(
        !store
            .read(None, |c| c.events(&id))
            .unwrap()
            .iter()
            .any(|event| event.payload["pass_wake_authorization_consumed"].is_object())
    );
    let restored = match store
        .write(HUMAN, false, |c| {
            c.restore_gate_result(&id, &success, Some(previous.id))
        })
        .unwrap()
    {
        CheckResult::PassWoken { claim } => claim,
        other => panic!("{other:?}"),
    };
    let mut store = reopen(&dir, store);
    let events = store.read(None, |c| c.events(&id)).unwrap();
    let consumed: Vec<_> = events
        .iter()
        .filter(|event| event.payload["pass_wake_authorization_consumed"].is_object())
        .collect();
    assert_eq!(consumed.len(), 1);
    let consumption = &consumed[0].payload["pass_wake_authorization_consumed"];
    assert_eq!(consumption["authorization_event"], authorization.seq);
    assert_eq!(consumption["claim"], restored);
    assert_eq!(consumption["cause"]["result_id"], success);
    assert_eq!(store.read(None, |c| c.issue(&id)).unwrap().wake_count, 1);
    // Renew, gate/input/reason edits and both ordinary resume paths retain the guard.
    store.write(AGENT, false, |c| c.renew(&id, None)).unwrap();
    for chat in [false, true] {
        let claim = store.read(None, |c| c.active_claim(&id)).unwrap().unwrap();
        let error = store
            .write(AGENT, false, |c| {
                c.wait_gated(&id, "different reason", gate(OnPass::Wake))
            })
            .unwrap_err();
        assert_eq!(error.code(), Code::InvalidState);
        assert_eq!(
            store.read(None, |c| c.active_claim(&id)).unwrap().unwrap(),
            claim
        );
        store
            .write(AGENT, false, |c| {
                c.wait(
                    &id,
                    WaitOpts {
                        reason: Some("Human decision".into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        if chat {
            store
                .write(AGENT, false, |c| c.resume_chat(&id, "Continue inspection"))
                .unwrap();
        } else {
            store
                .write(HUMAN, false, |c| {
                    c.resume(
                        &id,
                        claim.id,
                        c.issue_revision(&id)?,
                        "Continue inspection",
                        false,
                    )
                })
                .unwrap();
        }
    }
    assert_eq!(
        store
            .write(AGENT, false, |c| c.wait_gated(
                &id,
                "still spent",
                next_gate
            ))
            .unwrap_err()
            .code(),
        Code::InvalidState
    );
    // Reopen is not a new original session or permission for it to reclaim.
    store
        .write(AGENT, false, |c| {
            c.wait(
                &id,
                WaitOpts {
                    reason: Some("Spent allowance".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    store.write(HUMAN, false, |c| c.reopen(&id, None)).unwrap();
    assert_eq!(
        store
            .write(AGENT, false, |c| c.claim(&id, ClaimOpts::default()))
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
}

#[test]
fn latest_gate_evidence_survives_reopen_without_leaking_into_replacement_wait() {
    let (_dir, mut store, id, _) = setup();
    store
        .write(AGENT, false, |c| {
            c.wait_gated(&id, "repair report", gate(OnPass::Wake))
        })
        .unwrap();
    let result = observe(
        &mut store,
        &id,
        "attention",
        "needs_attention",
        json!(0),
        Value::Null,
    );
    store
        .write(HUMAN, false, |c| c.restore_gate_result(&id, &result, None))
        .unwrap();
    let shown = store.read(None, |c| c.show(&id, With::default())).unwrap();
    assert!(shown["waiting"].is_null());
    assert_eq!(shown["gate_result"]["result_id"], result);
    assert_eq!(
        shown["gate_result"]["accepted"]["pending_work"],
        "repair report"
    );
    let dashboard = store
        .read(None, |c| c.dashboard(0, &|_, _, _| None))
        .unwrap();
    assert_eq!(
        dashboard.issues[0].gate_result.as_ref().unwrap().result_id,
        result
    );
    store
        .write(HUMAN, false, |c| {
            c.claim(&id, ClaimOpts::default())?;
            c.wait(
                &id,
                WaitOpts {
                    reason: Some("human decision".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let shown = store.read(None, |c| c.show(&id, With::default())).unwrap();
    assert_eq!(shown["waiting"]["kind"], "manual");
    assert!(shown.get("gate_result").is_none());
    assert!(
        store
            .read(None, |c| c.issue_gate_result(&id))
            .unwrap()
            .is_none()
    );
}
