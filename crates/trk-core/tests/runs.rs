#![allow(
    clippy::unwrap_used,
    reason = "Test helpers require successful fixture setup and inspection"
)]

mod common;

use trk_core::gate::GateOutcome;
use trk_core::model::{Claim, OnPass};
use trk_core::ops::{CheckResult, ClaimOpts, NewIssue, WaitOpts};
use trk_core::run::{RunAuthority, RunOpts, RunRecord};
use trk_core::view::With;
use trk_core::{Ctx, State, Store, StoreOpts};

const HUMAN: &str = "human:runs@example.com";
const OWNER: &str = "agent:omp:original-run";
const REPLACEMENT: &str = "agent:omp:replacement-run";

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
    let issue = store
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                title: "Durable execution".into(),
                ..Default::default()
            })
        })
        .unwrap();
    (dir, store, issue)
}

fn launch(store: &mut Store, issue: &str, actor: &str, worker: bool) -> (Claim, RunRecord) {
    store
        .write(actor, false, |c| {
            let opts = ClaimOpts {
                worktree: Some(format!("/worktrees/{issue}")),
                host: trk_core::system::hostname().map(str::to_owned),
                agent: Some("implementer".into()),
                terminal: Some("original-terminal".into()),
                launcher: Some("original-launcher".into()),
                ..Default::default()
            };
            let claim = if worker {
                let attempt = c.reserve_worker("backend", 1, issue, opts)?.unwrap();
                c.active_claim(&attempt.issue)?.unwrap()
            } else {
                c.claim(issue, opts)?
            };
            let run = c.prepare_run(
                claim.id,
                RunOpts {
                    branch: Some(format!("trk/{issue}")),
                    launch_intent: Some(format!("intent-{actor}")),
                },
            )?;
            if worker {
                let attempt = c.worker_attempts("backend")?.remove(0);
                c.worker_phase(&attempt.id, "launching")?;
                c.worker_phase(&attempt.id, "started")?;
            } else {
                c.run_phase(&run.id, "launching")?;
                c.run_phase(&run.id, "started")?;
            }
            Ok((c.active_claim(issue)?.unwrap(), c.run_record(&run.id)?))
        })
        .unwrap()
}

fn wait(store: &mut Store, issue: &str, condition: Option<&str>) {
    store
        .write(OWNER, false, |c| match condition {
            Some(name) => c.wait_gated(
                issue,
                "Pending external decision",
                common::gate(name, OnPass::Close),
            ),
            None => c.wait(
                issue,
                WaitOpts {
                    reason: Some("Pending external decision".into()),
                    ..Default::default()
                },
            ),
        })
        .unwrap();
}

#[test]
fn gated_chat_resume_rotates_authority_and_refuses_foreign_or_replayed_attempts() {
    let (_dir, mut store, issue) = setup();
    let (original, run) = launch(&mut store, &issue, OWNER, false);
    let other_issue = store
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                title: "Another managed run".into(),
                ..Default::default()
            })
        })
        .unwrap();
    let (other_claim, other_run) = launch(&mut store, &other_issue, REPLACEMENT, false);
    wait(&mut store, &issue, Some("review-ready"));
    let original_authority = RunAuthority {
        run_id: run.id.clone(),
        generation: original.authority_generation,
    };
    store.opts.run_authority = Some(RunAuthority {
        run_id: other_run.id,
        generation: other_claim.authority_generation,
    });
    let reply = "Please revise the implementation.";
    let report = |store: &mut Store| store.write(OWNER, false, |c| c.resume_chat(&issue, reply));
    assert_eq!(
        report(&mut store).unwrap_err().code(),
        trk_core::Code::NotPermitted
    );

    store.opts.run_authority = Some(original_authority.clone());
    let resumed = report(&mut store).unwrap();
    assert_eq!(resumed.run_id.as_deref(), Some(run.id.as_str()));
    assert!(resumed.authority_generation > original.authority_generation);

    store.opts.run_authority = Some(RunAuthority {
        run_id: run.id,
        generation: resumed.authority_generation,
    });
    assert_eq!(
        report(&mut store).unwrap_err().code(),
        trk_core::Code::NotPermitted
    );
    wait(&mut store, &issue, Some("review-ready"));
    let show = |store: &Store| {
        store
            .read(None, |c| c.show(&issue, With::parse("all")))
            .unwrap()
    };
    let before = show(&store);
    store.opts.run_authority = Some(original_authority);
    assert_eq!(
        report(&mut store).unwrap_err().code(),
        trk_core::Code::NotPermitted
    );
    assert_eq!(show(&store), before);
}

