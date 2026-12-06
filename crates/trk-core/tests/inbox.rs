#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::Duration;

use trk_core::inbox::{
    ExecutionGrant, HostBinding, HostCapabilities, HostQualification, InboxEffect,
};
use trk_core::model::OnPass;
use trk_core::ops::{CheckResult, CheckRun, ClaimOpts, NewIssue, WaitOpts};
use trk_core::run::{RunAuthority, RunOpts};
use trk_core::{Code, Store, StoreOpts};

const HUMAN: &str = "human:inbox@example.com";
const OWNER: &str = "agent:reference:inbox-owner";
const OTHER: &str = "agent:reference:other";

struct TestProcess(std::process::Child);

impl Drop for TestProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Fixture {
    directory: tempfile::TempDir,
    store: Store,
    issue: String,
    binding: HostBinding,
}

fn capabilities() -> HostCapabilities {
    HostCapabilities {
        admission_consumption: true,
        provenance: true,
        pending_revocation: true,
        cancellation_settlement: true,
        restore: true,
        provider_admission: true,
        tools: true,
        mutation_fencing: true,
    }
}

impl Fixture {
    fn new() -> Self {
        Self::with_process(
            trk_core::system::process_identity(i64::from(std::process::id())).unwrap(),
        )
    }

    fn with_process(process: trk_core::system::ProcessIdentity) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let mut store = Store::install(
            &root.join("inbox.db"),
            StoreOpts {
                now: Some("2026-12-01T00:00:00Z".parse().unwrap()),
                ..Default::default()
            },
        )
        .unwrap();
        store.opts.host_qualification = Some(HostQualification {
            adapter: "reference-host".into(),
            version: "1.2.3".into(),
            capabilities: capabilities(),
        });
        let issue = store
            .write(HUMAN, false, |c| {
                c.create(NewIssue {
                    title: "Durable execution admission".into(),
                    ..Default::default()
                })
            })
            .unwrap();
        let run = store
            .write(OWNER, false, |c| {
                let claim = c.claim(
                    &issue,
                    ClaimOpts {
                        worktree: Some(root.to_string_lossy().into_owned()),
                        host: trk_core::system::hostname().map(str::to_owned),
                        terminal: Some("original-terminal".into()),
                        launcher: Some("original-launcher".into()),
                        ..Default::default()
                    },
                )?;
                let run = c.prepare_run(claim.id, RunOpts::default())?;
                c.run_phase(&run.id, "launching")?;
                Ok(run)
            })
            .unwrap();
        store
            .write(HUMAN, false, |c| {
                c.inbox_stage(
                    &run.id,
                    "briefing",
                    HUMAN,
                    "Initial task; history is only context",
                )
            })
            .unwrap();
        store
            .write(OWNER, false, |c| {
                assert!(c.bind_run_session(&run.id)?);
                Ok(())
            })
            .unwrap();
        let binding = HostBinding {
            run_id: run.id.clone(),
            instance_id: uuid::Uuid::new_v4().to_string(),
            adapter: "reference-host".into(),
            version: "1.2.3".into(),
            conversation: uuid::Uuid::new_v4().to_string(),
            host: trk_core::system::hostname().unwrap().into(),
            pid: process.pid,
            birth: process.birth.clone(),
            cwd: root.to_string_lossy().into_owned(),
            capabilities: capabilities(),
        };
        store.opts.host_qualification = Some(HostQualification {
            adapter: binding.adapter.clone(),
            version: binding.version.clone(),
            capabilities: capabilities(),
        });
        store.opts.host_process = Some(process);
        store.opts.host_instance = Some(binding.instance_id.clone());
        store.opts.run_authority = Some(RunAuthority {
            run_id: run.id,
            generation: None,
        });
        store
            .write(OWNER, false, |c| {
                c.host_register(&binding)?;
                c.run_phase(&binding.run_id, "started")?;
                Ok(())
            })
            .unwrap();
        Self {
            directory,
            store,
            issue,
            binding,
        }
    }

    fn next(&mut self) -> ExecutionGrant {
        self.store
            .write(OWNER, false, |c| {
                c.inbox_next(&self.binding.run_id, &self.binding.instance_id)
            })
            .unwrap()
            .unwrap()
            .grant
    }

    fn ack(&mut self) -> ExecutionGrant {
        let grant = self.next();
        self.store
            .write(OWNER, false, |c| c.inbox_ack(&grant))
            .unwrap();
        grant
    }

    fn state(&self, grant: &ExecutionGrant) -> String {
        self.store
            .conn()
            .query_row(
                "SELECT state FROM run_inbox WHERE message_id=?1",
                [&grant.message_id],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn enqueue(&mut self, text: &str) -> ExecutionGrant {
        self.store
            .write(HUMAN, false, |c| {
                c.inbox_enqueue(&self.binding.run_id, "human-resume", HUMAN, text)
            })
            .unwrap()
            .grant
    }

    fn expire(&mut self) {
        self.store.opts.now = Some(self.store.now() + jiff::SignedDuration::from_mins(31));
        self.store.write(HUMAN, false, |_| Ok(())).unwrap();
    }
}

#[test]
fn initial_intent_survives_store_restart_and_gets_one_immutable_grant() {
    let mut f = Fixture::new();
    let grant = f.next();
    let path = f.directory.path().join("inbox.db");
    let opts = f.store.opts.clone();
    drop(f.store);
    f.store = Store::open(&path, opts).unwrap();
    assert_eq!(f.next(), grant);
    f.store
        .write(OWNER, false, |c| c.inbox_ack(&grant))
        .unwrap();
    assert!(
        f.store
            .write(OWNER, false, |c| c.inbox_ack(&grant))
            .is_err()
    );
    assert!(
        f.store
            .write(OWNER, false, |c| c
                .inbox_next(&grant.run_id, &grant.instance_id))
            .unwrap()
            .is_none()
    );
    for assignment in [
        "source='forged'",
        "actor='agent:reference:inbox-owner'",
        "text='forged'",
        "generation=generation+1",
        "instance_id='replacement'",
    ] {
        assert!(
            f.store
                .conn()
                .execute(
                    &format!("UPDATE run_inbox SET {assignment} WHERE message_id=?1"),
                    [&grant.message_id]
                )
                .is_err()
        );
    }
    f.store
        .write(OWNER, false, |c| c.inbox_complete(&grant))
        .unwrap();
    assert_eq!(f.state(&grant), "completed");
    assert!(
        f.store
            .write(OWNER, false, |c| c.inbox_authorize(&grant))
            .is_err()
    );
}

#[test]
fn every_grant_identity_and_observed_host_identity_is_required_at_effect_owner() {
    let mut f = Fixture::new();
    let grant = f.ack();
    let action = InboxEffect::Write {
        path: "result.txt".into(),
        text: "forbidden".into(),
    };
    for index in 0..4 {
        let mut wrong = grant.clone();
        match index {
            0 => wrong.run_id = uuid::Uuid::new_v4().to_string(),
            1 => wrong.message_id = uuid::Uuid::new_v4().to_string(),
            2 => wrong.generation += 1,
            _ => wrong.instance_id = uuid::Uuid::new_v4().to_string(),
        }
        assert!(
            f.store
                .write(OWNER, false, |c| c.inbox_effect(&wrong, &action))
                .is_err()
        );
    }
    assert!(
        f.store
            .write(OTHER, false, |c| c.inbox_effect(&grant, &action))
            .is_err()
    );
    let original = f.store.opts.clone();
    for mismatch in 0..7 {
        f.store.opts = original.clone();
        match mismatch {
            0 => f.store.opts.host_instance = None,
            1 => f.store.opts.host_process = None,
            2 => f
                .store
                .opts
                .host_process
                .as_mut()
                .unwrap()
                .birth
                .push_str("-reused"),
            3 => f
                .store
                .opts
                .host_qualification
                .as_mut()
                .unwrap()
                .version
                .push_str("-unknown"),
            4 => {
                f.store
                    .opts
                    .host_qualification
                    .as_mut()
                    .unwrap()
                    .capabilities
                    .mutation_fencing = false
            }
            5 => {
                f.store.opts.run_authority.as_mut().unwrap().generation = Some(grant.generation + 1)
            }
            _ => f
                .store
                .opts
                .host_qualification
                .as_mut()
                .unwrap()
                .adapter
                .push_str("-other"),
        }
        assert!(
            f.store
                .write(OWNER, false, |c| c.inbox_effect(&grant, &action))
                .is_err()
        );
    }
    f.store.opts = original;
    assert!(!f.directory.path().join("result.txt").exists());
    f.store
        .write(OWNER, false, |c| {
            c.inbox_effect(
                &grant,
                &InboxEffect::Write {
                    path: "result.txt".into(),
                    text: "authorized".into(),
                },
            )
        })
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(f.directory.path().join("result.txt")).unwrap(),
        "authorized"
    );
}

