use trk_core::omp::{OmpBinding, OmpLaunch};
use trk_core::ops::{ClaimOpts, NewIssue, WaitOpts};
use trk_core::run::{RunAuthority, RunOpts, RunRecord};
use trk_core::{Code, Result, State, Store, StoreOpts};

const HUMAN: &str = "human:omp@example.com";
const ACTOR: &str = "agent:omp:3b3486ab-69bd-4cdd-b070-ccf235c42f01";
const CONVERSATION: &str = "3b3486ab-69bd-4cdd-b070-ccf235c42f02";
const OTHER_CONVERSATION: &str = "3b3486ab-69bd-4cdd-b070-ccf235c42f03";
const INSTANCE: &str = "3b3486ab-69bd-4cdd-b070-ccf235c42f04";
const NEXT_INSTANCE: &str = "3b3486ab-69bd-4cdd-b070-ccf235c42f05";
const SERVER: &str = "original-rex-server";
const NEXT_SERVER: &str = "restored-rex-server";
const SESSION: &str = "session:3b3486ab-69bd-4cdd-b070-ccf235c42f06";
const BLOCK: &str = "block:3b3486ab-69bd-4cdd-b070-ccf235c42f07";
const OTHER_BLOCK: &str = "block:3b3486ab-69bd-4cdd-b070-ccf235c42f08";

struct Fixture {
    _dir: tempfile::TempDir,
    store: Store,
    run: RunRecord,
    project: String,
    cwd: String,
    file: String,
    socket: String,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let project = root.join(".trk").to_str().unwrap().to_owned();
        let cwd = root.to_str().unwrap().to_owned();
        let file = root.join("conversation.jsonl").to_str().unwrap().to_owned();
        std::fs::write(&file, "original conversation\n").unwrap();
        let socket = root.join("control.sock").to_str().unwrap().to_owned();
        let mut store = Store::install(
            &root.join(".trk/trk.db"),
            StoreOpts {
                now: Some("2026-12-01T00:00:00Z".parse().unwrap()),
                ..Default::default()
            },
        )
        .unwrap();
        let issue = store
            .write(HUMAN, false, |ctx| {
                ctx.create(NewIssue {
                    title: "Restore the original conversation".into(),
                    ..Default::default()
                })
            })
            .unwrap();
        let run = store
            .write(ACTOR, false, |ctx| {
                let claim = ctx.claim(
                    &issue,
                    ClaimOpts {
                        agent: Some("implementer".into()),
                        launcher: Some("rex".into()),
                        ..Default::default()
                    },
                )?;
                let run = ctx.prepare_run(claim.id, RunOpts::default())?;
                ctx.prepare_omp(&run.id, &project, CONVERSATION, &cwd)?;
                ctx.run_phase(&run.id, "launching")?;
                ctx.run_record(&run.id)
            })
            .unwrap();
        store
            .omp_launch(
                ACTOR,
                &run.id,
                OmpLaunch::ReserveRexBinding {
                    endpoint: "http://localhost:4780",
                    host_id: "same-local-host",
                    instance_id: SERVER,
                },
            )
            .unwrap();
        store
            .omp_launch(
                ACTOR,
                &run.id,
                OmpLaunch::BindRexSession {
                    session_id: SESSION,
                },
            )
            .unwrap();
        let binding = store.read(None, |ctx| ctx.rex_binding()).unwrap().unwrap();
        store
            .omp_launch(
                ACTOR,
                &run.id,
                OmpLaunch::PrepareRex {
                    binding: &binding,
                    cwd: &cwd,
                },
            )
            .unwrap();
        let run = store.read(None, |ctx| ctx.run_record(&run.id)).unwrap();
        Self {
            _dir: dir,
            store,
            run,
            project,
            cwd,
            file,
            socket,
        }
    }

    fn admit(&mut self) {
        self.store
            .omp_launch(
                ACTOR,
                &self.run.id,
                OmpLaunch::RegisterRex { block_id: BLOCK },
            )
            .unwrap();
    }

    fn register(&mut self) -> Result<OmpBinding> {
        self.store.register_omp(
            ACTOR,
            &self.run.id,
            CONVERSATION,
            &self.file,
            &self.cwd,
            BLOCK,
            SERVER,
            INSTANCE,
            &self.socket,
        )
    }

    fn restore(&mut self) -> Result<OmpBinding> {
        self.store.restore_omp(
            ACTOR,
            &self.run.id,
            CONVERSATION,
            &self.file,
            &self.cwd,
            BLOCK,
            NEXT_SERVER,
            NEXT_INSTANCE,
            &self.socket,
        )
    }

    fn binding(&self) -> OmpBinding {
        self.store
            .read(None, |ctx| ctx.omp_binding(&self.run.id))
            .unwrap()
            .unwrap()
    }

    fn enable(&mut self, instance: &str) {
        self.store.opts.omp_instance = Some(instance.into());
    }
}