#[test]
fn restart_human_resume_keeps_run_and_worker_but_rotates_claim_authority() {
    let (dir, mut store, issue) = setup();
    let (original, run) = launch(&mut store, &issue, OWNER, true);
    wait(&mut store, &issue, Some("review-ready"));
    let opts = store.opts.clone();
    drop(store);
    let mut store = Store::open(&dir.path().join("trk.db"), opts).unwrap();
    let resumed = store
        .write(HUMAN, false, |c| {
            c.resume(
                &issue,
                original.id,
                c.issue_revision(&issue)?,
                "Continue",
                false,
            )
        })
        .unwrap();
    assert_ne!(resumed.id, original.id);
    assert_eq!(resumed.run_id.as_deref(), Some(run.id.as_str()));
    assert!(resumed.authority_generation > original.authority_generation);
    assert_eq!(resumed.terminal, original.terminal);
    assert_eq!(resumed.launcher, original.launcher);
    assert_eq!(resumed.host, original.host);
    let owned = store.read(None, |c| c.worker_attempts("backend")).unwrap();
    assert_eq!(owned.len(), 1);
    assert_eq!(owned[0].claim, resumed.id);
    assert_eq!(owned[0].run_id, run.id.as_str());
    assert_eq!(
        store.read(None, |c| c.run_history(&issue)).unwrap().len(),
        1
    );

    store.opts.run_authority = Some(RunAuthority {
        run_id: run.id.clone(),
        generation: original.authority_generation,
    });
    assert!(
        store
            .write(OWNER, false, |c| c.renew(&issue, None))
            .is_err()
    );
    assert!(
        store
            .write(OWNER, false, |c| c.bind_terminal(&issue, "stale"))
            .is_err()
    );
    assert!(
        store
            .write(OWNER, false, |c| c.release_claim(&issue, false, None))
            .is_err()
    );
    assert!(
        store
            .write(OWNER, false, |c| c.close(&issue, "done", None, false))
            .is_err()
    );
    assert!(
        store
            .write(OWNER, false, |c| c.wait(
                &issue,
                WaitOpts {
                    reason: Some("stale wait".into()),
                    ..Default::default()
                }
            ))
            .is_err()
    );
    assert_eq!(
        store
            .read(None, |c| c.active_claim(&issue))
            .unwrap()
            .unwrap(),
        resumed
    );

    store.opts.run_authority.as_mut().unwrap().generation = resumed.authority_generation;
    store
        .write(OWNER, false, |c| c.release_claim(&issue, false, None))
        .unwrap();
    assert!(
        store
            .read(None, |c| c.worker_attempts("backend"))
            .unwrap()
            .is_empty()
    );
    let ended = store.read(None, |c| c.run_record(&run.id)).unwrap();
    assert!(ended.ended_at.is_some());
    assert!(ended.outcome.is_some());
    store.opts.run_authority = None;
    let (next_claim, next) = launch(&mut store, &issue, REPLACEMENT, false);
    assert_ne!(next.id, run.id);
    assert_eq!(next.branch, run.branch);
    assert_eq!(next.worktree, run.worktree);
    store.opts.run_authority = Some(RunAuthority {
        run_id: run.id,
        generation: None,
    });
    assert!(
        store
            .write(OWNER, false, |c| c.renew(&issue, None))
            .is_err()
    );
    assert_eq!(
        store
            .read(None, |c| c.active_claim(&issue))
            .unwrap()
            .unwrap(),
        next_claim
    );
}

#[test]
fn condition_wake_after_restart_keeps_original_run_and_fresh_lease() {
    let (dir, mut store, issue) = setup();
    let (original, run) = launch(&mut store, &issue, OWNER, true);
    wait(&mut store, &issue, Some("review-ready"));
    let mut opts = store.opts.clone();
    opts.now = Some("2026-12-02T00:00:00Z".parse().unwrap());
    drop(store);
    let mut store = Store::open(&dir.path().join("trk.db"), opts).unwrap();
    let result = store
        .write(HUMAN, false, |c| {
            common::record(c, &issue, GateOutcome::NeedsAttention, Some(original.id))
        })
        .unwrap();
    let CheckResult::Woken { claim } = result else {
        panic!("expected wake: {result:?}")
    };
    let current = store
        .read(None, |c| c.active_claim(&issue))
        .unwrap()
        .unwrap();
    assert_eq!(current.id, claim);
    assert_ne!(claim, original.id);
    assert_eq!(current.run_id.as_deref(), Some(run.id.as_str()));
    assert!(current.lease_until > original.lease_until);
    assert!(current.authority_generation > original.authority_generation);
    assert_eq!(
        store.read(None, |c| c.worker_attempts("backend")).unwrap()[0].run_id,
        run.id.as_str()
    );
}