#[test]
fn expiry_before_consumption_revokes_and_after_ack_preserves_uncertainty() {
    for acknowledged in [false, true] {
        let mut f = Fixture::new();
        let grant = if acknowledged { f.ack() } else { f.next() };
        f.expire();
        assert_eq!(
            f.state(&grant),
            if acknowledged { "uncertain" } else { "revoked" }
        );
        assert!(
            f.store
                .write(OWNER, false, |c| c.inbox_ack(&grant))
                .is_err()
        );
        assert!(
            f.store
                .write(OWNER, false, |c| c.inbox_effect(
                    &grant,
                    &InboxEffect::Note {
                        text: "late".into()
                    }
                ))
                .is_err()
        );
        assert!(
            f.store
                .write(OWNER, false, |c| c.inbox_complete(&grant))
                .is_err()
        );
    }
}

#[test]
fn expiry_is_checked_even_when_failed_write_rolls_back_lease_sweep() {
    let mut f = Fixture::new();
    let grant = f.ack();
    f.store.opts.now = Some(f.store.now() + jiff::SignedDuration::from_mins(31));
    assert!(
        f.store
            .write(OWNER, false, |c| c.inbox_effect(
                &grant,
                &InboxEffect::Write {
                    path: "late.txt".into(),
                    text: "late".into(),
                }
            ))
            .is_err()
    );
    assert!(!f.directory.path().join("late.txt").exists());
}

