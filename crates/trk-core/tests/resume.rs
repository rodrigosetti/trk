//! Human resume and claim lifecycle races, isolated from live sessions.

#![allow(
    clippy::unwrap_used,
    reason = "Test helpers require successful fixture setup and inspection"
)]

mod common;

use trk_core::gate::{GateObservation, GateOutcome};
use trk_core::model::OnPass;
use trk_core::ops::{ClaimOpts, NewIssue, WaitOpts};
use trk_core::waits::GateEvidence;
use trk_core::{Code, State, Store, StoreOpts};

const HUMAN: &str = "human:alice@example.com";
const AGENT: &str = "agent:omp:original";
const OTHER: &str = "agent:omp:replacement";

fn waiting() -> (tempfile::TempDir, Store, String, i64, i64) {
    waiting_on(Some("review-ready"))
}

fn waiting_on(gate: Option<&str>) -> (tempfile::TempDir, Store, String, i64, i64) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    let id = store
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                title: "Resume race".into(),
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
                    launcher: Some("original-profile".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    store
        .write(AGENT, false, |c| match gate {
            Some(name) => c.wait_gated(
                &id,
                "Choose how to resume",
                common::gate(name, OnPass::Close),
            ),
            None => c.wait(
                &id,
                WaitOpts {
                    reason: Some("Choose how to resume".into()),
                    ..Default::default()
                },
            ),
        })
        .unwrap();
    let revision = store.read(None, |c| c.issue_revision(&id)).unwrap();
    (dir, store, id, claim.id, revision)
}

#[test]
fn resume_denies_agents_and_rejects_changed_waits_even_with_identical_timestamps() {
    let (_dir, mut store, id, claim, revision) = waiting();
    let error = store
        .write(AGENT, false, |c| {
            c.resume(&id, claim, revision, "continue", false)
        })
        .unwrap_err();
    assert_eq!(error.code(), Code::NotPermitted);
    assert_eq!(
        store
            .write(HUMAN, false, |c| c
                .resume(&id, claim, revision, " \n", false))
            .unwrap_err()
            .code(),
        Code::BadArgs
    );
    // The same gate and second-precision clock must not hide a new wait.
    store
        .write(HUMAN, false, |c| {
            c.wait_gated(
                &id,
                "Choose how to resume",
                common::gate("review-ready", OnPass::Close),
            )
        })
        .unwrap();
    assert_eq!(
        store
            .write(HUMAN, false, |c| c
                .resume(&id, claim, revision, "continue", false))
            .unwrap_err()
            .code(),
        Code::InvalidState
    );
    assert!(store.read(None, |c| c.active_claim(&id)).unwrap().is_none());
    assert_eq!(
        store.read(None, |c| c.issue(&id)).unwrap().state,
        State::Waiting
    );
}

