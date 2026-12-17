#![allow(
    clippy::unwrap_used,
    reason = "Test helpers require successful fixture setup and inspection"
)]
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Barrier};

use trk_core::gate::GateOutcome;
use trk_core::model::{Claim, OnPass};
use trk_core::ops::{CheckResult, ClaimOpts, NewIssue, WaitOpts};
use trk_core::run::{RunAuthority, RunOpts, RunRecord};
use trk_core::{Code, Ctx, State, Store, StoreOpts};

const HUMAN: &str = "human:recovery@example.com";
const OWNER: &str = "agent:omp:original-session";
const OTHER: &str = "agent:omp:replacement-session";

fn setup() -> (tempfile::TempDir, Store, String) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some("2026-12-01T00:00:00Z".parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    let issue = new_issue(&mut store);
    (dir, store, issue)
}

fn new_issue(store: &mut Store) -> String {
    store
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                title: "Recover original session".into(),
                ..Default::default()
            })
        })
        .unwrap()
}

fn prepare(store: &mut Store, issue: &str, worker: bool) -> (Claim, RunRecord) {
    store
        .write(OWNER, false, |c| {
            let opts = ClaimOpts {
                worktree: Some("/original/worktree".into()),
                host: trk_core::system::hostname().map(str::to_owned),
                agent: Some("implementer".into()),
                terminal: Some("original-terminal".into()),
                launcher: Some("original-launcher".into()),
                ..Default::default()
            };
            let claim = if worker {
                c.reserve_worker("backend", 1, issue, opts)?.unwrap();
                c.active_claim(issue)?.unwrap()
            } else {
                c.claim(issue, opts)?
            };
            let run = c.prepare_run(
                claim.id,
                RunOpts {
                    branch: Some("original-branch".into()),
                    launch_intent: Some("original-launch".into()),
                },
            )?;
            Ok((c.active_claim(issue)?.unwrap(), run))
        })
        .unwrap()
}

fn start(store: &mut Store, run: &RunRecord, worker: bool) {
    store
        .write(OWNER, false, |c| {
            if worker {
                let attempt = c.worker_attempts("backend")?.remove(0);
                c.worker_phase(&attempt.id, "launching")?;
                c.worker_phase(&attempt.id, "started")?;
            } else {
                c.run_phase(&run.id, "launching")?;
                c.run_phase(&run.id, "started")?;
            }
            Ok(())
        })
        .unwrap();
}

fn launch(store: &mut Store, issue: &str, worker: bool) -> (Claim, RunRecord) {
    let (claim, run) = prepare(store, issue, worker);
    assert!(
        store
            .write(OWNER, false, |c| c.bind_run_session(&run.id))
            .unwrap()
    );
    start(store, &run, worker);
    (claim, store.read(None, |c| c.run_record(&run.id)).unwrap())
}

fn authorize(
    store: &mut Store,
    run: &RunRecord,
    generation: Option<trk_core::identity::AuthorityGeneration>,
) {
    store.opts.run_authority = Some(RunAuthority {
        run_id: run.id.clone(),
        generation,
    });
}

fn expire(store: &mut Store) {
    store.opts.now = Some(store.now() + jiff::SignedDuration::from_mins(60));
    store.write(HUMAN, false, |_| Ok(())).unwrap();
}

fn recover(store: &mut Store, issue: &str) -> trk_core::Result<Claim> {
    store.write(OWNER, false, |c| c.recover_claim(issue, &BTreeMap::new()))
}

fn waiting(store: &mut Store, issue: &str, condition: Option<&str>, on_pass: OnPass) {
    store
        .write(OWNER, false, |c| match condition {
            Some(name) => c.wait_gated(
                issue,
                "Finish the pending work",
                common::gate(name, on_pass),
            ),
            None => c.wait(
                issue,
                WaitOpts {
                    reason: Some("Finish the pending work".into()),
                    ..Default::default()
                },
            ),
        })
        .unwrap();
}

fn check(store: &mut Store, issue: &str, claim: i64, outcome: GateOutcome) -> CheckResult {
    store
        .write(HUMAN, false, |c| {
            common::record(c, issue, outcome, Some(claim))
        })
        .unwrap()
}