#[test]
fn manual_claims_have_no_runs_and_manual_launches_have_no_worker_slot() {
    let (_dir, mut store, issue) = setup();
    let claim = store
        .write(OWNER, false, |c| c.claim(&issue, ClaimOpts::default()))
        .unwrap();
    assert_eq!(claim.run_id, None);
    assert_eq!(claim.authority_generation, None);
    let meta = serde_json::json!({"historical": {"session": "retained"}});
    store
        .conn()
        .execute(
            "UPDATE actor SET meta = ?1 WHERE id = ?2",
            rusqlite::params![meta.to_string(), OWNER],
        )
        .unwrap();
    let shown = store
        .read(None, |c| c.show(&issue, With::parse("claims")))
        .unwrap();
    let sessions = store.read(None, |c: &Ctx<'_>| c.runs()).unwrap();
    let session = serde_json::to_value(&sessions[0]).unwrap();
    assert_eq!(session["meta"], meta);
    for value in [&shown["claim"], &shown["claims"][0], &session] {
        assert_eq!(value["actor"], OWNER);
        assert_eq!(value.get("on_behalf_of"), Some(&serde_json::Value::Null));
        for key in [
            "launcher",
            "run_id",
            "authority_generation",
            "cause",
            "result",
        ] {
            assert!(value.get(key).is_none(), "{key}: {value}");
        }
    }
    assert_eq!(
        store.read(None, |c| c.run_history(&issue)).unwrap(),
        [] as [trk_core::run::RunRecord; 0]
    );
    store
        .write(OWNER, false, |c| c.release_claim(&issue, false, None))
        .unwrap();
    let (_, run) = launch(&mut store, &issue, REPLACEMENT, false);
    assert_eq!(run.worker, None);
    assert!(
        store
            .read(None, |c| c.worker_attempts("backend"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn expired_run_cannot_reacquire_or_mutate_replacement() {
    let (_dir, mut store, issue) = setup();
    let (_, run) = launch(&mut store, &issue, OWNER, false);
    store.opts.now = Some("2026-12-02T00:00:00Z".parse().unwrap());
    store
        .write(HUMAN, false, |c| {
            c.note(&issue, "Sweep expired lease", None)
        })
        .unwrap();
    let expired = store.read(None, |c| c.run_record(&run.id)).unwrap();
    assert!(expired.ended_at.is_some());
    assert!(
        store
            .write(OWNER, false, |c| c.claim(&issue, ClaimOpts::default()))
            .is_err()
    );
    let (replacement, _) = launch(&mut store, &issue, REPLACEMENT, false);
    store.opts.run_authority = Some(RunAuthority {
        run_id: run.id,
        generation: None,
    });
    assert!(
        store
            .write(OWNER, false, |c| c.close(&issue, "done", None, false))
            .is_err()
    );
    assert!(
        store
            .write(OWNER, false, |c| c.bind_terminal(&issue, "stale"))
            .is_err()
    );
    assert_eq!(
        store
            .read(None, |c| c.active_claim(&issue))
            .unwrap()
            .unwrap(),
        replacement
    );
}

#[test]
fn offline_history_retains_routing_and_run_outcome_after_terminal_loss() {
    let (dir, mut store, issue) = setup();
    let (_, run) = launch(&mut store, &issue, OWNER, false);
    wait(&mut store, &issue, None);
    store
        .write(OWNER, false, |c| c.run_session_ended())
        .unwrap();
    let opts = store.opts.clone();
    drop(store);
    let store = Store::open_read_only(&dir.path().join("trk.db"), opts).unwrap();
    let shown = store
        .read(None, |c| c.show(&issue, With::parse("runs")))
        .unwrap();
    assert_eq!(shown["runs"][0]["id"], run.id.as_str());
    assert_eq!(shown["runs"][0]["launcher"], "original-launcher");
    assert_eq!(shown["runs"][0]["terminal"], "original-terminal");
    assert!(shown["runs"][0]["ended_at"].is_string());
    assert!(shown["runs"][0]["outcome"].is_string());
    assert!(shown["runs"][0].get("rex").is_none());
    assert_eq!(shown["claims"][0]["run_id"], run.id.as_str());
    assert_eq!(shown["claims"][0]["authority_generation"], 1);
    assert_eq!(shown["runs"][0]["authority_generation"], 1);
    assert_eq!(shown["state"], "waiting");
}

#[test]
fn dry_run_transaction_does_not_publish_run_claim_or_worker_ownership() {
    let (_dir, mut store, issue) = setup();
    let before = store
        .read(None, |c| c.show(&issue, With::parse("all")))
        .unwrap();
    store
        .write(OWNER, true, |c| {
            let attempt = c
                .reserve_worker("backend", 1, &issue, ClaimOpts::default())?
                .unwrap();
            c.prepare_run(attempt.claim, RunOpts::default())?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        store
            .read(None, |c| c.show(&issue, With::parse("all")))
            .unwrap(),
        before
    );
    assert!(
        store
            .read(None, |c| c.worker_attempts("backend"))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store.read(None, |c| c.issue(&issue)).unwrap().state,
        State::Open
    );
}

#[test]
fn ended_waiting_run_cannot_be_resurrected_by_condition_or_chat() {
    for pass in [false, true] {
        let (_dir, mut store, issue) = setup();
        let (claim, run) = launch(&mut store, &issue, OWNER, true);
        store
            .write(OWNER, false, |c| {
                c.wait_gated(
                    &issue,
                    "Follow-up after condition",
                    common::gate(
                        "review-ready",
                        if pass { OnPass::Wake } else { OnPass::Close },
                    ),
                )?;
                c.run_session_ended()
            })
            .unwrap();
        let result = store
            .write(HUMAN, false, |c| {
                common::record(
                    c,
                    &issue,
                    if pass {
                        GateOutcome::Satisfied
                    } else {
                        GateOutcome::NeedsAttention
                    },
                    Some(claim.id),
                )
            })
            .unwrap();
        assert_eq!(
            result,
            if pass {
                CheckResult::PassReopened
            } else {
                CheckResult::Failed
            }
        );
        assert_eq!(
            store.read(None, |c| c.issue(&issue)).unwrap().state,
            State::Open
        );
        assert!(
            store
                .read(None, |c| c.active_claim(&issue))
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .read(None, |c| c.run_record(&run.id))
                .unwrap()
                .ended_at
                .is_some()
        );
        assert!(
            store
                .read(None, |c| c.worker_attempts("backend"))
                .unwrap()
                .is_empty()
        );
    }
    let (_dir, mut store, issue) = setup();
    launch(&mut store, &issue, OWNER, false);
    wait(&mut store, &issue, None);
    store
        .write(OWNER, false, |c| c.run_session_ended())
        .unwrap();
    assert!(
        store
            .write(OWNER, false, |c| c.resume_chat(&issue, "Continue"))
            .is_err()
    );
    assert!(
        store
            .read(None, |c| c.active_claim(&issue))
            .unwrap()
            .is_none()
    );
}

#[test]
fn managed_actor_can_hold_manual_collateral_claim_without_inventing_a_run() {
    let (_dir, mut store, issue) = setup();
    let (claim, run) = launch(&mut store, &issue, OWNER, false);
    let collateral = store
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                title: "Related manual work".into(),
                ..Default::default()
            })
        })
        .unwrap();
    store.opts.run_authority = Some(RunAuthority {
        run_id: run.id,
        generation: claim.authority_generation,
    });
    let manual = store
        .write(OWNER, false, |c| c.claim(&collateral, ClaimOpts::default()))
        .unwrap();
    assert_eq!(manual.run_id, None);
    store
        .write(OWNER, false, |c| c.renew(&collateral, None))
        .unwrap();
    store
        .write(OWNER, false, |c| c.release_claim(&collateral, false, None))
        .unwrap();
    assert_eq!(
        store.read(None, |c| c.run_history(&collateral)).unwrap(),
        [] as [trk_core::run::RunRecord; 0]
    );
    assert_eq!(
        store
            .read(None, |c| c.active_claim(&issue))
            .unwrap()
            .unwrap(),
        claim
    );
}