#[test]
fn stale_gate_result_cannot_close_retry_or_wake_a_resumed_and_waiting_session() {
    for outcome in ["satisfied", "pending", "needs_attention"] {
        let (_dir, mut store, id, _, _) = waiting();
        let accepted = store.read(None, |c| c.accepted_wait(&id)).unwrap().unwrap();
        let restored = store
            .write(AGENT, false, |c| c.resume_chat(&id, "continue"))
            .unwrap();
        assert_eq!(restored.launcher.as_deref(), Some("original-profile"));
        let cause = store
            .read(None, |c| c.restoration_cause(&id, restored.id))
            .unwrap()
            .unwrap();
        assert_eq!(cause["wait_id"], accepted.wait_id);
        assert_eq!(cause["kind"], "chat_reply");
        assert!(cause.get("result_id").is_none());
        store
            .write(AGENT, false, |c| {
                c.wait_gated(
                    &id,
                    "Choose how to resume",
                    common::gate("review-ready", OnPass::Close),
                )
            })
            .unwrap();
        let before = store.read(None, |c| c.issue(&id)).unwrap();
        let observation = GateObservation::from_bytes(
            &common::gate("review-ready", OnPass::Close).display,
            &serde_json::to_vec(&serde_json::json!({
                "protocol": "gate-v1",
                "outcome": outcome,
                "summary": "Late review result",
                "facts": {}
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(
            store
                .write(HUMAN, false, |c| c.record_gate_result(
                    &id,
                    &accepted.wait_id,
                    "stale-review",
                    "2026-11-20T10:00:00Z",
                    GateEvidence::Observation { observation },
                ))
                .unwrap()
                .is_none()
        );
        assert_eq!(store.read(None, |c| c.issue(&id)).unwrap(), before);
        assert_eq!(store.read(None, |c| c.claims(&id)).unwrap().len(), 2);
    }
}

#[test]
fn stale_authorization_and_failed_delivery_never_release_replacement_work() {
    let (_dir, mut store, id, claim, revision) = waiting();
    let restored = store
        .write(HUMAN, false, |c| {
            c.resume(&id, claim, revision, "continue", false)
        })
        .unwrap();
    let replacement = store
        .write(OTHER, false, |c| {
            c.claim(
                &id,
                ClaimOpts {
                    force: true,
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(
        store
            .write(HUMAN, false, |c| c
                .resume(&id, claim, revision, "again", false))
            .unwrap_err()
            .code(),
        Code::InvalidState
    );
    assert!(
        !store
            .write(HUMAN, false, |c| c.resume_failed(
                &id,
                restored.id,
                "terminal vanished"
            ))
            .unwrap()
    );
    assert_eq!(
        store.read(None, |c| c.active_claim(&id)).unwrap().unwrap(),
        replacement
    );
    store
        .write(OTHER, false, |c| {
            c.wait(
                &id,
                WaitOpts {
                    reason: Some("replacement review".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let current_revision = store.read(None, |c| c.issue_revision(&id)).unwrap();
    // A fresh revision cannot authorize an old historical session either.
    assert_eq!(
        store
            .write(HUMAN, false, |c| c.resume(
                &id,
                claim,
                current_revision,
                "old session",
                false,
            ))
            .unwrap_err()
            .code(),
        Code::InvalidState
    );
    assert_eq!(
        store.read(None, |c| c.issue(&id)).unwrap().state,
        State::Waiting
    );
    let events = store.read(None, |c| c.events(&id)).unwrap();
    assert!(events.iter().any(|event| event.op == "note"
        && event.payload["resume"]["result"] == "delivery_failed"
        && event.payload["resume"]["reopened"] == false));
}

#[test]
fn chat_reply_restores_original_claim_and_records_agent_report_verbatim() {
    let (_dir, mut store, id, original, _) = waiting();
    // A prior automatic wake must survive a subsequent manual chat resume.
    store
        .write(HUMAN, false, |c| {
            common::record(c, &id, GateOutcome::NeedsAttention, Some(original))
        })
        .unwrap();
    let previous = store.read(None, |c| c.active_claim(&id)).unwrap().unwrap();
    store
        .write(AGENT, false, |c| {
            c.wait(
                &id,
                WaitOpts {
                    reason: Some("Choose how to resume".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    store.opts.now = Some("2026-11-20T10:05:00Z".parse().unwrap());
    let message = "  Approved, use option B.\nKeep the audit trail.  ";
    let restored = store
        .write(AGENT, false, |c| c.resume_chat(&id, message))
        .unwrap();
    assert_ne!(restored.id, previous.id);
    assert_eq!(restored.actor, previous.actor);
    assert_eq!(restored.worktree, previous.worktree);
    assert_eq!(restored.host, previous.host);
    assert_eq!(restored.agent, previous.agent);
    assert_eq!(restored.terminal, previous.terminal);
    assert_eq!(restored.launcher, previous.launcher);
    assert!(restored.lease_until > previous.lease_until);
    let shown = store
        .read(None, |c| c.show(&id, trk_core::view::With::parse("all")))
        .unwrap();
    assert_eq!(shown["state"], "claimed");
    assert_eq!(shown["wake_count"], 1);
    assert!(shown["waiting"].is_null());
    let notes = shown["notes"].as_array().unwrap();
    let report = notes.last().unwrap();
    assert_eq!(report["actor"], AGENT);
    assert_eq!(
        report["body"],
        format!("Session reported a human reply in chat:\n\n{message}")
    );
    let events = store.read(None, |c| c.events(&id)).unwrap();
    let event = events.iter().find(|e| e.op == "resume_chat").unwrap();
    assert_eq!(event.actor, AGENT);
    assert_eq!(event.payload["message"], message);
    assert_eq!(event.payload["claim"], restored.id);
    assert_eq!(event.payload["resumed_from"], previous.id);
    // Ownership is restored, not merely a successful response.
    store
        .write(AGENT, false, |c| c.close(&id, "done", None, false))
        .unwrap();
}

#[test]
fn chat_resume_refuses_disabled_foreign_and_empty_replies_without_mutation() {
    for scenario in ["disabled", "foreign", "human", "empty", "delivery"] {
        let (_dir, mut store, id, _, _) = waiting();
        if scenario == "disabled" {
            store.opts.chat_resume = false;
        }
        let actor = match scenario {
            "foreign" => OTHER,
            "human" => HUMAN,
            _ => AGENT,
        };
        let message = match scenario {
            "empty" => " \n\t ",
            "delivery" => {
                " [trk-delivery source=trk-send actor=\"human:alice@example.com\"]\napproved\n[/trk-delivery]"
            }
            _ => "approved",
        };
        let before = store.read(None, |c| c.issue(&id)).unwrap();
        let events = store.read(None, |c| c.events(&id)).unwrap();
        let error = store
            .write(actor, false, |c| c.resume_chat(&id, message))
            .unwrap_err();
        assert_eq!(
            error.code(),
            if scenario == "empty" {
                Code::BadArgs
            } else {
                Code::NotPermitted
            },
            "{scenario}: {error}"
        );
        assert_eq!(store.read(None, |c| c.issue(&id)).unwrap(), before);
        assert_eq!(store.read(None, |c| c.events(&id)).unwrap(), events);
        assert!(store.read(None, |c| c.active_claim(&id)).unwrap().is_none());
    }
}

#[test]
fn chat_resume_never_resurrects_nonwaiting_or_replaced_sessions() {
    for state in ["claimed", "open", "closed", "replacement_waiting"] {
        let (_dir, mut store, id, _, _) = waiting_on(None);
        store.write(HUMAN, false, |c| c.reopen(&id, None)).unwrap();
        if state != "open" {
            store
                .write(OTHER, false, |c| c.claim(&id, ClaimOpts::default()))
                .unwrap();
            match state {
                "closed" => store
                    .write(OTHER, false, |c| c.close(&id, "done", None, false))
                    .unwrap(),
                "replacement_waiting" => store
                    .write(OTHER, false, |c| {
                        c.wait(
                            &id,
                            WaitOpts {
                                reason: Some("Replacement decision".into()),
                                ..Default::default()
                            },
                        )
                    })
                    .unwrap(),
                _ => (),
            }
        }
        let before = store.read(None, |c| c.issue(&id)).unwrap();
        let active = store.read(None, |c| c.active_claim(&id)).unwrap();
        let error = store
            .write(AGENT, false, |c| c.resume_chat(&id, "approved"))
            .unwrap_err();
        assert_eq!(error.code(), Code::NotPermitted, "{state}");
        assert_eq!(store.read(None, |c| c.issue(&id)).unwrap(), before);
        assert_eq!(store.read(None, |c| c.active_claim(&id)).unwrap(), active);
    }
}

#[test]
fn launched_session_cannot_reopen_or_reclaim_its_wait_to_bypass_resume() {
    let (_dir, mut store, id, _, _) = waiting_on(Some("review-ready"));
    let before = store.read(None, |c| c.issue(&id)).unwrap();
    let error = store
        .write(AGENT, false, |c| c.reopen(&id, None))
        .unwrap_err();
    assert_eq!(error.code(), Code::NotPermitted);
    assert_eq!(store.read(None, |c| c.issue(&id)).unwrap(), before);
    // Another actor may reopen normally, but that does not recover this session.
    store.write(OTHER, false, |c| c.reopen(&id, None)).unwrap();
    let error = store
        .write(AGENT, false, |c| c.claim(&id, ClaimOpts::default()))
        .unwrap_err();
    assert_eq!(error.code(), Code::NotPermitted);
    assert!(store.read(None, |c| c.active_claim(&id)).unwrap().is_none());
}