#[test]
fn recovery_keeps_original_route_history_and_normal_lifecycle_after_store_restart() {
    let (dir, mut store, issue) = setup();
    let (original, run) = launch(&mut store, &issue, false);
    expire(&mut store);
    let expired = store
        .read(None, |c| c.latest_claim(&issue))
        .unwrap()
        .unwrap();
    authorize(&mut store, &run, original.authority_generation);
    let opts = store.opts.clone();
    drop(store);
    let mut store = Store::open(&dir.path().join("trk.db"), opts).unwrap();
    let recovered = recover(&mut store, &issue).unwrap();
    assert_ne!(recovered.id, original.id);
    assert_eq!(recovered.authority_generation.unwrap().get(), 2);
    assert_eq!(recovered.run_id, original.run_id);
    assert_eq!(recovered.actor, original.actor);
    assert_eq!(recovered.worktree, original.worktree);
    assert_eq!(recovered.host, original.host);
    assert_eq!(recovered.agent, original.agent);
    assert_eq!(recovered.terminal, original.terminal);
    assert_eq!(recovered.launcher, original.launcher);
    assert!(recovered.lease_until > original.lease_until);
    assert_eq!(
        store.read(None, |c| c.claims(&issue)).unwrap(),
        vec![expired, recovered.clone()]
    );
    let current = store.read(None, |c| c.run_record(&run.id)).unwrap();
    assert_eq!(current.id, run.id);
    assert_eq!(current.branch, run.branch);
    assert_eq!(current.launch_intent, run.launch_intent);
    assert_eq!(current.created_at, run.created_at);
    assert_eq!(current.phase, "started");
    assert_eq!(current.ended_at, None);
    assert_eq!(current.outcome, None);
    assert_eq!(current.authority_generation.get(), 2);
    assert!(
        store
            .write(OWNER, false, |c| c.renew(&issue, None))
            .is_err()
    );
    assert!(
        store
            .write(OWNER, false, |c| c.close(&issue, "done", None, false))
            .is_err()
    );
    authorize(&mut store, &run, None);
    store
        .write(OWNER, false, |c| c.renew(&issue, None))
        .unwrap();
    waiting(&mut store, &issue, None, OnPass::Close);
    store
        .write(OWNER, false, |c| c.resume_chat(&issue, "Please continue"))
        .unwrap();
    store
        .write(OWNER, false, |c| c.close(&issue, "done", None, false))
        .unwrap();
    assert_eq!(
        store.read(None, |c| c.issue(&issue)).unwrap().state,
        State::Closed
    );
}

#[test]
fn recovery_requires_original_actor_run_and_current_generation_on_every_expiry() {
    let (_dir, mut store, issue) = setup();
    let (_, run) = launch(&mut store, &issue, false);
    expire(&mut store);
    assert!(recover(&mut store, &issue).is_err());
    authorize(
        &mut store,
        &run,
        Some(trk_core::identity::AuthorityGeneration::INITIAL),
    );
    assert!(
        store
            .write(OTHER, false, |c| c.recover_claim(&issue, &BTreeMap::new()))
            .is_err()
    );
    assert!(
        store
            .write(HUMAN, false, |c| c.recover_claim(&issue, &BTreeMap::new()))
            .is_err()
    );
    store.opts.run_authority.as_mut().unwrap().run_id = "wrong-run".to_owned().try_into().unwrap();
    assert!(recover(&mut store, &issue).is_err());
    authorize(
        &mut store,
        &run,
        Some(trk_core::identity::AuthorityGeneration::INITIAL),
    );
    let first = recover(&mut store, &issue).unwrap();
    assert!(recover(&mut store, &issue).is_err());
    expire(&mut store);
    assert!(recover(&mut store, &issue).is_err());
    authorize(&mut store, &run, first.authority_generation);
    let second = recover(&mut store, &issue).unwrap();
    assert_eq!(second.authority_generation.unwrap().get(), 3);
}