#[test]
fn live_host_cannot_be_replaced_and_old_instance_cannot_revoke_new_work() {
    let mut f = Fixture::new();
    let grant = f.ack();
    let mut replacement = f.binding.clone();
    replacement.instance_id = uuid::Uuid::new_v4().to_string();
    f.store.opts.host_instance = Some(replacement.instance_id.clone());
    assert!(
        f.store
            .write(OWNER, false, |c| c.host_register(&replacement))
            .is_err()
    );
    assert!(
        f.store
            .write(OWNER, false, |c| c
                .inbox_revoke(&grant.run_id, "stale shutdown"))
            .is_err()
    );
    f.store.opts.host_instance = Some(f.binding.instance_id.clone());
    f.store
        .write(OWNER, false, |c| c.inbox_authorize(&grant))
        .unwrap();
    f.store
        .write(OWNER, false, |c| c.inbox_revoke(&grant.run_id, "interrupt"))
        .unwrap();
    assert_eq!(f.state(&grant), "uncertain");
    let fresh = f.enqueue("Fresh instruction, not adopted history");
    assert_ne!(fresh.message_id, grant.message_id);
    f.store
        .write(OWNER, false, |c| c.inbox_ack(&fresh))
        .unwrap();
    assert!(
        f.store
            .write(OWNER, false, |c| c.inbox_authorize(&grant))
            .is_err()
    );
}