#[test]
fn initial_callback_requires_prepared_identity_and_registered_owned_block() {
    let mut f = Fixture::new();
    assert_eq!(f.register().unwrap_err().code(), Code::NotPermitted);
    assert_eq!(f.binding().file, None);
    f.admit();
    assert_eq!(f.restore().unwrap_err().code(), Code::NotPermitted);
    for (conversation, cwd, block, server) in [
        (OTHER_CONVERSATION, f.cwd.as_str(), BLOCK, SERVER),
        (CONVERSATION, f.project.as_str(), BLOCK, SERVER),
        (CONVERSATION, f.cwd.as_str(), OTHER_BLOCK, SERVER),
        (CONVERSATION, f.cwd.as_str(), BLOCK, NEXT_SERVER),
    ] {
        assert_eq!(
            f.store
                .register_omp(
                    ACTOR,
                    &f.run.id,
                    conversation,
                    &f.file,
                    cwd,
                    block,
                    server,
                    INSTANCE,
                    &f.socket
                )
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
    }
    let original_claim = f
        .store
        .read(None, |ctx| ctx.active_claim(&f.run.issue_id))
        .unwrap();
    let bound = f.register().unwrap();
    assert_eq!(
        f.store
            .read(None, |ctx| ctx.run_record(&f.run.id))
            .unwrap()
            .phase,
        "started"
    );
    assert_eq!(bound, f.register().unwrap());
    assert_eq!(bound.conversation, CONVERSATION);
    assert_eq!(bound.file.as_deref(), Some(f.file.as_str()));
    assert_eq!(bound.block.as_deref(), Some(BLOCK));
    assert_eq!(
        f.store
            .read(None, |ctx| ctx.active_claim(&f.run.issue_id))
            .unwrap(),
        original_claim
    );
}

#[test]
fn prepared_project_and_cwd_cannot_be_rebound_or_used_from_a_copied_database() {
    let mut f = Fixture::new();
    for (project, conversation, cwd) in [
        (f.cwd.as_str(), CONVERSATION, f.cwd.as_str()),
        (f.project.as_str(), OTHER_CONVERSATION, f.cwd.as_str()),
        (f.project.as_str(), CONVERSATION, f.project.as_str()),
    ] {
        assert_eq!(
            f.store
                .write(ACTOR, false, |ctx| {
                    ctx.prepare_omp(&f.run.id, project, conversation, cwd)
                })
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
    }
    f.admit();
    let copy = tempfile::tempdir().unwrap();
    let path = copy.path().join("trk.db");
    f.store.backup(&path).unwrap();
    let mut copied = Store::open(&path, f.store.opts.clone()).unwrap();
    assert_eq!(
        copied
            .register_omp(
                ACTOR,
                &f.run.id,
                CONVERSATION,
                &f.file,
                &f.cwd,
                BLOCK,
                SERVER,
                INSTANCE,
                &f.socket
            )
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
    assert_eq!(f.binding().instance, None);
}

#[test]
fn instance_fence_covers_actor_only_notes_creation_and_renewal() {
    let mut f = Fixture::new();
    f.admit();
    assert_eq!(
        f.store
            .write(ACTOR, false, |ctx| ctx.renew(&f.run.issue_id, None))
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
    f.register().unwrap();
    for instance in [None, Some(NEXT_INSTANCE)] {
        f.store.opts.omp_instance = instance.map(str::to_owned);
        assert_eq!(
            f.store
                .write(ACTOR, false, |ctx| {
                    ctx.note(&f.run.issue_id, "must not be saved", None)
                })
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
        assert_eq!(
            f.store
                .write(ACTOR, false, |ctx| ctx.create(NewIssue {
                    title: "must not be created".into(),
                    ..Default::default()
                }))
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
        assert_eq!(
            f.store
                .write(ACTOR, false, |ctx| { ctx.renew(&f.run.issue_id, None) })
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
    }
    f.enable(INSTANCE);
    f.store
        .write(ACTOR, false, |ctx| {
            ctx.note(&f.run.issue_id, "current instance", None)
        })
        .unwrap();
    f.store
        .write(ACTOR, false, |ctx| ctx.renew(&f.run.issue_id, None))
        .unwrap();
    let events = f
        .store
        .read(None, |ctx| ctx.events(&f.run.issue_id))
        .unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.payload["body"] == "current instance")
    );
    assert!(
        !events
            .iter()
            .any(|event| event.payload["body"] == "must not be saved")
    );
}

#[test]
fn trusted_restore_preserves_lineage_and_fences_the_previous_process() {
    let mut f = Fixture::new();
    f.admit();
    f.register().unwrap();
    let before = f
        .store
        .read(None, |ctx| ctx.active_claim(&f.run.issue_id))
        .unwrap();
    assert_eq!(
        f.store
            .register_omp(
                ACTOR,
                &f.run.id,
                CONVERSATION,
                &f.file,
                &f.cwd,
                BLOCK,
                NEXT_SERVER,
                NEXT_INSTANCE,
                &f.socket
            )
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
    let other_file = std::path::Path::new(&f.cwd).join("copied.jsonl");
    std::fs::copy(&f.file, &other_file).unwrap();
    for (conversation, file, cwd, block) in [
        (OTHER_CONVERSATION, f.file.as_str(), f.cwd.as_str(), BLOCK),
        (
            CONVERSATION,
            other_file.to_str().unwrap(),
            f.cwd.as_str(),
            BLOCK,
        ),
        (CONVERSATION, f.file.as_str(), f.project.as_str(), BLOCK),
        (CONVERSATION, f.file.as_str(), f.cwd.as_str(), OTHER_BLOCK),
    ] {
        assert_eq!(
            f.store
                .restore_omp(
                    ACTOR,
                    &f.run.id,
                    conversation,
                    file,
                    cwd,
                    block,
                    NEXT_SERVER,
                    NEXT_INSTANCE,
                    &f.socket
                )
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
    }
    let restored = f.restore().unwrap();
    assert_eq!(
        f.store
            .restore_omp(
                ACTOR,
                &f.run.id,
                CONVERSATION,
                &f.file,
                &f.cwd,
                BLOCK,
                SERVER,
                INSTANCE,
                &f.socket
            )
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
    assert_eq!(
        f.store
            .restore_omp(
                ACTOR,
                &f.run.id,
                CONVERSATION,
                &f.file,
                &f.cwd,
                BLOCK,
                NEXT_SERVER,
                NEXT_INSTANCE,
                "/different/control.sock"
            )
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
    assert_eq!(f.restore().unwrap(), restored);
    assert_eq!(restored.instance.as_deref(), Some(NEXT_INSTANCE));
    assert_eq!(restored.server_instance.as_deref(), Some(NEXT_SERVER));
    assert_eq!(
        f.store
            .read(None, |ctx| ctx.active_claim(&f.run.issue_id))
            .unwrap(),
        before
    );
    let run = f.store.read(None, |ctx| ctx.run_record(&f.run.id)).unwrap();
    assert_eq!(run.omp.as_ref(), Some(&restored));
    assert_eq!(
        f.store
            .read(None, |ctx| ctx.run_history(&f.run.issue_id))
            .unwrap()[0]
            .omp
            .as_ref(),
        Some(&restored)
    );
    assert_eq!(run.authority_generation, f.run.authority_generation);
    assert_eq!(run.rex.unwrap().instance_id, NEXT_SERVER);
    assert_eq!(
        f.store
            .read(None, |ctx| ctx.rex_binding())
            .unwrap()
            .unwrap()
            .instance_id,
        NEXT_SERVER
    );
    f.enable(INSTANCE);
    assert_eq!(
        f.store
            .write(ACTOR, false, |ctx| ctx.renew(&f.run.issue_id, None))
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
    f.enable(NEXT_INSTANCE);
    f.store
        .write(ACTOR, false, |ctx| ctx.renew(&f.run.issue_id, None))
        .unwrap();
}

#[test]
fn waiting_callback_and_restore_never_renew_or_restore_the_released_claim() {
    let mut f = Fixture::new();
    f.admit();
    f.register().unwrap();
    f.enable(INSTANCE);
    f.store
        .write(ACTOR, false, |ctx| {
            ctx.wait(
                &f.run.issue_id,
                WaitOpts {
                    reason: Some("human decision".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let previous = f
        .store
        .read(None, |ctx| ctx.session_claim(&f.run.issue_id))
        .unwrap()
        .unwrap();
    f.store.opts.now = Some("2026-12-02T00:00:00Z".parse().unwrap());
    f.register().unwrap();
    f.store.opts.omp_instance = None;
    f.restore().unwrap();
    f.enable(NEXT_INSTANCE);
    f.store
        .write(ACTOR, false, |ctx| {
            ctx.note(&f.run.issue_id, "still waiting", None)
        })
        .unwrap();
    assert_eq!(
        f.store
            .read(None, |ctx| ctx.session_claim(&f.run.issue_id))
            .unwrap(),
        Some(previous.clone())
    );
    assert!(
        f.store
            .read(None, |ctx| ctx.active_claim(&f.run.issue_id))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        f.store
            .read(None, |ctx| ctx.issue(&f.run.issue_id))
            .unwrap()
            .state,
        State::Waiting
    );
    let claim = f
        .store
        .write(ACTOR, false, |ctx| {
            ctx.resume_chat(&f.run.issue_id, "Use the original conversation")
        })
        .unwrap();
    assert_eq!(claim.run_id.as_deref(), Some(f.run.id.as_str()));
    assert_eq!(
        claim.authority_generation,
        previous.authority_generation.map(|value| value + 1)
    );
    assert_eq!(f.binding().instance.as_deref(), Some(NEXT_INSTANCE));
    f.store.opts.run_authority = Some(RunAuthority {
        run_id: f.run.id.clone(),
        generation: previous.authority_generation,
    });
    assert_eq!(
        f.store
            .write(ACTOR, false, |ctx| ctx.renew(&f.run.issue_id, None))
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
}

#[test]
fn ended_and_superseded_runs_cannot_register_restore_or_write() {
    for registered in [false, true] {
        let mut f = Fixture::new();
        f.admit();
        if registered {
            f.register().unwrap();
        }
        f.store
            .write(HUMAN, false, |ctx| {
                ctx.release_claim(&f.run.issue_id, true, None)?;
                ctx.claim(&f.run.issue_id, ClaimOpts::default())
            })
            .unwrap();
        assert_eq!(f.register().unwrap_err().code(), Code::NotPermitted);
        assert_eq!(f.restore().unwrap_err().code(), Code::NotPermitted);
        if registered {
            f.enable(INSTANCE);
            assert_eq!(
                f.store
                    .write(ACTOR, false, |ctx| ctx.create(NewIssue {
                        title: "stale followup".into(),
                        ..Default::default()
                    }))
                    .unwrap_err()
                    .code(),
                Code::NotPermitted
            );
        }
        assert_eq!(
            f.store
                .read(None, |ctx| ctx.active_claim(&f.run.issue_id))
                .unwrap()
                .unwrap()
                .actor,
            HUMAN
        );
    }
}

#[test]
fn wrong_actor_run_and_generation_cannot_register() {
    let mut f = Fixture::new();
    f.admit();
    assert_eq!(
        f.store
            .register_omp(
                HUMAN,
                &f.run.id,
                CONVERSATION,
                &f.file,
                &f.cwd,
                BLOCK,
                SERVER,
                INSTANCE,
                &f.socket
            )
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
    for authority in [
        RunAuthority {
            run_id: "another-run".into(),
            generation: None,
        },
        RunAuthority {
            run_id: f.run.id.clone(),
            generation: Some(9),
        },
    ] {
        f.store.opts.run_authority = Some(authority);
        assert_eq!(f.register().unwrap_err().code(), Code::NotPermitted);
    }
    assert_eq!(f.binding().instance, None);
}

#[test]
fn ordinary_manual_actors_are_not_subject_to_omp_instance_authority() {
    let mut f = Fixture::new();
    f.admit();
    f.register().unwrap();
    for actor in [HUMAN, "agent:omp:manual", "agent:codex:manual"] {
        let issue = f
            .store
            .write(actor, false, |ctx| {
                ctx.create(NewIssue {
                    title: "ordinary manual work".into(),
                    ..Default::default()
                })
            })
            .unwrap();
        f.store
            .write(actor, false, |ctx| {
                ctx.claim(&issue, ClaimOpts::default())?;
                ctx.renew(&issue, None)?;
                ctx.note(&issue, "manual actor remains independent", None)?;
                ctx.close(&issue, "done", None, false)
            })
            .unwrap();
        assert_eq!(
            f.store.read(None, |ctx| ctx.issue(&issue)).unwrap().state,
            State::Closed
        );
    }
}

#[test]
fn unsupported_harness_cannot_prepare_an_omp_binding() {
    let mut f = Fixture::new();
    let actor = "agent:codex:unsupported";
    let issue = f
        .store
        .write(HUMAN, false, |ctx| {
            ctx.create(NewIssue {
                title: "Another harness".into(),
                ..Default::default()
            })
        })
        .unwrap();
    let run = f
        .store
        .write(actor, false, |ctx| {
            let claim = ctx.claim(&issue, ClaimOpts::default())?;
            ctx.prepare_run(claim.id, RunOpts::default())
        })
        .unwrap();
    assert_eq!(
        f.store
            .write(actor, false, |ctx| {
                ctx.prepare_omp(&run.id, &f.project, CONVERSATION, &f.cwd)
            })
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
}

#[test]
fn migration_preserves_existing_rex_run_without_inventing_harness_authority() {
    let mut f = Fixture::new();
    f.admit();
    let mut run = f.store.read(None, |ctx| ctx.run_record(&f.run.id)).unwrap();
    run.omp = None;
    let claim = f
        .store
        .read(None, |ctx| ctx.active_claim(&f.run.issue_id))
        .unwrap();
    f.store
        .conn()
        .execute_batch(
            "DROP TRIGGER run_inbox_claim_end;
             DROP TRIGGER run_inbox_generation;
             DROP TRIGGER run_inbox_replacement;
             DROP TABLE run_inbox;
             DROP TABLE run_host;
             DROP TABLE run_host_preparation;
             DROP TRIGGER run_session_end;
             DROP TRIGGER run_session_replacement;
             DROP TRIGGER run_session_issue_end;
             DROP TABLE run_session;
             DROP TABLE omp_instance; DROP TABLE omp_run; PRAGMA user_version = 21;",
        )
        .unwrap();
    let opts = f.store.opts.clone();
    drop(f.store);
    let store = Store::open(&std::path::Path::new(&f.project).join("trk.db"), opts).unwrap();
    assert_eq!(
        store.read(None, |ctx| ctx.omp_binding(&f.run.id)).unwrap(),
        None
    );
    assert_eq!(
        store.read(None, |ctx| ctx.run_record(&f.run.id)).unwrap(),
        run
    );
    assert_eq!(
        store
            .read(None, |ctx| ctx.active_claim(&f.run.issue_id))
            .unwrap(),
        claim
    );
}

#[test]
fn expired_claims_cannot_register_restore_or_write_even_when_launch_is_pending() {
    for registered in [false, true] {
        let mut f = Fixture::new();
        f.admit();
        if registered {
            f.register().unwrap();
            f.enable(INSTANCE);
        }
        let before = f.store.read(None, |ctx| ctx.run_record(&f.run.id)).unwrap();
        let claim = f
            .store
            .read(None, |ctx| ctx.active_claim(&f.run.issue_id))
            .unwrap();
        f.store.opts.now = Some("2026-12-02T00:00:00Z".parse().unwrap());
        assert_eq!(f.register().unwrap_err().code(), Code::NotPermitted);
        f.store.opts.omp_instance = None;
        assert_eq!(f.restore().unwrap_err().code(), Code::NotPermitted);
        f.enable(INSTANCE);
        assert_eq!(
            f.store
                .write(ACTOR, false, |ctx| {
                    ctx.note(&f.run.issue_id, "expired authority", None)
                })
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
        assert_eq!(
            f.store
                .write(ACTOR, false, |ctx| ctx.renew(&f.run.issue_id, None))
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
        assert_eq!(
            f.store.read(None, |ctx| ctx.run_record(&f.run.id)).unwrap(),
            before
        );
        assert_eq!(
            f.store
                .read(None, |ctx| ctx.active_claim(&f.run.issue_id))
                .unwrap(),
            claim
        );
    }
}

#[test]
fn registered_instance_cannot_write_to_a_copied_project_database() {
    let mut f = Fixture::new();
    f.admit();
    f.register().unwrap();
    f.enable(INSTANCE);
    let copy = tempfile::tempdir().unwrap();
    let path = copy.path().join("trk.db");
    f.store.backup(&path).unwrap();
    let mut copied = Store::open(&path, f.store.opts.clone()).unwrap();
    let events = copied
        .read(None, |ctx| ctx.events(&f.run.issue_id))
        .unwrap();
    assert_eq!(
        copied
            .write(ACTOR, false, |ctx| {
                ctx.note(&f.run.issue_id, "wrong project", None)
            })
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
    assert_eq!(
        copied
            .write(ACTOR, false, |ctx| ctx.renew(&f.run.issue_id, None))
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
    assert_eq!(
        copied
            .read(None, |ctx| ctx.events(&f.run.issue_id))
            .unwrap(),
        events
    );
}

#[test]
fn registered_instance_cannot_fall_back_to_an_unrelated_actor() {
    let mut f = Fixture::new();
    f.admit();
    f.register().unwrap();
    f.enable(INSTANCE);
    for actor in [HUMAN, "agent:omp:unrelated", "agent:codex:unrelated"] {
        assert_eq!(
            f.store
                .write(actor, false, |ctx| ctx.create(NewIssue {
                    title: "wrong actor".into(),
                    ..Default::default()
                }))
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
    }
}

#[test]
fn pending_instance_does_not_authorize_issue_maintenance_or_handoff() {
    let mut f = Fixture::new();
    f.admit();
    for instance in [None, Some(INSTANCE)] {
        f.store.opts.omp_instance = instance.map(str::to_owned);
        assert_eq!(
            f.store
                .write(ACTOR, false, |ctx| {
                    ctx.note(&f.run.issue_id, "unregistered process", None)
                })
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
        assert_eq!(
            f.store
                .write(ACTOR, false, |ctx| ctx.create(NewIssue {
                    title: "unregistered followup".into(),
                    ..Default::default()
                }))
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
        assert_eq!(
            f.store
                .write(ACTOR, false, |ctx| ctx.wait(
                    &f.run.issue_id,
                    WaitOpts {
                        reason: Some("unregistered handoff".into()),
                        ..Default::default()
                    }
                ))
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
    }
    assert_eq!(
        f.store
            .read(None, |ctx| ctx.issue(&f.run.issue_id))
            .unwrap()
            .state,
        State::Claimed
    );
}

#[test]
fn new_process_on_the_same_rex_server_is_not_a_native_restore() {
    let mut f = Fixture::new();
    f.admit();
    let original = f.register().unwrap();
    assert_eq!(
        f.store
            .restore_omp(
                ACTOR,
                &f.run.id,
                CONVERSATION,
                &f.file,
                &f.cwd,
                BLOCK,
                SERVER,
                NEXT_INSTANCE,
                &f.socket
            )
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
    assert_eq!(f.binding(), original);
    f.restore().unwrap();
}

#[test]
fn late_rex_receipt_records_launch_without_lending_instance_or_claim_authority() {
    let mut f = Fixture::new();
    f.admit();
    f.register().unwrap();
    f.enable(INSTANCE);
    f.store
        .write(ACTOR, false, |ctx| {
            ctx.close(&f.run.issue_id, "done", None, false)
        })
        .unwrap();
    f.store.opts.omp_instance = None;
    let claim = f
        .store
        .read(None, |ctx| ctx.latest_claim(&f.run.issue_id))
        .unwrap();
    f.store
        .omp_launch(
            ACTOR,
            &f.run.id,
            OmpLaunch::RecordRexReply {
                window_id: "window:3b3486ab-69bd-4cdd-b070-ccf235c42f09",
                block_id: BLOCK,
            },
        )
        .unwrap();
    let run = f.store.read(None, |ctx| ctx.run_record(&f.run.id)).unwrap();
    assert_eq!(
        run.rex.unwrap().window_id.as_deref(),
        Some("window:3b3486ab-69bd-4cdd-b070-ccf235c42f09")
    );
    assert_eq!(run.phase, "ended");
    assert_eq!(
        f.store
            .read(None, |ctx| ctx.latest_claim(&f.run.issue_id))
            .unwrap(),
        claim
    );
    assert_eq!(
        f.store
            .write(ACTOR, false, |ctx| ctx.renew(&f.run.issue_id, None))
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
}

#[test]
fn bootstrap_failure_cannot_release_an_admitted_or_registered_harness() {
    for stage in 0..3 {
        let mut f = Fixture::new();
        if stage > 0 {
            f.admit();
        }
        if stage > 1 {
            f.register().unwrap();
        }
        let original = f
            .store
            .read(None, |ctx| ctx.active_claim(&f.run.issue_id))
            .unwrap();
        assert_eq!(
            f.store
                .omp_launch(
                    ACTOR,
                    &f.run.id,
                    OmpLaunch::Failed {
                        message: "stale bootstrap error",
                        generation: f.run.authority_generation + 1,
                        not_launched: true,
                    },
                )
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
        assert_eq!(
            f.store
                .omp_launch(
                    ACTOR,
                    &f.run.id,
                    OmpLaunch::Failed {
                        message: "bootstrap error",
                        generation: f.run.authority_generation,
                        not_launched: true,
                    },
                )
                .unwrap(),
            stage == 0
        );
        let claim = f
            .store
            .read(None, |ctx| ctx.active_claim(&f.run.issue_id))
            .unwrap();
        if stage == 0 {
            assert!(claim.is_none());
            assert_eq!(
                f.store
                    .read(None, |ctx| ctx.issue(&f.run.issue_id))
                    .unwrap()
                    .state,
                State::Open
            );
        } else {
            assert_eq!(claim, original);
        }
    }
}

#[test]
fn inherited_omp_run_cannot_fall_back_to_a_different_actor_without_an_instance() {
    let mut f = Fixture::new();
    f.admit();
    f.register().unwrap();
    f.store.opts.run_authority = Some(RunAuthority {
        run_id: f.run.id.clone(),
        generation: None,
    });
    for actor in [HUMAN, "agent:omp:unrelated"] {
        assert_eq!(
            f.store
                .write(actor, false, |ctx| ctx.create(NewIssue {
                    title: "missing managed actor".into(),
                    ..Default::default()
                }))
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
    }
}

#[test]
fn read_only_preflight_rejects_expired_stale_and_missing_actor_authority() {
    let mut f = Fixture::new();
    f.admit();
    f.register().unwrap();
    let path = std::path::Path::new(&f.project).join("trk.db");
    let mut observer = Store::open_read_only(&path, f.store.opts.clone()).unwrap();
    observer
        .read(Some(ACTOR), |ctx| {
            ctx.verify_omp_authority(&f.run.id, INSTANCE)
        })
        .unwrap();
    for actor in [None, Some(HUMAN)] {
        assert_eq!(
            observer
                .read(actor, |ctx| ctx.verify_omp_authority(&f.run.id, INSTANCE))
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
    }
    f.restore().unwrap();
    assert_eq!(
        observer
            .read(Some(ACTOR), |ctx| {
                ctx.verify_omp_authority(&f.run.id, INSTANCE)
            })
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
    observer
        .read(Some(ACTOR), |ctx| {
            ctx.verify_omp_authority(&f.run.id, NEXT_INSTANCE)
        })
        .unwrap();
    observer.opts.now = Some("2026-12-02T00:00:00Z".parse().unwrap());
    assert_eq!(
        observer
            .read(Some(ACTOR), |ctx| {
                ctx.verify_omp_authority(&f.run.id, NEXT_INSTANCE)
            })
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
    f.enable(NEXT_INSTANCE);
    f.store
        .write(ACTOR, false, |ctx| {
            ctx.wait(
                &f.run.issue_id,
                WaitOpts {
                    reason: Some("human reply".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    observer
        .read(Some(ACTOR), |ctx| {
            ctx.verify_omp_authority(&f.run.id, NEXT_INSTANCE)
        })
        .unwrap();
    f.store.opts.omp_instance = None;
    f.store
        .write(HUMAN, false, |ctx| {
            ctx.close(&f.run.issue_id, "done", None, false)
        })
        .unwrap();
    assert_eq!(
        observer
            .read(Some(ACTOR), |ctx| {
                ctx.verify_omp_authority(&f.run.id, NEXT_INSTANCE)
            })
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
}