#[test]
fn bind_is_original_session_only_once_and_unstarted_expiry_cannot_recover() {
    for phase in ["reserved", "launching", "started"] {
        let (_dir, mut store, issue) = setup();
        let (_, run) = prepare(&mut store, &issue, false);
        if phase == "launching" {
            store
                .write(OWNER, false, |c| c.run_phase(&run.id, phase))
                .unwrap();
        } else if phase == "started" {
            start(&mut store, &run, false);
        }
        assert!(
            store
                .write(OTHER, false, |c| c.bind_run_session(&run.id))
                .is_err()
        );
        assert!(
            store
                .write(HUMAN, false, |c| c.bind_run_session(&run.id))
                .is_err()
        );
        assert!(
            store
                .write(OWNER, false, |c| c.bind_run_session(&run.id))
                .unwrap()
        );
        assert!(
            store
                .write(OWNER, false, |c| c.bind_run_session(&run.id))
                .is_err()
        );
        if phase == "reserved" {
            expire(&mut store);
            authorize(&mut store, &run, None);
            assert!(recover(&mut store, &issue).is_err());
        }
    }
}

#[test]
fn missing_foreign_reused_or_dead_process_evidence_cannot_recover() {
    for evidence in ["missing", "foreign-host", "reused-pid", "dead-pid"] {
        let (_dir, mut store, issue) = setup();
        let (_, run) = if evidence == "missing" {
            let prepared = prepare(&mut store, &issue, false);
            start(&mut store, &prepared.1, false);
            prepared
        } else {
            launch(&mut store, &issue, false)
        };
        match evidence {
            "foreign-host" => {
                store
                    .conn()
                    .execute(
                        "UPDATE run_session SET host = 'unrelated.invalid' WHERE run_id = ?1",
                        [&run.id],
                    )
                    .unwrap();
            }
            "reused-pid" => {
                store.conn().execute("UPDATE run_session SET birth = 'different-process-birth' WHERE run_id = ?1", [&run.id]).unwrap();
            }
            "dead-pid" => {
                let mut child = std::process::Command::new("sh")
                    .args(["-c", "exit 0"])
                    .spawn()
                    .unwrap();
                let pid = i64::from(child.id());
                child.wait().unwrap();
                store
                    .conn()
                    .execute(
                        "UPDATE run_session SET pid = ?2 WHERE run_id = ?1",
                        rusqlite::params![run.id, pid],
                    )
                    .unwrap();
            }
            _ => {}
        }
        expire(&mut store);
        authorize(&mut store, &run, None);
        assert!(recover(&mut store, &issue).is_err(), "{evidence}");
        assert!(
            store
                .read(None, |c| c.active_claim(&issue))
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn blockers_waiting_and_dry_run_do_not_revoke_original_session() {
    let (_dir, mut store, issue) = setup();
    let (_, run) = launch(&mut store, &issue, false);
    authorize(&mut store, &run, None);
    waiting(&mut store, &issue, None, OnPass::Close);
    assert_eq!(
        recover(&mut store, &issue).unwrap_err().code(),
        Code::InvalidState
    );
    store
        .write(OWNER, false, |c| c.resume_chat(&issue, "Continue"))
        .unwrap();
    expire(&mut store);
    let blocker = new_issue(&mut store);
    store
        .write(HUMAN, false, |c| c.dep_add(&blocker, &issue))
        .unwrap();
    assert_eq!(
        recover(&mut store, &issue).unwrap_err().code(),
        Code::Blocked
    );
    store
        .write(HUMAN, false, |c| c.dep_rm(&blocker, &issue))
        .unwrap();
    let before = store.read(None, |c| c.claims(&issue)).unwrap();
    store
        .write(OWNER, true, |c| c.recover_claim(&issue, &BTreeMap::new()))
        .unwrap();
    assert_eq!(store.read(None, |c| c.claims(&issue)).unwrap(), before);
    assert_eq!(
        store.read(None, |c| c.issue(&issue)).unwrap().state,
        State::Open
    );
    recover(&mut store, &issue).unwrap();
}

#[test]
fn deliberate_lifecycle_changes_permanently_revoke_recovery() {
    for action in [
        "release",
        "close",
        "reopen",
        "expired-close-reopen",
        "replacement",
        "session-exit",
        "expired-session-exit",
        "expired-unscoped-exit",
    ] {
        let (_dir, mut store, issue) = setup();
        let (_, run) = launch(&mut store, &issue, false);
        match action {
            "release" => store
                .write(OWNER, false, |c| c.release_claim(&issue, false, None))
                .unwrap(),
            "close" => {
                store
                    .write(OWNER, false, |c| c.close(&issue, "done", None, false))
                    .unwrap();
                store
                    .write(HUMAN, false, |c| c.reopen(&issue, None))
                    .unwrap();
            }
            "reopen" => {
                waiting(&mut store, &issue, None, OnPass::Close);
                store
                    .write(HUMAN, false, |c| c.reopen(&issue, None))
                    .unwrap();
            }
            "expired-close-reopen" => {
                expire(&mut store);
                store
                    .write(HUMAN, false, |c| c.close(&issue, "done", None, false))
                    .unwrap();
                store
                    .write(HUMAN, false, |c| c.reopen(&issue, None))
                    .unwrap();
            }
            "replacement" => {
                expire(&mut store);
                store
                    .write(OTHER, false, |c| c.claim(&issue, ClaimOpts::default()))
                    .unwrap();
                store
                    .write(OTHER, false, |c| c.release_claim(&issue, false, None))
                    .unwrap();
            }
            _ => {
                if action.starts_with("expired-") {
                    expire(&mut store);
                }
                if action != "expired-unscoped-exit" {
                    authorize(&mut store, &run, None);
                }
                store
                    .write(OWNER, false, |c| c.run_session_ended())
                    .unwrap();
            }
        }
        authorize(&mut store, &run, None);
        assert!(recover(&mut store, &issue).is_err(), "{action}");
        assert!(
            store
                .write(OWNER, false, |c| c.bind_run_session(&run.id))
                .is_err(),
            "{action}"
        );
    }
}

#[test]
fn rejected_reopen_of_open_issue_does_not_change_recovery_authority() {
    let (_dir, mut store, issue) = setup();
    let (_, run) = launch(&mut store, &issue, false);
    expire(&mut store);
    assert_eq!(
        store
            .write(HUMAN, false, |c| c.reopen(&issue, None))
            .unwrap_err()
            .code(),
        Code::InvalidState
    );
    authorize(&mut store, &run, None);
    recover(&mut store, &issue).unwrap();
}

#[test]
fn worker_recovery_requires_configured_capacity_and_revives_the_same_attempt() {
    let (_dir, mut store, issue) = setup();
    let (_, run) = launch(&mut store, &issue, true);
    let attempt = store
        .read(None, |c| c.worker_attempts("backend"))
        .unwrap()
        .remove(0);
    expire(&mut store);
    assert!(
        store
            .read(None, |c| c.worker_attempts("backend"))
            .unwrap()
            .is_empty()
    );
    authorize(&mut store, &run, None);
    assert!(recover(&mut store, &issue).is_err());
    let zero = BTreeMap::from([("backend".into(), 0)]);
    assert!(
        store
            .write(OWNER, false, |c| c.recover_claim(&issue, &zero))
            .is_err()
    );
    store.opts.run_authority = None;
    let other = new_issue(&mut store);
    store
        .write(OTHER, false, |c| {
            c.reserve_worker("backend", 1, &other, ClaimOpts::default())
        })
        .unwrap()
        .unwrap();
    authorize(&mut store, &run, None);
    let caps = BTreeMap::from([("backend".into(), 1)]);
    assert!(
        store
            .write(OWNER, false, |c| c.recover_claim(&issue, &caps))
            .is_err()
    );
    store.opts.run_authority = None;
    store
        .write(OTHER, false, |c| c.release_claim(&other, false, None))
        .unwrap();
    authorize(&mut store, &run, None);
    let claim = store
        .write(OWNER, false, |c| c.recover_claim(&issue, &caps))
        .unwrap();
    let restored = store
        .read(None, |c| c.worker_attempts("backend"))
        .unwrap()
        .remove(0);
    assert_eq!(restored.id, attempt.id);
    assert_eq!(restored.run_id, attempt.run_id);
    assert_eq!(restored.pid, attempt.pid);
    assert_eq!(restored.created_at, attempt.created_at);
    assert_eq!(restored.host, attempt.host);
    assert_eq!(restored.claim, claim.id);
    assert_eq!(restored.phase, "started");
    waiting(&mut store, &issue, None, OnPass::Close);
    assert_eq!(
        store.read(None, |c| c.worker_attempts("backend")).unwrap()[0].id,
        attempt.id
    );
    store
        .write(OWNER, false, |c| c.run_session_ended())
        .unwrap();
    assert!(
        store
            .read(None, |c| c.worker_attempts("backend"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn expired_workers_need_installation_capacity_but_manual_sessions_do_not() {
    for worker in [true, false] {
        let (_dir, mut store, issue) = setup();
        store.opts.worker_capacity = Some(1);
        let (_, run) = launch(&mut store, &issue, worker);
        expire(&mut store);
        let other = new_issue(&mut store);
        store
            .write(OTHER, false, |c| {
                c.reserve_worker("frontend", 1, &other, ClaimOpts::default())
            })
            .unwrap()
            .unwrap();
        authorize(&mut store, &run, None);
        let caps = BTreeMap::from([("backend".into(), 1)]);
        if worker {
            let error = store
                .write(OWNER, false, |c| c.recover_claim(&issue, &caps))
                .unwrap_err();
            assert_eq!(error.code(), Code::InvalidState);
            assert!(error.message().contains("installation"));
            assert!(
                store
                    .read(None, |c| c.active_claim(&issue))
                    .unwrap()
                    .is_none()
            );
            store.opts.run_authority = None;
            store
                .write(OTHER, false, |c| c.release_claim(&other, false, None))
                .unwrap();
            authorize(&mut store, &run, None);
        }
        let claim = store
            .write(OWNER, false, |c| c.recover_claim(&issue, &caps))
            .unwrap();
        assert_eq!(claim.run_id.as_deref(), Some(run.id.as_str()));
        assert_eq!(
            store
                .read(None, |c: &Ctx<'_>| c.worker_capacity_remaining())
                .unwrap(),
            Some(0)
        );
    }
}

#[test]
fn recovery_and_replacement_are_serialized_for_issue_and_worker_capacity() {
    for worker in [false, true] {
        let (dir, mut store, issue) = setup();
        let (_, run) = launch(&mut store, &issue, worker);
        expire(&mut store);
        let competing_issue = if worker {
            new_issue(&mut store)
        } else {
            issue.clone()
        };
        let barrier = Arc::new(Barrier::new(2));
        let mut replacement = Store::open(&dir.path().join("trk.db"), store.opts.clone()).unwrap();
        authorize(&mut store, &run, None);
        let mut recovery = Store::open(&dir.path().join("trk.db"), store.opts.clone()).unwrap();
        let recovery_issue = issue.clone();
        let recovery_barrier = barrier.clone();
        let recovery_thread = std::thread::spawn(move || {
            recovery_barrier.wait();
            recovery
                .write(OWNER, false, |c| {
                    c.recover_claim(&recovery_issue, &BTreeMap::from([("backend".into(), 1)]))
                })
                .is_ok()
        });
        let replacement_thread = std::thread::spawn(move || {
            barrier.wait();
            if worker {
                replacement
                    .write(OTHER, false, |c| {
                        c.reserve_worker("backend", 1, &competing_issue, ClaimOpts::default())
                    })
                    .unwrap()
                    .is_some()
            } else {
                replacement
                    .write(OTHER, false, |c| {
                        c.claim(&competing_issue, ClaimOpts::default())
                    })
                    .is_ok()
            }
        });
        let recovered = recovery_thread.join().unwrap();
        let replaced = replacement_thread.join().unwrap();
        assert_ne!(recovered, replaced);
        if worker {
            let owned = store.read(None, |c| c.worker_attempts("backend")).unwrap();
            assert_eq!(owned.len(), 1);
            assert_eq!(owned[0].actor, if recovered { OWNER } else { OTHER });
        } else {
            let active = store
                .read(None, |c| c.active_claim(&issue))
                .unwrap()
                .unwrap();
            assert_eq!(active.actor, if recovered { OWNER } else { OTHER });
        }
    }
}

#[test]
fn recovery_preserves_failure_evidence_and_does_not_reset_wake_budget() {
    let (_dir, mut store, issue) = setup();
    store.opts.max_wakes = 1;
    let (original, run) = launch(&mut store, &issue, false);
    waiting(&mut store, &issue, Some("condition"), OnPass::Close);
    assert!(matches!(
        check(&mut store, &issue, original.id, GateOutcome::NeedsAttention),
        CheckResult::Woken { .. }
    ));
    let before = store.read(None, |c| c.events(&issue)).unwrap();
    let cause = before
        .iter()
        .rev()
        .find(|event| event.op == "claim")
        .unwrap()
        .payload["restoration_cause"]
        .clone();
    expire(&mut store);
    authorize(&mut store, &run, None);
    let recovered = recover(&mut store, &issue).unwrap();
    assert_eq!(store.read(None, |c| c.issue(&issue)).unwrap().wake_count, 1);
    let events = store.read(None, |c| c.events(&issue)).unwrap();
    let event = events
        .iter()
        .rev()
        .find(|event| event.op == "claim")
        .unwrap();
    assert_eq!(event.payload["restoration_cause"], cause);
    waiting(&mut store, &issue, Some("condition"), OnPass::Close);
    store.opts.run_authority = None;
    assert_eq!(
        check(
            &mut store,
            &issue,
            recovered.id,
            GateOutcome::NeedsAttention
        ),
        CheckResult::Failed
    );
    assert_eq!(
        store.read(None, |c| c.issue(&issue)).unwrap().state,
        State::Open
    );
    authorize(&mut store, &run, None);
    assert!(recover(&mut store, &issue).is_err());
}

#[test]
fn recovery_preserves_pass_wake_lineage_and_pending_work_on_subsequent_expiry() {
    let (_dir, mut store, issue) = setup();
    store.opts.max_wakes = 0;
    let (original, run) = launch(&mut store, &issue, false);
    waiting(&mut store, &issue, Some("condition"), OnPass::Wake);
    assert!(matches!(
        check(&mut store, &issue, original.id, GateOutcome::Satisfied),
        CheckResult::PassWoken { .. }
    ));
    waiting(&mut store, &issue, None, OnPass::Close);
    store
        .write(OWNER, false, |c| c.resume_chat(&issue, "Finish it"))
        .unwrap();
    expire(&mut store);
    authorize(&mut store, &run, None);
    recover(&mut store, &issue).unwrap();
    assert_eq!(store.read(None, |c| c.issue(&issue)).unwrap().wake_count, 0);
    let error = store
        .write(OWNER, false, |c| {
            c.wait_gated(
                &issue,
                "Try a second pass wake",
                common::gate("condition", OnPass::Wake),
            )
        })
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidState);
    expire(&mut store);
    let events = store.read(None, |c| c.events(&issue)).unwrap();
    assert!(events.iter().any(|event| {
        event.op == "note"
            && event.payload["body"]
                .as_str()
                .is_some_and(|body| body.contains("Finish it") && body.contains("lease expired"))
    }));
}

#[test]
fn another_live_process_is_not_the_original_supervisor() {
    let (_dir, mut store, issue) = setup();
    let (_, run) = launch(&mut store, &issue, false);
    let mut child = std::process::Command::new("sh")
        .args(["-c", "read line"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let process = trk_core::system::process_identity(i64::from(child.id())).unwrap();
    store
        .conn()
        .execute(
            "UPDATE run_session SET pid = ?2, birth = ?3 WHERE run_id = ?1",
            rusqlite::params![run.id, process.pid, process.birth],
        )
        .unwrap();
    expire(&mut store);
    authorize(&mut store, &run, None);
    let result = recover(&mut store, &issue);
    drop(child.stdin.take());
    child.wait().unwrap();
    assert_eq!(result.unwrap_err().code(), Code::NotPermitted);
    assert!(
        store
            .read(None, |c| c.active_claim(&issue))
            .unwrap()
            .is_none()
    );
}