#[test]
fn claim_replacement_and_lifecycle_end_revoke_pending_effects() {
    for action in [
        InboxEffect::Wait {
            reason: "decision".into(),
        },
        InboxEffect::Release {
            reason: "handoff".into(),
        },
        InboxEffect::Close {
            message: "done".into(),
        },
    ] {
        let mut f = Fixture::new();
        let grant = f.ack();
        f.store
            .write(OWNER, false, |c| c.inbox_effect(&grant, &action))
            .unwrap();
        assert_eq!(f.state(&grant), "uncertain");
        assert!(
            f.store
                .write(OWNER, false, |c| c.inbox_effect(
                    &grant,
                    &InboxEffect::Note {
                        text: "late".into()
                    }
                ))
                .is_err()
        );
    }
    let mut f = Fixture::new();
    let grant = f.ack();
    f.store.opts.run_authority = None;
    f.store
        .write(HUMAN, false, |c| {
            c.claim(
                &f.issue,
                ClaimOpts {
                    force: true,
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(f.state(&grant), "uncertain");
    assert!(
        f.store
            .write(OWNER, false, |c| c.inbox_authorize(&grant))
            .is_err()
    );
}

#[test]
fn restored_history_cannot_acquire_fresh_generation_and_human_resume_preserves_wake_count() {
    let mut f = Fixture::new();
    let old = f.ack();
    f.store
        .conn()
        .execute("UPDATE issue SET wake_count=3 WHERE id=?1", [&f.issue])
        .unwrap();
    f.store
        .write(OWNER, false, |c| {
            c.wait(
                &f.issue,
                WaitOpts {
                    reason: Some("human decision".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let fresh = f
        .store
        .write(HUMAN, false, |c| {
            let previous = c.session_claim(&f.issue)?.unwrap();
            c.resume(
                &f.issue,
                previous.id,
                c.issue_revision(&f.issue)?,
                "Continue with the decision",
            )?;
            c.inbox_enqueue(
                &old.run_id,
                "human-resume",
                HUMAN,
                "Continue with the decision",
            )
        })
        .unwrap()
        .grant;
    assert_eq!(fresh.generation, old.generation + 1);
    assert_ne!(fresh.message_id, old.message_id);
    assert_eq!(
        f.store
            .read(None, |c| c.issue(&f.issue))
            .unwrap()
            .wake_count,
        3
    );
    let mut adopted = old.clone();
    adopted.generation = fresh.generation;
    assert!(
        f.store
            .write(OWNER, false, |c| c.inbox_ack(&adopted))
            .is_err()
    );
    f.store
        .write(OWNER, false, |c| c.inbox_ack(&fresh))
        .unwrap();
    f.store
        .write(OWNER, false, |c| {
            c.inbox_effect(
                &fresh,
                &InboxEffect::Note {
                    text: "fresh authorized work".into(),
                },
            )
        })
        .unwrap();
}

#[test]
fn condition_wakes_keep_budget_and_pass_wake_does_not_consume_it() {
    for (exit, on_pass, max_wakes, expected) in [(1, OnPass::Close, 5, 1), (0, OnPass::Wake, 0, 0)]
    {
        let mut f = Fixture::new();
        let old = f.ack();
        f.store.opts.max_wakes = max_wakes;
        f.store
            .write(OWNER, false, |c| {
                c.wait(
                    &f.issue,
                    WaitOpts {
                        reason: Some("pending outcome".into()),
                        check: Some("condition".into()),
                        on_pass,
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        let fresh = f
            .store
            .write(HUMAN, false, |c| {
                let previous = c.session_claim(&f.issue)?.unwrap();
                let result = c.check_record(
                    &f.issue,
                    "condition",
                    c.issue_revision(&f.issue)?,
                    &CheckRun {
                        exit: Some(exit),
                        output: "condition evidence".into(),
                        ..Default::default()
                    },
                    Some(previous.id),
                )?;
                assert!(matches!(
                    result,
                    CheckResult::Woken { .. } | CheckResult::PassWoken { .. }
                ));
                c.inbox_enqueue(&old.run_id, "check-wake", HUMAN, "New condition result")
            })
            .unwrap()
            .grant;
        assert_eq!(fresh.generation, old.generation + 1);
        assert_eq!(
            f.store
                .read(None, |c| c.issue(&f.issue))
                .unwrap()
                .wake_count,
            expected
        );
        assert_eq!(f.state(&old), "uncertain");
    }
    let mut f = Fixture::new();
    let old = f.ack();
    f.store.opts.max_wakes = 0;
    f.store
        .write(OWNER, false, |c| {
            c.wait(
                &f.issue,
                WaitOpts {
                    check: Some("condition".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let result = f
        .store
        .write(HUMAN, false, |c| {
            let previous = c.session_claim(&f.issue)?.unwrap();
            c.check_record(
                &f.issue,
                "condition",
                c.issue_revision(&f.issue)?,
                &CheckRun {
                    exit: Some(1),
                    ..Default::default()
                },
                Some(previous.id),
            )
        })
        .unwrap();
    assert_eq!(result, CheckResult::Failed);
    assert!(
        f.store
            .write(HUMAN, false, |c| c.inbox_enqueue(
                &old.run_id,
                "check-wake",
                HUMAN,
                "Cannot bypass cap"
            ))
            .is_err()
    );
}

#[test]
fn expiry_recovery_retains_ambiguous_history_but_requires_new_intent() {
    let mut f = Fixture::new();
    let old = f.ack();
    f.expire();
    f.store
        .write(OWNER, false, |c| {
            c.recover_claim(&f.issue, &BTreeMap::new())
        })
        .unwrap();
    assert_eq!(f.state(&old), "uncertain");
    assert!(
        f.store
            .write(OWNER, false, |c| c
                .inbox_next(&old.run_id, &old.instance_id))
            .unwrap()
            .is_none()
    );
    let new = f.enqueue("Explicit post-timeout work");
    assert_eq!(new.generation, old.generation + 1);
    assert_ne!(new.message_id, old.message_id);
}

#[test]
fn owner_serializes_revoke_before_delayed_effect_without_touching_workspace() {
    let mut f = Fixture::new();
    let grant = f.ack();
    let mut delayed =
        Store::open(&f.directory.path().join("inbox.db"), f.store.opts.clone()).unwrap();
    let (released, wait) = mpsc::channel();
    let delayed_grant = grant.clone();
    let thread = std::thread::spawn(move || {
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        delayed.write(OWNER, false, |c| {
            c.inbox_effect(
                &delayed_grant,
                &InboxEffect::Write {
                    path: "delayed.txt".into(),
                    text: "must not happen".into(),
                },
            )
        })
    });
    f.store
        .write(OWNER, false, |c| {
            c.inbox_revoke(&grant.run_id, "revoke before interrupt")?;
            released.send(()).unwrap();
            Ok(())
        })
        .unwrap();
    assert!(thread.join().unwrap().is_err());
    assert!(!f.directory.path().join("delayed.txt").exists());
    assert_eq!(f.state(&grant), "uncertain");
}

#[test]
fn effects_refuse_read_transactions_dry_runs_and_workspace_escape() {
    let mut f = Fixture::new();
    let grant = f.ack();
    let action = InboxEffect::Write {
        path: "dry.txt".into(),
        text: "not written".into(),
    };
    assert!(
        f.store
            .read(Some(OWNER), |c| c.inbox_effect(&grant, &action))
            .is_err()
    );
    assert!(
        f.store
            .write(OWNER, true, |c| c.inbox_effect(&grant, &action))
            .is_err()
    );
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret"), "original").unwrap();
    std::os::unix::fs::symlink(outside.path(), f.directory.path().join("escape")).unwrap();
    for path in [
        "../secret",
        "/tmp/secret",
        ".git/config",
        ".trk/trk.db",
        "escape/secret",
    ] {
        assert!(
            f.store
                .write(OWNER, false, |c| c.inbox_effect(
                    &grant,
                    &InboxEffect::Write {
                        path: path.into(),
                        text: "forbidden".into(),
                    }
                ))
                .is_err()
        );
    }
    assert_eq!(
        std::fs::read_to_string(outside.path().join("secret")).unwrap(),
        "original"
    );
    assert!(!f.directory.path().join("dry.txt").exists());
    assert_eq!(
        f.store
            .write(OWNER, false, |c| c.inbox_enqueue(
                &grant.run_id,
                "human",
                HUMAN,
                "forged actor"
            ))
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
}

#[test]
fn dead_host_replacement_never_replays_accepted_work_and_can_restore_waiting_context() {
    for waiting in [false, true] {
        let mut child = TestProcess(
            std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .unwrap(),
        );
        let process = trk_core::system::process_identity(i64::from(child.0.id())).unwrap();
        let mut f = Fixture::with_process(process);
        let old = f.ack();
        if waiting {
            f.store
                .write(OWNER, false, |c| {
                    c.inbox_effect(
                        &old,
                        &InboxEffect::Wait {
                            reason: "decision".into(),
                        },
                    )
                })
                .unwrap();
        }
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        let current = trk_core::system::process_identity(i64::from(std::process::id())).unwrap();
        let mut replacement = f.binding.clone();
        replacement.instance_id = uuid::Uuid::new_v4().to_string();
        replacement.pid = current.pid;
        replacement.birth = current.birth.clone();
        f.store.opts.host_instance = Some(replacement.instance_id.clone());
        f.store.opts.host_process = Some(current);
        f.store
            .write(OWNER, false, |c| c.host_register(&replacement))
            .unwrap();
        assert_eq!(f.state(&old), "uncertain");
        assert!(
            f.store
                .write(OWNER, false, |c| c
                    .inbox_next(&old.run_id, &replacement.instance_id))
                .unwrap()
                .is_none()
        );
        assert!(f.store.write(OWNER, false, |c| c.inbox_ack(&old)).is_err());
        if waiting {
            assert!(
                f.store
                    .read(None, |c| c.active_claim(&f.issue))
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                f.store.read(None, |c| c.issue(&f.issue)).unwrap().state,
                trk_core::State::Waiting
            );
        } else {
            let fresh = f.enqueue("Fresh intent after explicitly replacing dead host");
            assert_eq!(fresh.instance_id, replacement.instance_id);
            assert_ne!(fresh.message_id, old.message_id);
            f.store
                .write(OWNER, false, |c| c.inbox_ack(&fresh))
                .unwrap();
        }
        f.store.opts.host_instance = Some(old.instance_id.clone());
        assert!(
            f.store
                .write(OWNER, false, |c| c
                    .inbox_revoke(&old.run_id, "late old shutdown"))
                .is_err()
        );
    }
}

#[test]
fn copied_environment_cannot_mutate_hosted_run_but_fixed_supervisor_can_revoke() {
    use trk_core::inbox::{HostSupervisorAction, HostSupervisorResult};
    let mut f = Fixture::new();
    let grant = f.ack();
    f.store.opts.host_process = None;
    f.store.opts.host_instance = None;
    assert!(
        f.store
            .write(OWNER, false, |c| c.note(&f.issue, "bypassing broker", None))
            .is_err()
    );
    assert_eq!(
        f.store
            .host_supervise(
                OWNER,
                &grant.run_id,
                HostSupervisorAction::Revoke {
                    reason: "fence before process interruption",
                }
            )
            .unwrap(),
        HostSupervisorResult::Revoked
    );
    assert_eq!(f.state(&grant), "uncertain");
    assert_eq!(
        f.store
            .host_supervise(
                OWNER,
                &grant.run_id,
                HostSupervisorAction::Renew {
                    worker_slots: &BTreeMap::new(),
                }
            )
            .unwrap(),
        HostSupervisorResult::Current
    );
    let messages = f
        .store
        .read(None, |c| c.inbox_messages(&grant.run_id))
        .unwrap();
    assert_eq!(messages[0]["grant"]["message_id"], grant.message_id);
    assert_eq!(messages[0]["state"], "uncertain");
}

#[test]
fn failed_enqueue_rolls_back_restoration_and_old_delivery_failure_cannot_end_new_claim() {
    let mut f = Fixture::new();
    let old = f.ack();
    f.store
        .write(OWNER, false, |c| {
            c.wait(
                &f.issue,
                WaitOpts {
                    reason: Some("decision".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let qualification = f.store.opts.host_qualification.clone();
    f.store.opts.host_qualification.as_mut().unwrap().version = "unqualified".into();
    assert!(
        f.store
            .write(HUMAN, false, |c| {
                let previous = c.session_claim(&f.issue)?.unwrap();
                c.resume(
                    &f.issue,
                    previous.id,
                    c.issue_revision(&f.issue)?,
                    "decision",
                )?;
                c.inbox_enqueue(&old.run_id, "human-resume", HUMAN, "decision")
            })
            .is_err()
    );
    assert_eq!(
        f.store.read(None, |c| c.issue(&f.issue)).unwrap().state,
        trk_core::State::Waiting
    );
    assert_eq!(
        f.store
            .read(None, |c| c.run_record(&old.run_id))
            .unwrap()
            .authority_generation,
        old.generation
    );
    f.store.opts.host_qualification = qualification;
    let (first, first_message) = f
        .store
        .write(HUMAN, false, |c| {
            let previous = c.session_claim(&f.issue)?.unwrap();
            let claim = c.resume(
                &f.issue,
                previous.id,
                c.issue_revision(&f.issue)?,
                "first decision",
            )?;
            Ok((
                claim,
                c.inbox_enqueue(&old.run_id, "human-resume", HUMAN, "first decision")?,
            ))
        })
        .unwrap();
    f.store
        .write(OWNER, false, |c| {
            c.inbox_ack(&first_message.grant)?;
            c.inbox_effect(
                &first_message.grant,
                &InboxEffect::Wait {
                    reason: "another decision".into(),
                },
            )
        })
        .unwrap();
    let fresh = f
        .store
        .write(HUMAN, false, |c| {
            let previous = c.session_claim(&f.issue)?.unwrap();
            c.resume(
                &f.issue,
                previous.id,
                c.issue_revision(&f.issue)?,
                "second decision",
            )?;
            c.inbox_enqueue(&old.run_id, "human-resume", HUMAN, "second decision")
        })
        .unwrap();
    assert!(
        !f.store
            .write(HUMAN, false, |c| c.resume_failed(
                &f.issue,
                first.id,
                "delayed old delivery failure"
            ))
            .unwrap()
    );
    f.store
        .write(OWNER, false, |c| c.inbox_ack(&fresh.grant))
        .unwrap();
    f.store
        .write(OWNER, false, |c| c.inbox_authorize(&fresh.grant))
        .unwrap();
}

#[test]
fn unsupported_or_changed_qualification_never_grants_work() {
    let mut f = Fixture::new();
    let grant = f.ack();
    let trusted = f.store.opts.host_qualification.clone().unwrap();
    for capability in 0..8 {
        let mut qualification = trusted.clone();
        match capability {
            0 => qualification.capabilities.admission_consumption = false,
            1 => qualification.capabilities.provenance = false,
            2 => qualification.capabilities.pending_revocation = false,
            3 => qualification.capabilities.cancellation_settlement = false,
            4 => qualification.capabilities.restore = false,
            5 => qualification.capabilities.provider_admission = false,
            6 => qualification.capabilities.tools = false,
            _ => qualification.capabilities.mutation_fencing = false,
        }
        f.store.opts.host_qualification = Some(qualification);
        assert!(
            f.store
                .write(OWNER, false, |c| c.inbox_authorize(&grant))
                .is_err()
        );
    }
    f.store.opts.host_qualification = Some(trusted);
    let mut wrong = f.binding.clone();
    wrong.version = "2.0.0".into();
    f.store.opts.host_qualification.as_mut().unwrap().version = wrong.version.clone();
    assert!(
        f.store
            .write(OWNER, false, |c| c.host_register(&wrong))
            .is_err()
    );
}

#[test]
fn polling_acknowledgement_and_notes_do_not_renew_hosted_leases() {
    use trk_core::inbox::{HostSupervisorAction, HostSupervisorResult};
    let mut f = Fixture::new();
    let before = f
        .store
        .read(None, |c| c.active_claim(&f.issue))
        .unwrap()
        .unwrap()
        .lease_until;
    f.store.opts.now = Some(f.store.now() + jiff::SignedDuration::from_mins(5));
    let grant = f.ack();
    f.store
        .write(OWNER, false, |c| {
            c.inbox_authorize(&grant)?;
            c.inbox_effect(
                &grant,
                &InboxEffect::Note {
                    text: "does not renew".into(),
                },
            )?;
            c.inbox_complete(&grant)
        })
        .unwrap();
    assert_eq!(
        f.store
            .read(None, |c| c.active_claim(&f.issue))
            .unwrap()
            .unwrap()
            .lease_until,
        before
    );
    assert_eq!(
        f.store
            .host_supervise(
                OWNER,
                &grant.run_id,
                HostSupervisorAction::Renew {
                    worker_slots: &BTreeMap::new(),
                }
            )
            .unwrap(),
        HostSupervisorResult::Current
    );
    assert!(
        f.store
            .read(None, |c| c.active_claim(&f.issue))
            .unwrap()
            .unwrap()
            .lease_until
            > before
    );
}

#[test]
fn pass_wake_uses_qualified_host_route_without_enabling_legacy_unsendable_sessions() {
    let mut f = Fixture::new();
    f.store.opts.routable_launchers = Some(Vec::new());
    f.store
        .write(OWNER, false, |c| {
            c.wait(
                &f.issue,
                WaitOpts {
                    reason: Some("remaining work".into()),
                    check: Some("condition".into()),
                    on_pass: OnPass::Wake,
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let mut legacy = Store::install(
        &f.directory.path().join("legacy.db"),
        StoreOpts {
            now: f.store.opts.now,
            routable_launchers: Some(Vec::new()),
            ..Default::default()
        },
    )
    .unwrap();
    let issue = legacy
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                title: "Legacy unsendable session".into(),
                ..Default::default()
            })
        })
        .unwrap();
    legacy
        .write(OTHER, false, |c| {
            c.claim(
                &issue,
                ClaimOpts {
                    host: trk_core::system::hostname().map(str::to_owned),
                    terminal: Some("legacy-terminal".into()),
                    launcher: Some("unsendable".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(
        legacy
            .write(OTHER, false, |c| c.wait(
                &issue,
                WaitOpts {
                    check: Some("condition".into()),
                    on_pass: OnPass::Wake,
                    ..Default::default()
                }
            ))
            .unwrap_err()
            .code(),
        Code::InvalidField
    );
    // Even a configured legacy send route cannot substitute for a disqualified host.
    f.store.opts.routable_launchers = Some(vec!["original-launcher".into()]);
    f.store
        .opts
        .host_qualification
        .as_mut()
        .unwrap()
        .capabilities
        .provider_admission = false;
    assert_eq!(
        f.store
            .write(HUMAN, false, |c| c.wait(
                &f.issue,
                WaitOpts {
                    check: Some("condition".into()),
                    on_pass: OnPass::Wake,
                    ..Default::default()
                }
            ))
            .unwrap_err()
            .code(),
        Code::InvalidField
    );
}

#[test]
fn distinct_authenticated_sender_can_enqueue_but_never_consume_recipient_authority() {
    let mut f = Fixture::new();
    let original = f.ack();
    f.store
        .write(OWNER, false, |c| c.inbox_complete(&original))
        .unwrap();
    f.store.opts.run_authority = None;
    let source_issue = f
        .store
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                title: "Independent sender".into(),
                ..Default::default()
            })
        })
        .unwrap();
    let source = f
        .store
        .write(OTHER, false, |c| {
            let claim = c.claim(&source_issue, ClaimOpts::default())?;
            c.prepare_run(claim.id, RunOpts::default())
        })
        .unwrap();
    f.store.opts.run_authority = Some(RunAuthority {
        run_id: source.id,
        generation: Some(1),
    });
    let message = f
        .store
        .write(OTHER, false, |c| {
            c.inbox_enqueue(
                &original.run_id,
                "trk-send",
                OTHER,
                "Please inspect this result",
            )
        })
        .unwrap();
    assert_eq!(message.actor, OTHER);
    assert_eq!(message.grant.run_id, original.run_id);
    assert!(
        f.store
            .write(OTHER, false, |c| c.inbox_ack(&message.grant))
            .is_err()
    );
    f.store.opts.run_authority = Some(RunAuthority {
        run_id: original.run_id,
        generation: None,
    });
    f.store
        .write(OWNER, false, |c| c.inbox_ack(&message.grant))
        .unwrap();
    f.store
        .write(OWNER, false, |c| c.inbox_authorize(&message.grant))
        .unwrap();
}
