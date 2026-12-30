#![allow(
    clippy::unwrap_used,
    reason = "Test helpers require successful fixture setup and inspection"
)]

mod common;

use trk_core::gate::GateOutcome;
use trk_core::model::OnPass;
use trk_core::ops::{CheckResult, ClaimOpts, Edit, NewIssue, WaitOpts};
use trk_core::worker::WorkerAttempt;
use trk_core::{Code, Ctx, State, Store, StoreOpts};

const HUMAN: &str = "human:alice@example.com";
const OWNER: &str = "agent:omp:worker-session";
const OTHER: &str = "agent:omp:other-session";

fn setup() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some("2026-01-01T00:00:00Z".parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    (dir, store)
}

fn create(store: &mut Store) -> String {
    store
        .write(HUMAN, false, |ctx| {
            ctx.create(NewIssue {
                title: "Worker task".into(),
                ..Default::default()
            })
        })
        .unwrap()
}

fn reserve(store: &mut Store, issue: &str) -> WorkerAttempt {
    store
        .write(OWNER, false, |ctx| {
            ctx.reserve_worker(
                "bugs",
                1,
                issue,
                ClaimOpts {
                    host: trk_core::system::hostname().map(str::to_owned),
                    agent: Some("implementer".into()),
                    terminal: Some("worker-terminal".into()),
                    launcher: Some("worker-launcher".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap()
        .unwrap()
}

fn all_events(store: &Store) -> Vec<trk_core::model::Event> {
    store.read(None, |ctx: &Ctx<'_>| ctx.all_events()).unwrap()
}

fn worker_settings(store: &Store) -> Vec<trk_core::worker::WorkerSetting> {
    store
        .read(None, |ctx: &Ctx<'_>| ctx.worker_settings())
        .unwrap()
}

fn worker_names(store: &Store) -> Vec<String> {
    store
        .read(None, |ctx: &Ctx<'_>| ctx.worker_names())
        .unwrap()
}

fn attempts(store: &Store) -> Vec<WorkerAttempt> {
    store.read(None, |ctx| ctx.worker_attempts("bugs")).unwrap()
}

fn phase(store: &mut Store, attempt: &WorkerAttempt, phase: &str) -> bool {
    store
        .write(OWNER, false, |ctx| ctx.worker_phase(&attempt.id, phase))
        .unwrap()
}

fn wait(store: &mut Store, issue: &str, gate: Option<&str>) {
    store
        .write(OWNER, false, |ctx| match gate {
            Some(name) => {
                ctx.wait_gated(issue, "Pending decision", common::gate(name, OnPass::Close))
            }
            None => ctx.wait(
                issue,
                WaitOpts {
                    reason: Some("Pending decision".into()),
                    ..Default::default()
                },
            ),
        })
        .unwrap();
}

#[test]
fn reservation_capacity_persists_across_connections_and_rejects_duplicate_issues() {
    let (dir, mut store) = setup();
    let first = create(&mut store);
    let second = create(&mut store);
    let attempt = reserve(&mut store, &first);
    assert_eq!(attempt.phase, "reserved");
    assert_eq!(attempt.actor, OWNER);
    assert_eq!(attempt.id, attempt.claim.to_string());
    assert_eq!(attempt.pid, i64::from(std::process::id()));
    assert_eq!(attempt.host.as_deref(), trk_core::system::hostname());
    let mut competing = Store::open(&dir.path().join("trk.db"), store.opts.clone()).unwrap();
    assert!(
        competing
            .write(OTHER, false, |ctx| {
                ctx.reserve_worker("bugs", 1, &second, ClaimOpts::default())
            })
            .unwrap()
            .is_none()
    );
    assert_eq!(
        store.read(None, |ctx| ctx.issue(&second)).unwrap().state,
        State::Open
    );
    assert!(
        competing
            .write(OTHER, false, |ctx| {
                ctx.reserve_worker("different", 1, &first, ClaimOpts::default())
            })
            .is_err()
    );
    assert!(
        store
            .conn()
            .execute(
                "INSERT INTO worker_attempt SELECT id || '-duplicate', 'different', issue, actor,
            claim, phase, pid, host, created_at, run_id FROM worker_attempt WHERE id = ?1",
                [&attempt.id],
            )
            .is_err()
    );
    assert_eq!(attempts(&store)[0].id, attempt.id);
}

#[test]
fn scoped_workers_share_installation_capacity_but_not_issues_or_local_slots() {
    let (_dir, mut store) = setup();
    let remaining = |store: &Store| {
        store
            .read(None, |c: &Ctx<'_>| c.worker_capacity_remaining())
            .unwrap()
    };
    let global = create(&mut store);
    let create_local = |store: &mut Store, clone: &str| {
        store
            .write(HUMAN, false, |c| {
                let id = c.create(NewIssue {
                    title: "Local task".into(),
                    repository: Some(trk_core::repository::Checkout {
                        primary_root: format!("/work/{clone}/api"),
                        git_common_dir: format!("/work/{clone}/api/.git"),
                        git_identity: format!("device:inode:{clone}"),
                    }),
                    ..Default::default()
                })?;
                let repository = c.issue(&id)?.repository_id.unwrap();
                Ok((id, format!("repo:{repository}:bugs")))
            })
            .unwrap()
    };
    let (local, worker) = create_local(&mut store, "one");
    let (other, second_worker) = create_local(&mut store, "two");
    assert_eq!(
        store
            .write(OTHER, false, |c| {
                c.reserve_worker(&worker, 1, &other, ClaimOpts::default())
            })
            .unwrap_err()
            .code(),
        Code::InvalidState
    );
    assert_eq!(remaining(&store), None);
    store.opts.worker_capacity = Some(2);
    assert_eq!(
        store
            .write(OTHER, false, |c| {
                c.reserve_worker(&worker, 1, &global, ClaimOpts::default())
            })
            .unwrap_err()
            .code(),
        Code::InvalidState
    );
    let attempt = reserve(&mut store, &global);
    phase(&mut store, &attempt, "launching");
    phase(&mut store, &attempt, "started");
    wait(&mut store, &global, None);
    assert_eq!(remaining(&store), Some(2));
    store
        .write(OTHER, false, |c| {
            c.reserve_worker(&worker, 1, &local, ClaimOpts::default())
        })
        .unwrap()
        .unwrap();
    assert_eq!(remaining(&store), Some(1));
    store.opts.worker_capacity = Some(1);
    assert!(
        store
            .write("agent:omp:third", false, |c| {
                c.reserve_worker("another", 1, &other, ClaimOpts::default())
            })
            .unwrap()
            .is_none()
    );
    assert_eq!(remaining(&store), Some(0));
    assert!(
        store
            .write(OWNER, false, |c| c.request_chat_resume(&global, "Continue"))
            .unwrap()
            .is_none()
    );
    store
        .write(OTHER, false, |c| c.release_claim(&local, false, None))
        .unwrap();
    assert_eq!(remaining(&store), Some(1));
    assert_eq!(
        store
            .read(None, |c| c.worker_available(&second_worker, 1))
            .unwrap(),
        0
    );
    store
        .write(OWNER, false, |c| c.resume_chat(&global, "Continue"))
        .unwrap();
    assert_eq!(remaining(&store), Some(0));
    store
        .write(OWNER, false, |c| c.release_claim(&global, false, None))
        .unwrap();
    assert_eq!(remaining(&store), Some(1));
    store
        .write("agent:omp:third", false, |c| {
            c.reserve_worker(&second_worker, 1, &other, ClaimOpts::default())
        })
        .unwrap()
        .unwrap();
}

#[test]
fn reservation_failure_rolls_back_claim_and_capacity() {
    let (_dir, mut store) = setup();
    let issue = create(&mut store);
    let result: trk_core::Result<()> = store.write(OWNER, false, |ctx| {
        ctx.reserve_worker("bugs", 1, &issue, ClaimOpts::default())?;
        Err(trk_core::Error::new(Code::Internal, "abort transaction"))
    });
    assert!(result.is_err());
    assert!(attempts(&store).is_empty());
    assert!(
        store
            .read(None, |ctx| ctx.active_claim(&issue))
            .unwrap()
            .is_none()
    );
    let attempt = reserve(&mut store, &issue);
    assert_eq!(attempt.issue, issue);
}

#[test]
fn phases_require_the_exact_actor_and_order_but_allow_a_fast_wait() {
    let (_dir, mut store) = setup();
    let issue = create(&mut store);
    let attempt = reserve(&mut store, &issue);
    assert_eq!(
        store
            .write(OTHER, false, |ctx| {
                ctx.worker_phase(&attempt.id, "launching")
            })
            .unwrap_err()
            .code(),
        Code::NotClaimant
    );
    assert_eq!(
        store
            .write(OWNER, false, |ctx| {
                ctx.worker_phase(&attempt.id, "started")
            })
            .unwrap_err()
            .code(),
        Code::InvalidState
    );
    assert!(phase(&mut store, &attempt, "launching"));
    wait(&mut store, &issue, None);
    store.opts.worker_capacity = Some(1);
    let fresh = create(&mut store);
    assert!(attempts(&store)[0].occupies_slot);
    store
        .write(OTHER, false, |c| {
            assert_eq!(c.worker_occupied("bugs")?, 1);
            assert_eq!(c.worker_capacity_remaining()?, Some(0));
            assert!(
                c.reserve_worker("other", 1, &fresh, ClaimOpts::default())?
                    .is_none()
            );
            Ok(())
        })
        .unwrap();
    assert!(phase(&mut store, &attempt, "started"));
    assert_eq!(attempts(&store)[0].phase, "started");
    assert!(!attempts(&store)[0].occupies_slot);
    assert_eq!(
        store.read(None, |c| c.worker_available("bugs", 1)).unwrap(),
        1
    );
    store
        .write(HUMAN, false, |ctx| ctx.close(&issue, "done", None, false))
        .unwrap();
    assert!(!phase(&mut store, &attempt, "started"));
    assert!(attempts(&store).is_empty());
}

#[test]
fn chat_restoration_does_not_confirm_a_pending_launch() {
    for (worker, installation) in [(1usize, None), (2, Some(1)), (2, Some(2))] {
        let (_dir, mut store) = setup();
        store.opts.worker_capacity = installation;
        store.opts.worker_limits = std::sync::Arc::new(worker);
        let issue = create(&mut store);
        let attempt = reserve(&mut store, &issue);
        phase(&mut store, &attempt, "launching");
        wait(&mut store, &issue, None);
        if worker == 1 || installation == Some(1) {
            let replacement = store
                .write(OTHER, false, |c| {
                    let previous = c.session_claim(&issue)?.unwrap();
                    let wait = c.accepted_wait(&issue)?.unwrap();
                    c.claim_replacing_wait(
                        &previous,
                        &wait.wait_id,
                        c.issue_revision(&issue)?,
                        "Replace",
                        ClaimOpts {
                            on_behalf_of: Some(HUMAN.into()),
                            ..Default::default()
                        },
                    )
                })
                .unwrap_err();
            assert_eq!(replacement.code(), Code::Busy);
        }
        let restored = store
            .write(OWNER, false, |c| c.request_chat_resume(&issue, "Continue"))
            .unwrap()
            .unwrap();
        assert_eq!(restored.authority_generation.unwrap().get(), 2);
        assert_eq!(attempts(&store)[0].claim, restored.id);
        wait(&mut store, &issue, None);
        store
            .read(None, |c| {
                assert_eq!(c.worker_attempts("bugs")?[0].phase, "launching");
                assert_eq!(c.worker_occupied("bugs")?, 1);
                assert_eq!(c.worker_capacity_remaining()?, installation.map(|n| n - 1));
                Ok(())
            })
            .unwrap();
        assert!(phase(&mut store, &attempt, "started"));
        store
            .read(None, |c| {
                assert_eq!(c.worker_occupied("bugs")?, 0);
                assert_eq!(c.worker_capacity_remaining()?, installation);
                Ok(())
            })
            .unwrap();
    }
}

#[test]
fn a_late_address_preserves_gate_observation_but_requires_new_delivery_keys() {
    let (_dir, mut store) = setup();
    let issue = create(&mut store);
    let attempt = reserve(&mut store, &issue);
    store
        .write(OWNER, false, |c| c.begin_worker_launch(&attempt.id))
        .unwrap();
    wait(&mut store, &issue, Some("review-ready"));
    let (accepted, gate) = store
        .write(HUMAN, false, |c| {
            let accepted = c.accepted_wait(&issue)?.unwrap();
            let gate =
                c.reserve_execution(&issue, trk_core::execution::Kind::Gate, Some(&accepted))?;
            Ok((accepted, gate))
        })
        .unwrap();
    store
        .write(OWNER, false, |c| {
            c.finish_worker_launch(&attempt.id, "actual")
        })
        .unwrap();
    store
        .write(HUMAN, false, |c| {
            assert!(gate.current(c)?);
            assert!(c.worker_route_pending(accepted.original_claim.as_ref().unwrap())?);
            gate.release(c)?;
            let bound = c.accepted_wait(&issue)?.unwrap();
            assert_eq!(bound.wait_id, accepted.wait_id);
            assert_eq!(bound.revision, accepted.revision);
            let claim = bound.original_claim.as_ref().unwrap();
            assert_eq!(claim.terminal.as_deref(), Some("actual"));
            assert!(!c.worker_route_pending(claim)?);
            let resumed =
                c.reserve_execution(&issue, trk_core::execution::Kind::Resume, Some(&bound))?;
            assert!(resumed.owner.resources.contains("session:actual"));
            assert!(!resumed.owner.resources.contains("session:worker-terminal"));
            resumed.release(c)
        })
        .unwrap();
    assert!(
        store
            .write(OWNER, false, |c| c
                .finish_worker_launch(&attempt.id, "wrong"))
            .is_err()
    );
    assert_eq!(
        store
            .read(None, |c| c.session_claim(&issue))
            .unwrap()
            .unwrap()
            .terminal
            .as_deref(),
        Some("actual")
    );
}

#[test]
fn waits_retain_ownership_and_chat_reacquires_the_slot_only_after_release() {
    let (_dir, mut store) = setup();
    let issue = create(&mut store);
    let other = create(&mut store);
    let attempt = reserve(&mut store, &issue);
    phase(&mut store, &attempt, "launching");
    phase(&mut store, &attempt, "started");
    wait(&mut store, &issue, None);
    assert_eq!(attempts(&store)[0].claim, attempt.claim);
    assert!(!attempts(&store)[0].occupies_slot);
    let busy = store
        .write(OTHER, false, |ctx| {
            ctx.reserve_worker("bugs", 1, &other, ClaimOpts::default())
        })
        .unwrap()
        .unwrap();
    assert!(busy.occupies_slot);
    assert_eq!(
        store
            .write(OWNER, false, |c| c.resume_chat(&issue, "Continue"))
            .unwrap_err()
            .code(),
        Code::Busy
    );
    assert!(
        store
            .write(OWNER, false, |c| c.request_chat_resume(&issue, "Continue"))
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .read(None, |c| c.active_claim(&issue))
            .unwrap()
            .is_none()
    );
    assert_eq!(store.read(None, |c| c.claims(&issue)).unwrap().len(), 1);
    store
        .write(OTHER, false, |c| c.release_claim(&other, false, None))
        .unwrap();
    let restored = store
        .write(OWNER, false, |ctx| ctx.resume_chat(&issue, "Continue"))
        .unwrap();
    assert_ne!(restored.id, attempt.claim);
    let outstanding = attempts(&store);
    assert_eq!(outstanding[0].id, attempt.id);
    assert_eq!(outstanding[0].claim, restored.id);
    store
        .write(OWNER, false, |ctx| ctx.release_claim(&issue, false, None))
        .unwrap();
    assert!(attempts(&store).is_empty());
    assert!(
        store
            .write("agent:omp:fresh", false, |ctx| {
                ctx.reserve_worker("bugs", 1, &other, ClaimOpts::default())
            })
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_fenced_send_does_not_block_an_independent_queued_session() {
    let (_dir, mut store) = setup();
    store.opts.worker_capacity = Some(1);
    let first = create(&mut store);
    let second = create(&mut store);
    let busy = create(&mut store);
    let fresh = create(&mut store);
    for id in [&first, &second] {
        let attempt = store
            .write(OWNER, false, |c| {
                c.reserve_worker(
                    "bugs",
                    1,
                    id,
                    ClaimOpts {
                        terminal: Some(format!("session-{id}")),
                        host: trk_core::system::hostname().map(str::to_owned),
                        launcher: Some("worker-launcher".into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap()
            .unwrap();
        phase(&mut store, &attempt, "launching");
        phase(&mut store, &attempt, "started");
        wait(&mut store, id, None);
    }
    reserve(&mut store, &busy);
    store
        .write(OWNER, false, |c| {
            for id in [&first, &second] {
                assert!(c.request_chat_resume(id, "Continue")?.is_none());
            }
            c.release_claim(&busy, false, None)?;
            let send = c.reserve_execution(&first, trk_core::execution::Kind::Send, None)?;
            send.phase(c, "delivering", None)?;
            assert_eq!(c.next_resumption()?.unwrap().issue, second);
            assert_eq!(c.worker_available("bugs", 1)?, 0);
            let unrelated = c.reserve_execution(&second, trk_core::execution::Kind::Send, None)?;
            assert!(c.next_resumption()?.is_none());
            assert_eq!(c.worker_available("bugs", 1)?, 1);
            assert_eq!(c.worker_available("other", 1)?, 1);
            assert!(
                c.reserve_worker("other", 1, &fresh, ClaimOpts::default())?
                    .is_some()
            );
            c.release_claim(&fresh, false, None)?;
            unrelated.release(c)?;
            assert_eq!(c.worker_available("other", 1)?, 0);
            send.phase(c, "finished", None)?;
            send.release(c)?;
            assert_eq!(c.next_resumption()?.unwrap().issue, first);
            Ok(())
        })
        .unwrap();
}

#[test]
fn backed_up_gate_request_wins_once_against_concurrent_admissions() {
    for worker in ["bugs", "other"] {
        let (dir, mut store) = setup();
        store.opts.worker_capacity = Some(1);
        let first = create(&mut store);
        let second = create(&mut store);
        let fresh = create(&mut store);
        let attempt = reserve(&mut store, &first);
        phase(&mut store, &attempt, "launching");
        phase(&mut store, &attempt, "started");
        wait(&mut store, &first, Some("review-ready"));
        store
            .write(OTHER, false, |c| {
                c.reserve_worker(worker, 1, &second, ClaimOpts::default())
            })
            .unwrap()
            .unwrap();
        let original = Some(attempt.claim);
        assert_eq!(
            store
                .write(HUMAN, false, |c| {
                    common::record(c, &first, GateOutcome::NeedsAttention, original)
                })
                .unwrap(),
            CheckResult::Deferred
        );
        let result = store
            .read(None, |c| {
                assert_eq!(c.issue(&first)?.wake_count, 0);
                assert!(c.active_claim(&first)?.is_none());
                assert_eq!(c.check_queue(true)?, [] as [trk_core::model::Issue; 0]);
                assert!(c.next_resumption()?.is_none());
                let wait = c.accepted_wait(&first)?.unwrap();
                Ok(c.latest_gate_result(&wait.wait_id)?.unwrap().result_id)
            })
            .unwrap();
        let backup = dir.path().join("restored.db");
        store.backup(&backup).unwrap();
        let opts = store.opts.clone();
        drop(store);
        let mut restored = Store::open(&backup, opts.clone()).unwrap();
        restored
            .write(OTHER, false, |c| c.release_claim(&second, false, None))
            .unwrap();
        let start = std::sync::Barrier::new(3);
        std::thread::scope(|scope| {
            let wake = || {
                let mut conn = Store::open(&backup, opts.clone()).unwrap();
                start.wait();
                conn.write(HUMAN, false, |c| {
                    c.restore_gate_result(&first, &result, original)
                })
                .unwrap()
            };
            let a = scope.spawn(wake);
            let b = scope.spawn(wake);
            start.wait();
            assert!(
                restored
                    .write(OTHER, false, |c| {
                        c.reserve_worker(worker, 1, &fresh, ClaimOpts::default())
                    })
                    .unwrap()
                    .is_none()
            );
            let results = [a.join().unwrap(), b.join().unwrap()];
            assert!(results.contains(&CheckResult::Skipped));
            assert!(
                results
                    .iter()
                    .any(|r| matches!(r, CheckResult::Woken { .. }))
            );
        });
        restored
            .write(HUMAN, false, |c| {
                let claim = c.active_claim(&first)?.unwrap();
                assert_eq!(claim.run_id.as_deref(), Some(attempt.run_id.as_str()));
                assert_eq!(claim.authority_generation.unwrap().get(), 2);
                assert_eq!(c.issue(&first)?.wake_count, 1);
                assert_eq!(c.worker_capacity_remaining()?, Some(0));
                assert!(c.resumptions()?.is_empty());
                assert!(c.check_wake_failed(&first, claim.id)?);
                assert_eq!(c.worker_capacity_remaining()?, Some(1));
                Ok(())
            })
            .unwrap();
        assert!(
            restored
                .write(OTHER, false, |c| {
                    c.reserve_worker(worker, 1, &fresh, ClaimOpts::default())
                })
                .unwrap()
                .is_some()
        );
    }
}

#[test]
fn condition_wake_retains_identity_and_failed_wake_delivery_ends_it() {
    let (_dir, mut store) = setup();
    let issue = create(&mut store);
    let attempt = reserve(&mut store, &issue);
    phase(&mut store, &attempt, "launching");
    phase(&mut store, &attempt, "started");
    wait(&mut store, &issue, Some("review-ready"));
    let result = store
        .write(HUMAN, false, |ctx| {
            common::record(
                ctx,
                &issue,
                GateOutcome::NeedsAttention,
                Some(attempt.claim),
            )
        })
        .unwrap();
    let CheckResult::Woken { claim } = result else {
        panic!("expected wake");
    };
    assert_ne!(claim, attempt.claim);
    assert_eq!(attempts(&store)[0].claim, claim);
    let restored = store
        .read(None, |ctx| ctx.active_claim(&issue))
        .unwrap()
        .unwrap();
    assert_eq!(restored.actor, OWNER);
    assert_eq!(restored.host.as_deref(), trk_core::system::hostname());
    assert_eq!(restored.agent.as_deref(), Some("implementer"));
    assert_eq!(restored.terminal.as_deref(), Some("worker-terminal"));
    assert_eq!(restored.launcher.as_deref(), Some("worker-launcher"));
    store
        .write(HUMAN, false, |ctx| ctx.check_wake_failed(&issue, claim))
        .unwrap();
    assert!(attempts(&store).is_empty());
    assert_eq!(
        store.read(None, |ctx| ctx.issue(&issue)).unwrap().state,
        State::Open
    );
}

#[test]
fn late_launcher_reply_after_exit_only_binds_the_exact_wait() {
    for superseded in [false, true] {
        let (dir, mut store) = setup();
        let issue = create(&mut store);
        let attempt = reserve(&mut store, &issue);
        store
            .write(OWNER, false, |c| c.begin_worker_launch(&attempt.id))
            .unwrap();
        wait(&mut store, &issue, None);
        let wait_id = store
            .write(HUMAN, false, |c| {
                let claim = c.session_claim(&issue)?.unwrap();
                let wait = c.accepted_wait(&issue)?.unwrap();
                assert!(c.defer_human_resume(&claim, &wait.wait_id, "Proceed", false, true)?);
                Ok(wait.wait_id)
            })
            .unwrap();
        store
            .write(OWNER, false, |c| c.worker_session_ended())
            .unwrap();
        let mut reopened = Store::open(&dir.path().join("trk.db"), store.opts.clone()).unwrap();
        drop(store);
        reopened
            .read(None, |c| {
                assert_eq!(c.worker_occupied("bugs")?, 0);
                assert!(c.next_resumption()?.is_none());
                assert_eq!(
                    c.run_record(&attempt.run_id)?.terminal,
                    c.session_claim(&issue)?.unwrap().terminal
                );
                Ok(())
            })
            .unwrap();
        if superseded {
            reopened
                .write(HUMAN, false, |c| c.reopen(&issue, None))
                .unwrap();
            reopened
                .write(OTHER, false, |c| {
                    c.reserve_worker(
                        "bugs",
                        1,
                        &issue,
                        ClaimOpts {
                            terminal: Some("new-terminal".into()),
                            ..Default::default()
                        },
                    )?
                    .unwrap();
                    c.wait(
                        &issue,
                        WaitOpts {
                            reason: Some("New decision".into()),
                            ..Default::default()
                        },
                    )
                })
                .unwrap();
        }
        assert!(
            reopened
                .write(OTHER, false, |c| c
                    .finish_worker_launch(&attempt.id, "foreign"))
                .is_err()
        );
        reopened
            .write(OWNER, false, |c| {
                c.finish_worker_launch(&attempt.id, "actual")
            })
            .unwrap();
        reopened
            .read(None, |c| {
                let run = c.run_record(&attempt.run_id)?;
                assert_eq!(run.outcome.as_deref(), Some("session_ended"));
                assert!(c.active_claim(&issue)?.is_none());
                let current = c.accepted_wait(&issue)?.unwrap();
                let claim = c.session_claim(&issue)?.unwrap();
                assert!(claim.matches_waiting_session(current.original_claim.as_ref().unwrap()));
                if superseded {
                    assert_ne!(current.wait_id, wait_id);
                    assert_eq!(claim.terminal.as_deref(), Some("new-terminal"));
                    assert!(c.resumption(&issue)?.is_none());
                } else {
                    assert_eq!(current.wait_id, wait_id);
                    assert_eq!(claim.terminal.as_deref(), Some("actual"));
                    assert_eq!(run.terminal, claim.terminal);
                    assert_eq!(c.next_resumption()?.unwrap().wait_id, wait_id);
                    assert_eq!(c.worker_occupied("bugs")?, 0);
                }
                Ok(())
            })
            .unwrap();
    }
}

#[test]
fn waiting_session_exit_frees_only_its_own_capacity_without_opening_the_issue() {
    let (_dir, mut store) = setup();
    let issue = create(&mut store);
    reserve(&mut store, &issue);
    wait(&mut store, &issue, None);
    store
        .write(OTHER, false, |ctx| ctx.worker_session_ended())
        .unwrap();
    assert_eq!(attempts(&store)[0].issue, issue);
    store
        .write(OWNER, false, |ctx| ctx.worker_session_ended())
        .unwrap();
    assert!(attempts(&store).is_empty());
    assert_eq!(
        store.read(None, |ctx| ctx.issue(&issue)).unwrap().state,
        State::Waiting
    );
}

#[test]
fn human_reopen_and_passing_condition_end_waiting_attempts() {
    for reopen in [false, true] {
        let (_dir, mut store) = setup();
        let issue = create(&mut store);
        reserve(&mut store, &issue);
        wait(&mut store, &issue, Some("review-ready"));
        store
            .write(HUMAN, false, |ctx| {
                if reopen {
                    ctx.reopen(&issue, None)
                } else {
                    assert_eq!(
                        common::record(ctx, &issue, GateOutcome::Satisfied, None)?,
                        CheckResult::Passed
                    );
                    Ok(())
                }
            })
            .unwrap();
        assert!(attempts(&store).is_empty());
    }
}

#[test]
fn reserved_and_uncertain_launches_survive_expiry_but_started_claims_expire() {
    let (_dir, mut store) = setup();
    let issue = create(&mut store);
    let attempt = reserve(&mut store, &issue);
    store.opts.now = Some("2026-01-02T00:00:00Z".parse().unwrap());
    store.write(HUMAN, false, |_| Ok(())).unwrap();
    assert!(
        store
            .read(None, |ctx| ctx.active_claim(&issue))
            .unwrap()
            .is_some()
    );
    phase(&mut store, &attempt, "launching");
    store.write(HUMAN, false, |_| Ok(())).unwrap();
    assert_eq!(attempts(&store)[0].phase, "launching");
    phase(&mut store, &attempt, "started");
    // Confirmation restores ordinary claim leases: expiry ends this owned
    // attempt, unlike an uncertain external launch that must not be retried.
    store.write(HUMAN, false, |_| Ok(())).unwrap();
    assert!(attempts(&store).is_empty());
    assert!(
        store
            .read(None, |ctx| ctx.active_claim(&issue))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        store.read(None, |ctx| ctx.issue(&issue)).unwrap().state,
        State::Open
    );
}

#[test]
fn child_start_confirmation_without_parent_releases_capacity_on_expiry() {
    for reap in [false, true] {
        let (_dir, mut store) = setup();
        let issue = create(&mut store);
        let attempt = reserve(&mut store, &issue);
        assert!(phase(&mut store, &attempt, "launching"));
        // The child supervisor confirms the spawn; the dispatching parent
        // never returns to advance the worker attempt.
        assert!(
            store
                .write(OWNER, false, |ctx| ctx
                    .run_phase(&attempt.run_id, "started"))
                .unwrap()
        );
        assert_eq!(attempts(&store)[0].phase, "started");
        // Either side may confirm again without failing or changing ownership.
        assert!(phase(&mut store, &attempt, "started"));
        assert!(
            store
                .write(OWNER, false, |ctx| ctx
                    .run_phase(&attempt.run_id, "started"))
                .unwrap()
        );
        if reap {
            assert!(
                store
                    .write(HUMAN, false, |ctx| ctx.reap(&issue, "Supervisor gone"))
                    .unwrap()
            );
        } else {
            store.opts.now = Some("2026-01-02T00:00:00Z".parse().unwrap());
            store.write(HUMAN, false, |_| Ok(())).unwrap();
        }
        assert!(attempts(&store).is_empty());
        assert!(
            store
                .read(None, |ctx| ctx.active_claim(&issue))
                .unwrap()
                .is_none()
        );
        let next = create(&mut store);
        reserve(&mut store, &next);
    }
}

#[test]
fn supervisor_registration_without_spawn_retains_ownership_on_expiry() {
    let (_dir, mut store) = setup();
    let issue = create(&mut store);
    let attempt = reserve(&mut store, &issue);
    assert!(phase(&mut store, &attempt, "launching"));
    store
        .write(OWNER, false, |ctx| ctx.bind_run_session(&attempt.run_id))
        .unwrap();
    store.opts.now = Some("2026-01-02T00:00:00Z".parse().unwrap());
    store.write(HUMAN, false, |_| Ok(())).unwrap();
    assert!(
        !store
            .write(HUMAN, false, |ctx| ctx.reap(&issue, "Supervisor gone"))
            .unwrap()
    );
    assert_eq!(attempts(&store)[0].phase, "launching");
    assert_eq!(
        store
            .read(None, |ctx| ctx.run_record(&attempt.run_id))
            .unwrap()
            .phase,
        "launching"
    );
    assert_eq!(
        store
            .read(None, |ctx| ctx.active_claim(&issue))
            .unwrap()
            .unwrap()
            .id,
        attempt.claim
    );
    let next = create(&mut store);
    assert!(
        store
            .write(OTHER, false, |ctx| ctx.reserve_worker(
                "bugs",
                1,
                &next,
                ClaimOpts::default()
            ))
            .unwrap()
            .is_none()
    );
}

#[test]
fn only_dead_local_reserved_owners_are_reconciled_and_leave_factual_notes() {
    let (_dir, mut store) = setup();
    let issue = create(&mut store);
    let attempt = reserve(&mut store, &issue);
    // The frozen logical time predates this live process, but physical creation
    // time must keep its reservation alive.
    assert!(
        !store
            .write(OTHER, false, |ctx| ctx.worker_cancel_reserved(&attempt.id))
            .unwrap()
    );
    store
        .conn()
        .execute(
            "UPDATE worker_attempt SET pid = 2147483647 WHERE id = ?1",
            [&attempt.id],
        )
        .unwrap();
    store
        .conn()
        .execute(
            "UPDATE worker_attempt SET host = 'nonlocal-worker-host' WHERE id = ?1",
            [&attempt.id],
        )
        .unwrap();
    assert!(
        !store
            .write(OTHER, false, |ctx| ctx.worker_cancel_reserved(&attempt.id))
            .unwrap()
    );
    store
        .conn()
        .execute(
            "UPDATE worker_attempt SET host = ?2 WHERE id = ?1",
            rusqlite::params![attempt.id, trk_core::system::hostname().unwrap()],
        )
        .unwrap();
    assert!(
        store
            .write(OTHER, false, |ctx| ctx.worker_cancel_reserved(&attempt.id))
            .unwrap()
    );
    assert!(
        !store
            .write(OTHER, false, |ctx| ctx.worker_cancel_reserved(&attempt.id))
            .unwrap()
    );
    assert!(attempts(&store).is_empty());
    assert_eq!(
        store.read(None, |ctx| ctx.issue(&issue)).unwrap().state,
        State::Open
    );
    let events = store.read(None, |ctx| ctx.events(&issue)).unwrap();
    assert!(events.iter().any(|event| {
        event.op == "note"
            && event.payload["body"]
                .as_str()
                .unwrap()
                .contains("cancelled before launch")
    }));
    let dashboard = store
        .read(None, |ctx| {
            ctx.dashboard(0, &|_, _, _| {
                panic!("a cancelled reservation has no session")
            })
        })
        .unwrap();
    let row = dashboard.issues.iter().find(|row| row.id == issue).unwrap();
    assert_eq!(
        row.attention,
        ["reservation cancelled before launch; claim ended"]
    );
    assert!(row.session.is_none());
}

#[test]
fn cancellation_never_retries_uncertain_launches_or_releases_replacement_claims() {
    let (_dir, mut store) = setup();
    let issue = create(&mut store);
    let attempt = reserve(&mut store, &issue);
    phase(&mut store, &attempt, "launching");
    store
        .conn()
        .execute(
            "UPDATE worker_attempt SET pid = 2147483647 WHERE id = ?1",
            [&attempt.id],
        )
        .unwrap();
    assert!(
        !store
            .write(OTHER, false, |ctx| ctx.worker_cancel_reserved(&attempt.id))
            .unwrap()
    );
    let replacement = store
        .write(HUMAN, false, |ctx| {
            ctx.claim(
                &issue,
                ClaimOpts {
                    force: true,
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert!(
        !store
            .write(OTHER, false, |ctx| ctx.worker_cancel_reserved(&attempt.id))
            .unwrap()
    );
    assert_eq!(
        store
            .read(None, |ctx| ctx.active_claim(&issue))
            .unwrap()
            .unwrap()
            .id,
        replacement.id
    );
}

#[test]
fn overlapping_reservations_cannot_oversubscribe_or_claim_the_same_issue() {
    for (shared_worker, capacity) in [(true, None), (false, None), (false, Some(1))] {
        let (dir, mut store) = setup();
        store.opts.worker_capacity = capacity;
        let competing_for_slot = shared_worker || capacity.is_some();
        let first = create(&mut store);
        let second = if competing_for_slot {
            create(&mut store)
        } else {
            first.clone()
        };
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut threads = Vec::new();
        for (actor, worker, issue) in [
            (OWNER, "bugs", first.clone()),
            (
                OTHER,
                if shared_worker { "bugs" } else { "different" },
                second.clone(),
            ),
        ] {
            let mut connection =
                Store::open(&dir.path().join("trk.db"), store.opts.clone()).unwrap();
            let barrier = barrier.clone();
            threads.push(std::thread::spawn(move || {
                barrier.wait();
                connection.write(actor, false, |ctx| {
                    ctx.reserve_worker(worker, 1, &issue, ClaimOpts::default())
                })
            }));
        }
        let outcomes: Vec<_> = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect();
        assert_eq!(
            outcomes
                .iter()
                .filter(|outcome| matches!(outcome, Ok(Some(_))))
                .count(),
            1
        );
        if competing_for_slot {
            assert_eq!(
                outcomes
                    .iter()
                    .filter(|outcome| matches!(outcome, Ok(None)))
                    .count(),
                1
            );
            let states = [first, second]
                .map(|issue| store.read(None, |ctx| ctx.issue(&issue)).unwrap().state);
            assert_eq!(
                states
                    .iter()
                    .filter(|state| **state == State::Claimed)
                    .count(),
                1
            );
            assert_eq!(
                states.iter().filter(|state| **state == State::Open).count(),
                1
            );
        } else {
            assert_eq!(
                outcomes
                    .iter()
                    .filter(|outcome| {
                        matches!(outcome, Err(error) if error.code() == Code::InvalidState)
                    })
                    .count(),
                1
            );
            let claims = store.read(None, |ctx| ctx.claims(&first)).unwrap();
            assert_eq!(claims.len(), 1);
            assert!(claims[0].released_at.is_none());
        }
    }
}

#[test]
fn manual_sessions_and_metadata_changes_do_not_reassign_worker_capacity() {
    let (_dir, mut store) = setup();
    let manual = create(&mut store);
    let owned = create(&mut store);
    let next = create(&mut store);
    store
        .write(OTHER, false, |ctx| ctx.claim(&manual, ClaimOpts::default()))
        .unwrap();
    assert!(attempts(&store).is_empty());
    let attempt = reserve(&mut store, &owned);
    store
        .write(HUMAN, false, |ctx| {
            ctx.edit(
                &owned,
                Edit {
                    priority: Some("P3".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    store
        .write(OTHER, false, |ctx| ctx.release_claim(&manual, false, None))
        .unwrap();
    assert_eq!(attempts(&store)[0].id, attempt.id);
    assert!(
        store
            .write(OTHER, false, |ctx| {
                ctx.reserve_worker("bugs", 1, &next, ClaimOpts::default())
            })
            .unwrap()
            .is_none()
    );
    assert_eq!(
        store
            .read(None, |ctx| ctx.active_claim(&owned))
            .unwrap()
            .unwrap()
            .id,
        attempt.claim
    );
}

#[test]
fn invalid_and_blocked_reservations_leave_capacity_and_claims_untouched() {
    let (_dir, mut store) = setup();
    let blocker = create(&mut store);
    let dependent = store
        .write(HUMAN, false, |ctx| {
            ctx.create(NewIssue {
                title: "Blocked task".into(),
                blocked_by: vec![blocker.clone()],
                ..Default::default()
            })
        })
        .unwrap();
    assert_eq!(
        store
            .write(OWNER, false, |ctx| {
                ctx.reserve_worker("bugs", 0, &blocker, ClaimOpts::default())
            })
            .unwrap_err()
            .code(),
        Code::BadArgs
    );
    assert_eq!(
        store
            .write(OWNER, false, |ctx| {
                ctx.reserve_worker(
                    "bugs",
                    1,
                    &blocker,
                    ClaimOpts {
                        force: true,
                        ..Default::default()
                    },
                )
            })
            .unwrap_err()
            .code(),
        Code::BadArgs
    );
    assert_eq!(
        store
            .write(OWNER, false, |ctx| {
                ctx.reserve_worker("bugs", 1, &dependent, ClaimOpts::default())
            })
            .unwrap_err()
            .code(),
        Code::Blocked
    );
    assert!(attempts(&store).is_empty());
    for issue in [&blocker, &dependent] {
        assert!(
            store
                .read(None, |ctx| ctx.active_claim(issue))
                .unwrap()
                .is_none()
        );
    }
    assert!(
        store
            .write(OWNER, false, |ctx| {
                ctx.reserve_worker("bugs", usize::MAX, &blocker, ClaimOpts::default())
            })
            .unwrap()
            .is_some()
    );
}

#[test]
fn reap_skips_pending_launches_but_releases_confirmed_started_sessions() {
    let (_dir, mut store) = setup();
    let issue = create(&mut store);
    let attempt = reserve(&mut store, &issue);
    assert!(
        !store
            .write(HUMAN, false, |ctx| ctx.reap(&issue, "Terminal absent"))
            .unwrap()
    );
    assert!(phase(&mut store, &attempt, "launching"));
    assert!(
        !store
            .write(HUMAN, false, |ctx| ctx.reap(&issue, "Terminal absent"))
            .unwrap()
    );
    assert_eq!(
        store
            .read(None, |ctx| ctx.active_claim(&issue))
            .unwrap()
            .unwrap()
            .id,
        attempt.claim
    );
    assert!(phase(&mut store, &attempt, "started"));
    assert!(
        store
            .write(HUMAN, false, |ctx| ctx
                .reap(&issue, "Terminal confirmed gone"))
            .unwrap()
    );
    assert!(attempts(&store).is_empty());
    assert_eq!(
        store.read(None, |ctx| ctx.issue(&issue)).unwrap().state,
        State::Open
    );
}

#[test]
fn unknown_owner_identity_cannot_reconcile_a_reservation() {
    let (_dir, mut store) = setup();
    let issue = create(&mut store);
    let attempt = reserve(&mut store, &issue);
    store
        .conn()
        .execute(
            "UPDATE worker_attempt SET pid = 9223372036854775807 WHERE id = ?1",
            [&attempt.id],
        )
        .unwrap();
    assert!(
        !store
            .write(OTHER, false, |ctx| ctx.worker_cancel_reserved(&attempt.id))
            .unwrap()
    );
    store
        .conn()
        .execute(
            "UPDATE worker_attempt SET host = NULL, pid = 2147483647 WHERE id = ?1",
            [&attempt.id],
        )
        .unwrap();
    assert!(
        !store
            .write(OTHER, false, |ctx| ctx.worker_cancel_reserved(&attempt.id))
            .unwrap()
    );
    assert_eq!(attempts(&store)[0].id, attempt.id);
    assert_eq!(
        store
            .read(None, |ctx| ctx.active_claim(&issue))
            .unwrap()
            .unwrap()
            .id,
        attempt.claim
    );
}

#[test]
fn worker_intent_is_human_only_including_idempotent_calls() {
    let (_dir, mut store) = setup();
    store
        .write(HUMAN, false, |ctx| ctx.ensure_actor(OWNER, Some(HUMAN)))
        .unwrap();
    for enabled in [false, true] {
        store
            .write(HUMAN, false, |ctx| ctx.set_worker_enabled("bugs", enabled))
            .unwrap();
        let before = store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap();
        let events = all_events(&store);
        for requested in [false, true] {
            for actor in [OWNER, OTHER] {
                let error = store
                    .write(actor, false, |ctx| {
                        ctx.set_worker_enabled("bugs", requested)
                    })
                    .unwrap_err();
                assert_eq!(error.code(), Code::NotPermitted);
            }
            let error = store
                .read(None, |ctx| ctx.set_worker_enabled("bugs", requested))
                .unwrap_err();
            assert_eq!(error.code(), Code::NotPermitted);
            assert_eq!(
                store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap(),
                before
            );
            assert_eq!(all_events(&store), events);
        }
    }
}

#[test]
fn worker_intent_is_independent_ordered_durable_and_audits_only_changes() {
    let (dir, mut store) = setup();
    let default = store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap();
    assert!(!default.enabled);
    assert!(default.set_by.is_none());
    assert!(default.set_at.is_none());
    assert!(default.last_failure.is_none());
    assert_eq!(
        worker_settings(&store),
        [] as [trk_core::worker::WorkerSetting; 0]
    );
    assert_eq!(
        store
            .write(HUMAN, false, |ctx| ctx.set_worker_enabled("bugs", false))
            .unwrap(),
        default
    );
    let enabled = store
        .write(HUMAN, false, |ctx| ctx.set_worker_enabled("bugs", true))
        .unwrap();
    assert_eq!(enabled.set_by.as_deref(), Some(HUMAN));
    assert_eq!(enabled.set_at.as_deref(), Some("2026-01-01T00:00:00Z"));
    assert!(
        !store
            .read(None, |ctx: &Ctx<'_>| ctx.queue_setting())
            .unwrap()
            .enabled
    );
    store.opts.now = Some("2026-01-02T00:00:00Z".parse().unwrap());
    let bob = "human:bob@example.com";
    assert_eq!(
        store
            .write(bob, false, |ctx| ctx.set_worker_enabled("bugs", true))
            .unwrap(),
        enabled
    );
    let disabled = store
        .write(bob, false, |ctx| ctx.set_worker_enabled("bugs", false))
        .unwrap();
    assert_eq!(disabled.set_by.as_deref(), Some(bob));
    assert_eq!(disabled.set_at.as_deref(), Some("2026-01-02T00:00:00Z"));
    assert_eq!(
        store
            .write(HUMAN, false, |ctx| ctx.set_worker_enabled("bugs", false))
            .unwrap(),
        disabled
    );
    let events = all_events(&store);
    assert_eq!(events.len(), 2);
    for (event, actor, from, to) in [
        (&events[0], HUMAN, false, true),
        (&events[1], bob, true, false),
    ] {
        assert_eq!(event.actor, actor);
        assert_eq!(event.op, "set");
        assert!(event.issue_id.is_none());
        assert_eq!(
            event.payload,
            serde_json::json!({
                "worker": {"name": "bugs", "from": from, "to": to}
            })
        );
    }
    store
        .write(HUMAN, false, |ctx| {
            ctx.set_worker_enabled("api", true)?;
            ctx.set_queue_enabled(true)?;
            ctx.set_queue_enabled(false)
        })
        .unwrap();
    assert!(
        store
            .read(None, |ctx| ctx.worker_setting("api"))
            .unwrap()
            .enabled
    );
    store
        .write(HUMAN, false, |ctx| ctx.set_queue_enabled(true))
        .unwrap();
    assert!(
        !store
            .read(None, |ctx| ctx.worker_setting("bugs"))
            .unwrap()
            .enabled
    );
    let opts = store.opts.clone();
    drop(store);
    let store = Store::open(&dir.path().join("trk.db"), opts).unwrap();
    let settings = worker_settings(&store);
    assert_eq!(
        settings
            .iter()
            .map(|setting| setting.name.as_str())
            .collect::<Vec<_>>(),
        ["api", "bugs"]
    );
    assert_eq!(settings[1], disabled);
}

#[test]
fn worker_failures_survive_reopen_and_stop_clears_only_retry() {
    let (dir, mut store) = setup();
    let failure = trk_core::queue::QueueFailure {
        at: "2026-01-01T00:00:00Z".into(),
        message: "launcher exited".into(),
        exit: Some(1),
        signal: None,
        consecutive_failures: 3,
        next_retry_at: Some("2026-01-01T00:00:40Z".into()),
    };
    store
        .write(OWNER, false, |ctx| {
            ctx.record_worker_failure("bugs", &failure)
        })
        .unwrap();
    let opts = store.opts.clone();
    drop(store);
    let mut store = Store::open(&dir.path().join("trk.db"), opts).unwrap();
    let setting = store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap();
    assert!(!setting.enabled);
    assert!(setting.set_by.is_none());
    assert_eq!(setting.last_failure, Some(failure.clone()));
    assert!(
        store
            .read(None, |ctx: &Ctx<'_>| ctx.queue_failure())
            .unwrap()
            .is_none()
    );
    let mut cleared = failure.clone();
    cleared.next_retry_at = None;
    let stopped = store
        .write(HUMAN, false, |ctx| ctx.set_worker_enabled("bugs", false))
        .unwrap();
    assert_eq!(stopped.last_failure, Some(cleared.clone()));
    assert!(stopped.set_by.is_none());
    assert_eq!(all_events(&store), [] as [trk_core::model::Event; 0]);
    store
        .write(HUMAN, false, |ctx| ctx.set_worker_enabled("bugs", true))
        .unwrap();
    store
        .write(OWNER, false, |ctx| {
            ctx.record_worker_failure("bugs", &failure)
        })
        .unwrap();
    let stopped = store
        .write(HUMAN, false, |ctx| ctx.set_worker_enabled("bugs", false))
        .unwrap();
    assert_eq!(stopped.last_failure, Some(cleared.clone()));
    store
        .write(OWNER, false, |ctx| {
            ctx.record_worker_failure("bugs", &failure)?;
            ctx.clear_worker_retry("bugs")
        })
        .unwrap();
    assert_eq!(
        store
            .read(None, |ctx| ctx.worker_setting("bugs"))
            .unwrap()
            .last_failure,
        Some(cleared)
    );
}

#[test]
fn supervised_reservations_refuse_disabled_workers_but_explicit_ticks_do_not() {
    let (_dir, mut store) = setup();
    let issue = create(&mut store);
    store
        .write(HUMAN, false, |ctx| ctx.set_queue_enabled(true))
        .unwrap();
    assert!(
        store
            .write(OWNER, false, |ctx| {
                ctx.reserve_enabled_worker("bugs", 1, &issue, ClaimOpts::default())
            })
            .unwrap()
            .is_none()
    );
    assert_eq!(
        store.read(None, |ctx| ctx.issue(&issue)).unwrap().state,
        State::Open
    );
    assert!(attempts(&store).is_empty());
    store
        .write(HUMAN, false, |ctx| {
            ctx.set_queue_enabled(false)?;
            ctx.set_worker_enabled("bugs", true)
        })
        .unwrap();
    // A disable earlier in the very same transaction is observed before admission.
    assert!(
        store
            .write(HUMAN, false, |ctx| {
                ctx.set_worker_enabled("bugs", false)?;
                ctx.reserve_enabled_worker("bugs", 1, &issue, ClaimOpts::default())
            })
            .unwrap()
            .is_none()
    );
    let attempt = reserve(&mut store, &issue);
    store
        .write(OWNER, false, |ctx| ctx.release_claim(&issue, false, None))
        .unwrap();
    assert_eq!(attempt.issue, issue);
    store
        .write(HUMAN, false, |ctx| ctx.set_worker_enabled("bugs", true))
        .unwrap();
    let deferred = store
        .write(OTHER, false, |ctx| {
            ctx.reserve_enabled_worker("bugs", 1, &issue, ClaimOpts::default())
        })
        .unwrap_err();
    assert_eq!(deferred.code(), Code::Busy);
    assert_eq!(deferred.to_json()["release_backoff"]["issue"], issue);
    assert!(attempts(&store).is_empty());
    store.opts.now = Some(store.now() + jiff::SignedDuration::from_secs(300));
    assert!(
        store
            .write(OTHER, false, |ctx| {
                ctx.reserve_enabled_worker("bugs", 1, &issue, ClaimOpts::default())
            })
            .unwrap()
            .is_some()
    );
}

#[test]
fn queue_watcher_options_are_human_controlled_and_survive_reopen() {
    let (dir, mut store) = setup();
    assert_eq!(
        store
            .read(None, |ctx: &Ctx<'_>| ctx.queue_watch_options())
            .unwrap(),
        ("30s".into(), false)
    );
    for actor in [OWNER, OTHER] {
        assert_eq!(
            store
                .write(actor, false, |ctx| ctx.set_queue_watch_options("5s", true))
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
    }
    assert_eq!(
        store
            .read(None, |ctx| ctx.set_queue_watch_options("30s", false))
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
    store
        .write(HUMAN, false, |ctx| ctx.set_queue_watch_options("2m", true))
        .unwrap();
    let opts = store.opts.clone();
    drop(store);
    let store = Store::open(&dir.path().join("trk.db"), opts).unwrap();
    assert_eq!(
        store
            .read(None, |ctx: &Ctx<'_>| ctx.queue_watch_options())
            .unwrap(),
        ("2m".into(), true)
    );
    assert!(
        !store
            .read(None, |ctx: &Ctx<'_>| ctx.queue_setting())
            .unwrap()
            .enabled
    );
}

#[test]
fn dispatch_upserts_preserve_intent_and_failure_and_are_readable_without_writes() {
    let (dir, mut store) = setup();
    let failure = trk_core::queue::QueueFailure {
        at: "2026-01-01T00:00:00Z".into(),
        message: "launch failed".into(),
        exit: Some(1),
        signal: None,
        consecutive_failures: 1,
        next_retry_at: Some("2026-01-01T00:00:10Z".into()),
    };
    store
        .write(HUMAN, false, |ctx| {
            ctx.set_worker_enabled("bugs", true)?;
            ctx.record_worker_failure("bugs", &failure)
        })
        .unwrap();
    let before = store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap();
    let events = all_events(&store);
    let dispatch = serde_json::json!({
        "at": "2026-01-01T00:00:01Z",
        "decision": "selected",
        "results": [{"issue": "trk-example", "status": "failed"}]
    });
    store
        .write(OWNER, false, |ctx| {
            ctx.record_worker_dispatch("bugs", &dispatch)?;
            ctx.record_worker_dispatch("manual", &dispatch)
        })
        .unwrap();
    let mut expected = before;
    expected.last_dispatch = Some(dispatch.clone());
    assert_eq!(
        store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap(),
        expected
    );
    assert_eq!(all_events(&store), events);
    let manual = store
        .read(None, |ctx| ctx.worker_setting("manual"))
        .unwrap();
    assert!(!manual.enabled);
    assert!(manual.set_by.is_none());
    assert!(manual.set_at.is_none());
    assert!(manual.last_failure.is_none());
    assert_eq!(manual.last_dispatch, Some(dispatch.clone()));
    let replacement = serde_json::json!({"decision": "empty", "results": []});
    store
        .write(OWNER, false, |ctx| {
            ctx.record_worker_dispatch("manual", &replacement)
        })
        .unwrap();
    let opts = store.opts.clone();
    drop(store);
    let store = Store::open_read_only(&dir.path().join("trk.db"), opts).unwrap();
    assert_eq!(
        store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap(),
        expected
    );
    assert_eq!(
        store
            .read(None, |ctx| ctx.worker_setting("manual"))
            .unwrap()
            .last_dispatch,
        Some(replacement)
    );
    assert!(
        store
            .read(None, |ctx| ctx.record_worker_dispatch("bugs", &dispatch))
            .is_err()
    );
    assert_eq!(
        store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap(),
        expected
    );
}

#[test]
fn worker_names_include_outstanding_manual_attempts_but_not_ended_history() {
    let (_dir, mut store) = setup();
    let issue = create(&mut store);
    reserve(&mut store, &issue);
    store
        .write(HUMAN, false, |ctx| {
            ctx.set_worker_enabled("api", true)?;
            ctx.set_worker_enabled("bugs", true)
        })
        .unwrap();
    assert_eq!(worker_names(&store), ["api", "bugs"]);
    let other_issue = create(&mut store);
    store
        .write(OTHER, false, |ctx| {
            ctx.reserve_worker("manual", 1, &other_issue, ClaimOpts::default())
        })
        .unwrap()
        .unwrap();
    assert_eq!(worker_names(&store), ["api", "bugs", "manual"]);
    store
        .write(OTHER, false, |ctx| ctx.worker_session_ended())
        .unwrap();
    assert_eq!(worker_names(&store), ["api", "bugs"]);
}

#[test]
fn forgetting_disabled_orphan_removes_diagnostics_and_audits_the_actual_actor_once() {
    let (dir, mut store) = setup();
    let failure = trk_core::queue::QueueFailure {
        at: "2026-01-01T00:00:00Z".into(),
        message: "launcher exited".into(),
        exit: Some(1),
        signal: None,
        consecutive_failures: 2,
        next_retry_at: Some("2026-01-01T00:00:20Z".into()),
    };
    store
        .write(OWNER, false, |ctx| {
            ctx.record_worker_failure("bugs", &failure)?;
            ctx.record_worker_dispatch("bugs", &serde_json::json!({"decision": "failed"}))
        })
        .unwrap();
    assert!(store.forget_worker(OTHER, "bugs", || Ok(())).unwrap());
    assert_eq!(worker_names(&store), [] as [String; 0]);
    assert_eq!(
        worker_settings(&store),
        [] as [trk_core::worker::WorkerSetting; 0]
    );
    let setting = store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap();
    assert!(!setting.enabled);
    assert!(setting.set_by.is_none());
    assert!(setting.set_at.is_none());
    assert!(setting.last_failure.is_none());
    assert!(setting.last_dispatch.is_none());
    let events = all_events(&store);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].actor, OTHER);
    assert!(events[0].issue_id.is_none());
    assert_eq!(events[0].op, "set");
    assert_eq!(
        events[0].payload,
        serde_json::json!({"worker": {"name": "bugs", "forgotten": true}})
    );
    assert!(!store.forget_worker(HUMAN, "bugs", || Ok(())).unwrap());
    assert!(
        !store
            .forget_worker(OWNER, "never-recorded", || Ok(()))
            .unwrap()
    );
    assert_eq!(all_events(&store), events);
    let opts = store.opts.clone();
    drop(store);
    let store = Store::open(&dir.path().join("trk.db"), opts).unwrap();
    assert_eq!(
        worker_settings(&store),
        [] as [trk_core::worker::WorkerSetting; 0]
    );
    assert_eq!(all_events(&store), events);
}

#[test]
fn forgetting_requires_an_actor_and_a_nonblank_literal_name() {
    let (_dir, mut store) = setup();
    store
        .write(OWNER, false, |ctx| {
            ctx.record_worker_dispatch("bugs", &serde_json::json!({"decision": "empty"}))
        })
        .unwrap();
    let before = worker_settings(&store);
    for name in ["bugs", "absent"] {
        assert_eq!(
            store.forget_worker("", name, || Ok(())).unwrap_err().code(),
            Code::BadArgs
        );
    }
    for name in ["", " ", "\t\n"] {
        assert_eq!(
            store
                .forget_worker(OWNER, name, || Ok(()))
                .unwrap_err()
                .code(),
            Code::BadArgs
        );
    }
    assert_eq!(worker_settings(&store), before);
    assert_eq!(all_events(&store), [] as [trk_core::model::Event; 0]);
    for name in ["all", "manual", " bugs "] {
        store
            .write(OWNER, false, |ctx| {
                ctx.record_worker_dispatch(name, &serde_json::json!({"decision": "empty"}))
            })
            .unwrap();
        assert!(store.forget_worker(OWNER, name, || Ok(())).unwrap());
        assert_eq!(worker_settings(&store), before);
    }
}

#[test]
fn forgetting_an_enabled_worker_is_refused_without_changing_intent_or_history() {
    let (_dir, mut store) = setup();
    store
        .write(HUMAN, false, |ctx| ctx.set_worker_enabled("bugs", true))
        .unwrap();
    let before = store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap();
    let events = all_events(&store);
    for actor in [HUMAN, OWNER] {
        assert_eq!(
            store
                .forget_worker(actor, "bugs", || Ok(()))
                .unwrap_err()
                .code(),
            Code::InvalidState
        );
        assert_eq!(
            store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap(),
            before
        );
        assert_eq!(all_events(&store), events);
    }
}

#[test]
fn forgetting_refuses_each_outstanding_attempt_phase_independently_of_run_ownership() {
    for expected_phase in ["reserved", "launching", "started"] {
        let (_dir, mut store) = setup();
        let issue = create(&mut store);
        let attempt = reserve(&mut store, &issue);
        if expected_phase != "reserved" {
            assert!(phase(&mut store, &attempt, "launching"));
        }
        if expected_phase == "started" {
            assert!(phase(&mut store, &attempt, "started"));
        }
        // The attempt's own worker identity must fence deletion independently.
        store
            .conn()
            .execute(
                "UPDATE run SET worker = 'other-worker' WHERE id = ?1",
                [&attempt.run_id],
            )
            .unwrap();
        store
            .write(OWNER, false, |ctx| {
                ctx.record_worker_dispatch("bugs", &serde_json::json!({"decision": "selected"}))
            })
            .unwrap();
        let setting = store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap();
        let run = store
            .read(None, |ctx| ctx.run_record(&attempt.run_id))
            .unwrap();
        let events = all_events(&store);
        assert_eq!(attempts(&store)[0].phase, expected_phase);
        assert_eq!(
            store
                .forget_worker(HUMAN, "bugs", || Ok(()))
                .unwrap_err()
                .code(),
            Code::Busy
        );
        assert_eq!(attempts(&store)[0].id, attempt.id);
        assert_eq!(attempts(&store)[0].phase, expected_phase);
        assert_eq!(
            store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap(),
            setting
        );
        assert_eq!(
            store
                .read(None, |ctx| ctx.run_record(&attempt.run_id))
                .unwrap(),
            run
        );
        assert_eq!(all_events(&store), events);
    }
}

#[test]
fn forgetting_refuses_live_runs_even_without_a_setting_or_outstanding_attempt() {
    for scenario in ["reserved", "launching", "started", "waiting", "uncertain"] {
        let (_dir, mut store) = setup();
        let issue = create(&mut store);
        let attempt = reserve(&mut store, &issue);
        if scenario != "reserved" {
            assert!(phase(&mut store, &attempt, "launching"));
        }
        if matches!(scenario, "started" | "waiting") {
            assert!(phase(&mut store, &attempt, "started"));
        }
        if scenario == "waiting" {
            wait(&mut store, &issue, None);
        }
        if scenario == "uncertain" {
            store
                .write(OWNER, false, |ctx| {
                    ctx.run_launch_failed(&attempt.run_id, "launch result is unknown")
                })
                .unwrap();
        }
        // A historical attempt must not hide independently retained run ownership.
        store
            .conn()
            .execute(
                "UPDATE worker_attempt SET phase = 'ended' WHERE id = ?1",
                [&attempt.id],
            )
            .unwrap();
        let run = store
            .read(None, |ctx| ctx.run_record(&attempt.run_id))
            .unwrap();
        assert_eq!(
            run.phase,
            if scenario == "uncertain" {
                "launching"
            } else {
                scenario
            }
        );
        assert!(run.ended_at.is_none());
        assert!(attempts(&store).is_empty());
        let events = all_events(&store);
        assert_eq!(
            store
                .forget_worker(HUMAN, "bugs", || Ok(()))
                .unwrap_err()
                .code(),
            Code::Busy
        );
        assert_eq!(
            store
                .read(None, |ctx| ctx.run_record(&attempt.run_id))
                .unwrap(),
            run
        );
        assert_eq!(
            worker_settings(&store),
            [] as [trk_core::worker::WorkerSetting; 0]
        );
        assert_eq!(all_events(&store), events);
    }
}

#[test]
fn forgetting_retains_ended_history_and_other_workers_live_ownership() {
    let (_dir, mut store) = setup();
    let issue = create(&mut store);
    let attempt = reserve(&mut store, &issue);
    assert!(phase(&mut store, &attempt, "launching"));
    assert!(phase(&mut store, &attempt, "started"));
    wait(&mut store, &issue, None);
    store
        .write(OWNER, false, |ctx| ctx.worker_session_ended())
        .unwrap();
    let other_issue = create(&mut store);
    let other_attempt = store
        .write(OTHER, false, |ctx| {
            ctx.reserve_worker("api", 1, &other_issue, ClaimOpts::default())
        })
        .unwrap()
        .unwrap();
    store
        .write(HUMAN, false, |ctx| {
            ctx.set_worker_enabled("bugs", true)?;
            ctx.set_worker_enabled("bugs", false)?;
            ctx.set_worker_enabled("api", true)?;
            ctx.set_queue_enabled(true)
        })
        .unwrap();
    let other_setting = store.read(None, |ctx| ctx.worker_setting("api")).unwrap();
    let history = store.read(None, |ctx| ctx.run_history(&issue)).unwrap();
    assert_eq!(history[0].phase, "ended");
    let ended_attempt: (String, String, i64, String) = store
        .conn()
        .query_row(
            "SELECT phase, run_id, claim, actor FROM worker_attempt WHERE id = ?1",
            [&attempt.id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(ended_attempt.0, "ended");
    let other_run = store
        .read(None, |ctx| ctx.run_record(&other_attempt.run_id))
        .unwrap();
    let events = all_events(&store);
    assert!(store.forget_worker(OWNER, "bugs", || Ok(())).unwrap());
    assert_eq!(worker_names(&store), ["api"]);
    assert_eq!(
        store.read(None, |ctx| ctx.worker_setting("api")).unwrap(),
        other_setting
    );
    assert!(
        store
            .read(None, |ctx: &Ctx<'_>| ctx.queue_setting())
            .unwrap()
            .enabled
    );
    assert_eq!(
        store.read(None, |ctx| ctx.run_history(&issue)).unwrap(),
        history
    );
    let retained_attempt: (String, String, i64, String) = store
        .conn()
        .query_row(
            "SELECT phase, run_id, claim, actor FROM worker_attempt WHERE id = ?1",
            [&attempt.id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(retained_attempt, ended_attempt);
    assert_eq!(
        store
            .read(None, |ctx| ctx.run_record(&other_attempt.run_id))
            .unwrap(),
        other_run
    );
    let outstanding = store.read(None, |ctx| ctx.worker_attempts("api")).unwrap();
    assert_eq!(outstanding[0].id, other_attempt.id);
    assert_eq!(outstanding[0].phase, other_attempt.phase);
    let retained_events = all_events(&store);
    assert_eq!(&retained_events[..events.len()], events.as_slice());
    assert_eq!(retained_events.len(), events.len() + 1);
}

#[test]
fn forgetting_rolls_back_the_setting_if_its_audit_cannot_be_written() {
    let (_dir, mut store) = setup();
    store
        .write(OWNER, false, |ctx| {
            ctx.record_worker_dispatch("bugs", &serde_json::json!({"decision": "empty"}))
        })
        .unwrap();
    let before = store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap();
    store
        .conn()
        .execute_batch(
            "CREATE TRIGGER refuse_cleanup_audit BEFORE INSERT ON event
             WHEN NEW.issue_id IS NULL
             BEGIN SELECT RAISE(ABORT, 'audit unavailable'); END;",
        )
        .unwrap();
    assert!(store.forget_worker(OWNER, "bugs", || Ok(())).is_err());
    assert_eq!(
        store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap(),
        before
    );
    assert_eq!(all_events(&store), [] as [trk_core::model::Event; 0]);
}

#[test]
fn forgetting_does_not_expire_retained_worker_ownership_to_make_cleanup_succeed() {
    for outstanding_attempt in [false, true] {
        let (_dir, mut store) = setup();
        let issue = create(&mut store);
        let attempt = reserve(&mut store, &issue);
        assert!(phase(&mut store, &attempt, "launching"));
        store
            .write(OWNER, false, |ctx| {
                ctx.record_worker_dispatch("bugs", &serde_json::json!({"decision": "selected"}))
            })
            .unwrap();
        if !outstanding_attempt {
            store
                .conn()
                .execute(
                    "UPDATE worker_attempt SET phase = 'ended' WHERE id = ?1",
                    [&attempt.id],
                )
                .unwrap();
        }
        let run = store
            .read(None, |ctx| ctx.run_record(&attempt.run_id))
            .unwrap();
        let setting = store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap();
        let events = all_events(&store);
        let claim = store
            .read(None, |ctx| ctx.active_claim(&issue))
            .unwrap()
            .unwrap();
        assert!(claim.lease_until.is_some());
        // Prepare everything before advancing time: ordinary writes sweep leases.
        store.opts.now = Some("2026-01-02T00:00:00Z".parse().unwrap());
        assert_eq!(
            store
                .forget_worker(HUMAN, "bugs", || Ok(()))
                .unwrap_err()
                .code(),
            Code::Busy
        );
        assert_eq!(
            store
                .read(None, |ctx| ctx.run_record(&attempt.run_id))
                .unwrap(),
            run
        );
        assert_eq!(
            store.read(None, |ctx| ctx.issue(&issue)).unwrap().state,
            State::Claimed
        );
        let retained_claim = store
            .read(None, |ctx| ctx.active_claim(&issue))
            .unwrap()
            .unwrap();
        assert_eq!(retained_claim.id, claim.id);
        assert_eq!(retained_claim.lease_until, claim.lease_until);
        assert_eq!(attempts(&store).is_empty(), !outstanding_attempt);
        assert_eq!(
            store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap(),
            setting
        );
        assert_eq!(all_events(&store), events);
    }
}

#[test]
fn successful_cleanup_preserves_other_workers_expired_leases_and_ownership() {
    let (_dir, mut store) = setup();
    let issue = create(&mut store);
    let other_attempt = store
        .write(OTHER, false, |ctx| {
            ctx.reserve_worker("api", 1, &issue, ClaimOpts::default())
        })
        .unwrap()
        .unwrap();
    store
        .write(OWNER, false, |ctx| {
            ctx.record_worker_dispatch("bugs", &serde_json::json!({"decision": "empty"}))
        })
        .unwrap();
    let run = store
        .read(None, |ctx| ctx.run_record(&other_attempt.run_id))
        .unwrap();
    let claim = store
        .read(None, |ctx| ctx.active_claim(&issue))
        .unwrap()
        .unwrap();
    assert!(claim.lease_until.is_some());
    let events = all_events(&store);
    store.opts.now = Some("2026-01-02T00:00:00Z".parse().unwrap());
    assert!(store.forget_worker(OWNER, "bugs", || Ok(())).unwrap());
    assert!(!store.forget_worker(OWNER, "bugs", || Ok(())).unwrap());
    assert_eq!(
        store
            .read(None, |ctx| ctx.run_record(&other_attempt.run_id))
            .unwrap(),
        run
    );
    let retained_claim = store
        .read(None, |ctx| ctx.active_claim(&issue))
        .unwrap()
        .unwrap();
    assert_eq!(retained_claim.id, claim.id);
    assert_eq!(retained_claim.lease_until, claim.lease_until);
    assert_eq!(
        store.read(None, |ctx| ctx.issue(&issue)).unwrap().state,
        State::Claimed
    );
    let outstanding = store.read(None, |ctx| ctx.worker_attempts("api")).unwrap();
    assert_eq!(outstanding[0].id, other_attempt.id);
    assert_eq!(outstanding[0].phase, other_attempt.phase);
    assert_eq!(
        worker_settings(&store),
        [] as [trk_core::worker::WorkerSetting; 0]
    );
    let retained_events = all_events(&store);
    assert_eq!(&retained_events[..events.len()], events.as_slice());
    assert_eq!(retained_events.len(), events.len() + 1);
    assert_eq!(retained_events.last().unwrap().actor, OWNER);
}

#[test]
fn cleanup_configuration_refusal_rolls_back_actor_registration_and_preserves_settings() {
    let (_dir, mut store) = setup();
    store
        .write(OWNER, false, |ctx| {
            ctx.record_worker_dispatch("bugs", &serde_json::json!({"decision": "empty"}))
        })
        .unwrap();
    let setting = store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap();
    let actor = "agent:omp:new-cleanup-session";
    assert_eq!(
        store
            .forget_worker(actor, "bugs", || {
                Err(trk_core::Error::new(
                    Code::InvalidState,
                    "worker is still configured",
                ))
            })
            .unwrap_err()
            .code(),
        Code::InvalidState
    );
    assert_eq!(
        store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap(),
        setting
    );
    assert_eq!(all_events(&store), [] as [trk_core::model::Event; 0]);
    let registered: bool = store
        .conn()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM actor WHERE id = ?1)",
            [actor],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!registered);
}
