#![allow(
    clippy::unwrap_used,
    reason = "Test helpers require successful fixture setup and inspection"
)]

use std::path::Path;
use std::sync::Barrier;

use trk_core::ops::{ClaimOpts, NewIssue};
use trk_core::rex::RexTarget;
use trk_core::run::{RunAuthority, RunOpts, RunRecord};
use trk_core::view::With;
use trk_core::{Code, Ctx, Result, State, Store, StoreOpts};

const HUMAN: &str = "human:rex@example.com";
const OWNER: &str = "agent:omp:rex-owner";
const OTHER: &str = "agent:omp:rex-other";
const ENDPOINT: &str = "http://127.0.0.1:4780";
const HOST: &str = "local-host-id";
const INSTANCE: &str = "rex-instance-id";
const SESSION: &str = "session:13f868a6-c07d-46c5-a9be-52b797230111";
const SECOND_SESSION: &str = "session:13f868a6-c07d-46c5-a9be-52b797230112";
const WINDOW: &str = "window:13f868a6-c07d-46c5-a9be-52b797230121";
const SECOND_WINDOW: &str = "window:13f868a6-c07d-46c5-a9be-52b797230122";
const BLOCK: &str = "block:13f868a6-c07d-46c5-a9be-52b797230131";
const SECOND_BLOCK: &str = "block:13f868a6-c07d-46c5-a9be-52b797230132";
const CWD: &str = "/worktrees/rex issue";

fn setup() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some("2026-12-01T00:00:00Z".parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    (dir, store)
}

fn launch(store: &mut Store, actor: &str, worker: bool) -> RunRecord {
    let issue = store
        .write(HUMAN, false, |ctx| {
            ctx.create(NewIssue {
                title: "Rex admission".into(),
                ..Default::default()
            })
        })
        .unwrap();
    store
        .write(actor, false, |ctx| {
            let opts = ClaimOpts {
                agent: Some("implementer".into()),
                // Driver identity is not necessarily the launcher's profile name.
                launcher: Some("custom-local".into()),
                terminal: None,
                ..Default::default()
            };
            let claim = if worker {
                ctx.reserve_worker("bugs", 1, &issue, opts)?.unwrap();
                ctx.active_claim(&issue)?.unwrap()
            } else {
                ctx.claim(&issue, opts)?
            };
            let run = ctx.prepare_run(claim.id, RunOpts::default())?;
            if worker {
                let attempt = ctx.worker_attempts("bugs")?.remove(0);
                ctx.worker_phase(&attempt.id, "launching")?;
            } else {
                ctx.run_phase(&run.id, "launching")?;
            }
            ctx.run_record(&run.id)
        })
        .unwrap()
}

fn target(session_id: &str) -> RexTarget {
    RexTarget {
        endpoint: ENDPOINT.into(),
        host_id: HOST.into(),
        instance_id: INSTANCE.into(),
        session_id: session_id.into(),
    }
}

fn prepare(store: &mut Store, run: &RunRecord) -> RexTarget {
    let target = target(SESSION);
    store
        .write(&run.actor, false, |ctx| {
            assert!(ctx.rex_prepare(&run.id, &target, CWD)?);
            Ok(())
        })
        .unwrap();
    target
}

fn race<T: Send>(
    path: &Path,
    opts: StoreOpts,
    actors: [&str; 2],
    action: impl Fn(usize, &Ctx<'_>) -> Result<T> + Sync,
) -> [Result<T>; 2] {
    let mut first = Store::open(path, opts.clone()).unwrap();
    let mut second = Store::open(path, opts).unwrap();
    let barrier = Barrier::new(2);
    std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            barrier.wait();
            first.write(actors[0], false, |ctx| action(0, ctx))
        });
        let second = scope.spawn(|| {
            barrier.wait();
            second.write(actors[1], false, |ctx| action(1, ctx))
        });
        [first.join().unwrap(), second.join().unwrap()]
    })
}

#[test]
fn separate_runs_pin_independent_targets_despite_a_legacy_project_binding() {
    let (_dir, mut store) = setup();
    let first = launch(&mut store, OWNER, false);
    prepare(&mut store, &first);
    store
        .conn()
        .execute(
            "INSERT INTO rex_binding (id, endpoint, host_id, instance_id, owner_run, session_id)
             VALUES (1, ?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![ENDPOINT, HOST, INSTANCE, first.id, SESSION],
        )
        .unwrap();
    store
        .write(OWNER, false, |ctx| {
            ctx.release_claim(&first.issue_id, false, None)
        })
        .unwrap();
    let second = launch(&mut store, OTHER, false);
    let target = RexTarget {
        endpoint: "unix:///another/rex.sock".into(),
        host_id: "another-host".into(),
        instance_id: "another-instance".into(),
        session_id: SECOND_SESSION.into(),
    };
    store
        .write(OTHER, false, |ctx| {
            assert!(ctx.rex_prepare(&second.id, &target, "/another/worktree")?);
            Ok(())
        })
        .unwrap();
    let original = store
        .read(None, |ctx| ctx.rex_run(&first.id))
        .unwrap()
        .unwrap();
    assert_eq!(original.endpoint, ENDPOINT);
    assert_eq!(original.host_id, HOST);
    assert_eq!(original.instance_id, INSTANCE);
    assert_eq!(original.session_id, SESSION);
    let saved = store
        .read(None, |ctx| ctx.rex_run(&second.id))
        .unwrap()
        .unwrap();
    assert_eq!(saved.endpoint, target.endpoint);
    assert_eq!(saved.host_id, target.host_id);
    assert_eq!(saved.instance_id, target.instance_id);
    assert_eq!(saved.session_id, SECOND_SESSION);
    assert_eq!(saved.cwd, "/another/worktree");
}

#[test]
fn concurrent_runs_prepare_independent_sessions() {
    let (dir, mut store) = setup();
    let runs = [
        launch(&mut store, OWNER, false),
        launch(&mut store, OTHER, false),
    ];
    let targets = [target(SESSION), target(SECOND_SESSION)];
    let inserted = race(
        &dir.path().join("trk.db"),
        store.opts.clone(),
        [OWNER, OTHER],
        |index, ctx| ctx.rex_prepare(&runs[index].id, &targets[index], CWD),
    )
    .map(std::result::Result::unwrap);
    assert_eq!(inserted, [true, true]);
    for (run, target) in runs.iter().zip(&targets) {
        let saved = store
            .read(None, |ctx| ctx.rex_run(&run.id))
            .unwrap()
            .unwrap();
        assert_eq!(saved.session_id, target.session_id);
    }
}

#[test]
fn prepare_authorizes_only_one_window_request() {
    let (dir, mut store) = setup();
    let run = launch(&mut store, OWNER, false);
    let target = target(SESSION);
    let inserted = race(
        &dir.path().join("trk.db"),
        store.opts.clone(),
        [OWNER, OWNER],
        |_, ctx| ctx.rex_prepare(&run.id, &target, CWD),
    )
    .map(std::result::Result::unwrap);
    assert_ne!(inserted[0], inserted[1]);
    assert!(
        !store
            .write(OWNER, false, |ctx| ctx.rex_prepare(&run.id, &target, CWD))
            .unwrap()
    );
    let saved = store
        .read(None, |ctx| ctx.rex_run(&run.id))
        .unwrap()
        .unwrap();
    assert_eq!(saved.endpoint, ENDPOINT);
    assert_eq!(saved.host_id, HOST);
    assert_eq!(saved.instance_id, INSTANCE);
    assert_eq!(saved.session_id, SESSION);
    assert_eq!(saved.cwd, CWD);
    assert_eq!(saved.block_id, None);
    assert_eq!(saved.window_id, None);
    assert!(!saved.registered);
}

#[test]
fn prepare_rejects_changes_to_the_run_target() {
    let (_dir, mut store) = setup();
    let run = launch(&mut store, OWNER, false);
    let target = prepare(&mut store, &run);
    let original = store.read(None, |ctx| ctx.rex_run(&run.id)).unwrap();
    for (endpoint, host, instance, session, cwd) in [
        ("http://localhost:4780", HOST, INSTANCE, SESSION, CWD),
        (ENDPOINT, "another-host", INSTANCE, SESSION, CWD),
        (ENDPOINT, HOST, "another-instance", SESSION, CWD),
        (ENDPOINT, HOST, INSTANCE, SECOND_SESSION, CWD),
        (ENDPOINT, HOST, INSTANCE, SESSION, "/elsewhere"),
    ] {
        let changed = RexTarget {
            endpoint: endpoint.into(),
            host_id: host.into(),
            instance_id: instance.into(),
            session_id: session.into(),
        };
        assert_eq!(
            store
                .write(OWNER, false, |ctx| ctx.rex_prepare(&run.id, &changed, cwd))
                .unwrap_err()
                .code(),
            Code::InvalidState
        );
    }
    assert_eq!(
        store.read(None, |ctx| ctx.rex_run(&run.id)).unwrap(),
        original
    );
    assert!(
        !store
            .write(OWNER, false, |ctx| ctx.rex_prepare(&run.id, &target, CWD))
            .unwrap()
    );
}

#[test]
fn prepare_rejects_blank_target_fields_and_cwd_without_consuming_admission() {
    let (_dir, mut store) = setup();
    let run = launch(&mut store, OWNER, false);
    for blank in ["", " \t\n"] {
        for (endpoint, host, instance, cwd) in [
            (blank, HOST, INSTANCE, CWD),
            (ENDPOINT, blank, INSTANCE, CWD),
            (ENDPOINT, HOST, blank, CWD),
            (ENDPOINT, HOST, INSTANCE, blank),
        ] {
            let target = RexTarget {
                endpoint: endpoint.into(),
                host_id: host.into(),
                instance_id: instance.into(),
                ..target(SESSION)
            };
            assert_eq!(
                store
                    .write(OWNER, false, |ctx| ctx.rex_prepare(&run.id, &target, cwd))
                    .unwrap_err()
                    .code(),
                Code::BadArgs
            );
        }
    }
    prepare(&mut store, &run);
}

#[test]
fn prepare_requires_a_full_canonical_session_id_without_consuming_admission() {
    let (_dir, mut store) = setup();
    let run = launch(&mut store, OWNER, false);
    for invalid in [
        "",
        " \t\n",
        "Rex session",
        "session:13f868a6",
        "13f868a6-c07d-46c5-a9be-52b797230111",
        "session:13f868a6c07d46c5a9be52b797230111",
        "session:{13f868a6-c07d-46c5-a9be-52b797230111}",
        "session:13F868A6-C07D-46C5-A9BE-52B797230111",
        " session:13f868a6-c07d-46c5-a9be-52b797230111",
        "session:13f868a6-c07d-46c5-a9be-52b797230111 ",
        BLOCK,
    ] {
        assert_eq!(
            store
                .write(OWNER, false, |ctx| ctx.rex_prepare(
                    &run.id,
                    &target(invalid),
                    CWD
                ))
                .unwrap_err()
                .code(),
            Code::BadArgs
        );
    }
    prepare(&mut store, &run);
}

#[test]
fn prepare_requires_a_launching_run_without_a_terminal_binding() {
    for started in [false, true] {
        let (_dir, mut store) = setup();
        let run = launch(&mut store, OWNER, false);
        store
            .write(OWNER, false, |ctx| {
                if started {
                    ctx.run_phase(&run.id, "started")?;
                    Ok(())
                } else {
                    ctx.bind_terminal(&run.issue_id, BLOCK)
                }
            })
            .unwrap();
        assert_eq!(
            store
                .write(OWNER, false, |ctx| ctx.rex_prepare(
                    &run.id,
                    &target(SESSION),
                    CWD
                ))
                .unwrap_err()
                .code(),
            Code::InvalidState
        );
        assert!(
            store
                .read(None, |ctx| ctx.rex_run(&run.id))
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn concurrent_registration_admits_one_process_even_for_the_same_block() {
    for different_blocks in [false, true] {
        let (dir, mut store) = setup();
        let run = launch(&mut store, OWNER, false);
        prepare(&mut store, &run);
        let blocks = [
            BLOCK,
            if different_blocks {
                SECOND_BLOCK
            } else {
                BLOCK
            },
        ];
        let admitted = race(
            &dir.path().join("trk.db"),
            store.opts.clone(),
            [OWNER, OWNER],
            |index, ctx| ctx.rex_register(&run.id, blocks[index]),
        )
        .map(|result| result.is_ok());
        assert_ne!(admitted[0], admitted[1]);
        let winner = blocks[usize::from(admitted[1])];
        let stored = store.read(None, |ctx| ctx.run_record(&run.id)).unwrap();
        let claim = store
            .read(None, |ctx| ctx.active_claim(&run.issue_id))
            .unwrap()
            .unwrap();
        assert_eq!(stored.phase, "launching");
        assert_eq!(stored.terminal.as_deref(), Some(winner));
        assert_eq!(claim.terminal.as_deref(), Some(winner));
        assert!(stored.rex.as_ref().unwrap().registered);
        assert_eq!(stored.rex.unwrap().block_id.as_deref(), Some(winner));
        assert!(
            store
                .write(OWNER, false, |ctx| ctx.rex_register(&run.id, winner))
                .is_err()
        );
    }
}

#[test]
fn registration_requires_a_full_canonical_block_id() {
    let (_dir, mut store) = setup();
    let run = launch(&mut store, OWNER, false);
    prepare(&mut store, &run);
    for invalid in [
        "Rex admission",
        "block:13f868a6",
        "13f868a6-c07d-46c5-a9be-52b797230131",
        "block:13f868a6c07d46c5a9be52b797230131",
        "block:{13f868a6-c07d-46c5-a9be-52b797230131}",
        "block:13F868A6-C07D-46C5-A9BE-52B797230131",
        WINDOW,
    ] {
        assert_eq!(
            store
                .write(OWNER, false, |ctx| ctx.rex_register(&run.id, invalid))
                .unwrap_err()
                .code(),
            Code::BadArgs
        );
    }
    let saved = store.read(None, |ctx| ctx.run_record(&run.id)).unwrap();
    assert!(!saved.rex.unwrap().registered);
    assert!(saved.terminal.is_none());
    assert!(
        store
            .write(OWNER, false, |ctx| ctx.rex_started(&run.id))
            .is_err()
    );
}

#[test]
fn reply_pins_the_expected_block_and_never_clobbers_a_registered_winner() {
    for reply_first in [false, true] {
        let (_dir, mut store) = setup();
        let run = launch(&mut store, OWNER, false);
        prepare(&mut store, &run);
        if reply_first {
            store
                .write(OWNER, false, |ctx| {
                    ctx.rex_record_reply(&run.id, WINDOW, BLOCK)
                })
                .unwrap();
            assert!(
                store
                    .write(OWNER, false, |ctx| ctx.rex_register(&run.id, SECOND_BLOCK))
                    .is_err()
            );
        }
        store
            .write(OWNER, false, |ctx| ctx.rex_register(&run.id, BLOCK))
            .unwrap();
        store
            .write(OWNER, false, |ctx| {
                ctx.rex_record_reply(&run.id, SECOND_WINDOW, SECOND_BLOCK)
            })
            .unwrap();
        let registered = store
            .read(None, |ctx| ctx.rex_run(&run.id))
            .unwrap()
            .unwrap();
        assert_eq!(registered.block_id.as_deref(), Some(BLOCK));
        assert_eq!(
            registered.window_id.as_deref(),
            reply_first.then_some(WINDOW)
        );
        store
            .write(OWNER, false, |ctx| {
                ctx.rex_record_reply(&run.id, WINDOW, BLOCK)
            })
            .unwrap();
        store
            .write(OWNER, false, |ctx| {
                ctx.rex_record_reply(&run.id, SECOND_WINDOW, BLOCK)
            })
            .unwrap();
        let saved = store
            .read(None, |ctx| ctx.rex_run(&run.id))
            .unwrap()
            .unwrap();
        assert_eq!(saved.block_id.as_deref(), Some(BLOCK));
        assert_eq!(saved.window_id.as_deref(), Some(WINDOW));
        assert!(saved.registered);
    }
}

#[test]
fn preparation_registration_and_spawn_confirmation_fence_actor_run_and_generation() {
    let (_dir, mut store) = setup();
    let run = launch(&mut store, OWNER, false);
    let target = prepare(&mut store, &run);
    assert_eq!(
        store
            .write(OTHER, false, |ctx| ctx.rex_prepare(&run.id, &target, CWD))
            .unwrap_err()
            .code(),
        Code::NotClaimant
    );
    assert_eq!(
        store
            .write(OTHER, false, |ctx| ctx.rex_register(&run.id, BLOCK))
            .unwrap_err()
            .code(),
        Code::NotClaimant
    );
    for authority in [
        RunAuthority {
            run_id: "another-run".to_owned().try_into().unwrap(),
            generation: None,
        },
        RunAuthority {
            run_id: run.id.clone(),
            generation: Some((run.authority_generation.get() + 1).try_into().unwrap()),
        },
    ] {
        store.opts.run_authority = Some(authority);
        assert_eq!(
            store
                .write(OWNER, false, |ctx| ctx.rex_register(&run.id, BLOCK))
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
        assert_eq!(
            store
                .write(OWNER, false, |ctx| ctx.rex_prepare(&run.id, &target, CWD))
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
    }
    store.opts.run_authority = Some(RunAuthority {
        run_id: run.id.clone(),
        generation: Some(run.authority_generation),
    });
    store
        .write(OWNER, false, |ctx| ctx.rex_register(&run.id, BLOCK))
        .unwrap();
    assert!(
        store
            .write(OTHER, false, |ctx| ctx.rex_started(&run.id))
            .is_err()
    );
    store.opts.run_authority.as_mut().unwrap().generation =
        Some((run.authority_generation.get() + 1).try_into().unwrap());
    assert!(
        store
            .write(OWNER, false, |ctx| ctx.rex_started(&run.id))
            .is_err()
    );
    assert_eq!(
        store
            .read(None, |ctx| ctx.run_record(&run.id))
            .unwrap()
            .phase,
        "launching"
    );
    store.opts.run_authority.as_mut().unwrap().generation = None;
    store
        .write(OWNER, false, |ctx| ctx.rex_started(&run.id))
        .unwrap();
    assert_eq!(
        store
            .read(None, |ctx| ctx.run_record(&run.id))
            .unwrap()
            .phase,
        "started"
    );
}

#[test]
fn an_ended_run_cannot_prepare_or_register_against_its_replacement_claim() {
    let (_dir, mut store) = setup();
    let run = launch(&mut store, OWNER, false);
    let target = prepare(&mut store, &run);
    let replacement = store
        .write(OTHER, false, |ctx| {
            ctx.claim(
                &run.issue_id,
                ClaimOpts {
                    force: true,
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert!(
        store
            .write(OWNER, false, |ctx| ctx.rex_prepare(&run.id, &target, CWD))
            .is_err()
    );
    assert!(
        store
            .write(OWNER, false, |ctx| ctx.rex_register(&run.id, BLOCK))
            .is_err()
    );
    assert_eq!(
        store
            .read(None, |ctx| ctx.active_claim(&run.issue_id))
            .unwrap()
            .unwrap(),
        replacement
    );
    let saved = store.read(None, |ctx| ctx.run_record(&run.id)).unwrap();
    assert!(saved.ended_at.is_some());
    assert!(!saved.rex.unwrap().registered);
}

#[test]
fn manual_pending_launches_survive_expiry_and_reap_before_and_after_registration() {
    // Before admission there is no rex_run row yet. Registered without a spawned
    // child is still uncertain, so neither case permits a replacement.
    for stage in 0..3 {
        let (_dir, mut store) = setup();
        let run = launch(&mut store, OWNER, false);
        if stage > 0 {
            prepare(&mut store, &run);
        }
        if stage == 2 {
            store
                .write(OWNER, false, |ctx| ctx.rex_register(&run.id, BLOCK))
                .unwrap();
        }
        store.opts.now = Some("2026-12-02T00:00:00Z".parse().unwrap());
        store.write(HUMAN, false, |_| Ok(())).unwrap();
        assert!(
            !store
                .write(HUMAN, false, |ctx| ctx
                    .reap(&run.issue_id, "No child observed"))
                .unwrap()
        );
        let claim = store
            .read(None, |ctx| ctx.active_claim(&run.issue_id))
            .unwrap()
            .unwrap();
        assert_eq!(claim.actor, OWNER);
        assert_eq!(claim.run_id.as_deref(), Some(run.id.as_str()));
        assert_eq!(
            store
                .read(None, |ctx| ctx.run_record(&run.id))
                .unwrap()
                .phase,
            "launching"
        );
        if stage == 2 {
            store
                .write(OWNER, false, |ctx| ctx.rex_started(&run.id))
                .unwrap();
            store.write(HUMAN, false, |_| Ok(())).unwrap();
            assert!(
                store
                    .read(None, |ctx| ctx.active_claim(&run.issue_id))
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                store
                    .read(None, |ctx| ctx.issue(&run.issue_id))
                    .unwrap()
                    .state,
                State::Open
            );
        }
    }
}

#[test]
fn registered_worker_keeps_capacity_until_spawn_confirmation_restores_expiry() {
    let (_dir, mut store) = setup();
    let run = launch(&mut store, OWNER, true);
    prepare(&mut store, &run);
    store
        .write(OWNER, false, |ctx| ctx.rex_register(&run.id, BLOCK))
        .unwrap();
    store.opts.now = Some("2026-12-02T00:00:00Z".parse().unwrap());
    let next = store
        .write(HUMAN, false, |ctx| {
            ctx.create(NewIssue {
                title: "Must wait for capacity".into(),
                ..Default::default()
            })
        })
        .unwrap();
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
    assert!(
        !store
            .write(HUMAN, false, |ctx| ctx
                .reap(&run.issue_id, "No child observed"))
            .unwrap()
    );
    assert_eq!(
        store.read(None, |ctx| ctx.worker_attempts("bugs")).unwrap()[0].phase,
        "launching"
    );
    store
        .write(OWNER, false, |ctx| ctx.rex_started(&run.id))
        .unwrap();
    assert_eq!(
        store.read(None, |ctx| ctx.worker_attempts("bugs")).unwrap()[0].phase,
        "started"
    );
    store.write(HUMAN, false, |_| Ok(())).unwrap();
    assert!(
        store
            .read(None, |ctx| ctx.worker_attempts("bugs"))
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .write(OTHER, false, |ctx| ctx.reserve_worker(
                "bugs",
                1,
                &next,
                ClaimOpts::default()
            ))
            .unwrap()
            .is_some()
    );
}

#[test]
fn started_manual_session_can_be_reaped_without_erasing_rex_history() {
    let (dir, mut store) = setup();
    let run = launch(&mut store, OWNER, false);
    prepare(&mut store, &run);
    store
        .write(OWNER, false, |ctx| {
            ctx.rex_register(&run.id, BLOCK)?;
            ctx.rex_started(&run.id)
        })
        .unwrap();
    assert!(
        store
            .write(HUMAN, false, |ctx| ctx
                .reap(&run.issue_id, "Confirmed gone"))
            .unwrap()
    );
    // The RPC response can arrive after the child has already ended.
    store
        .write(OWNER, false, |ctx| {
            ctx.rex_record_reply(&run.id, WINDOW, BLOCK)
        })
        .unwrap();
    let opts = store.opts.clone();
    drop(store);
    let store = Store::open_read_only(&dir.path().join("trk.db"), opts).unwrap();
    let shown = store
        .read(None, |ctx| ctx.show(&run.issue_id, With::parse("runs")))
        .unwrap();
    assert_eq!(shown["runs"][0]["rex"]["block_id"], BLOCK);
    assert_eq!(shown["runs"][0]["rex"]["window_id"], WINDOW);
    assert_eq!(shown["runs"][0]["rex"]["session_id"], SESSION);
    assert_eq!(shown["runs"][0]["rex"]["endpoint"], ENDPOINT);
    assert_eq!(shown["runs"][0]["rex"]["host_id"], HOST);
    assert_eq!(shown["runs"][0]["rex"]["instance_id"], INSTANCE);
    assert_eq!(shown["runs"][0]["rex"]["cwd"], CWD);
    assert_eq!(shown["runs"][0]["rex"]["registered"], true);
    assert_eq!(shown["runs"][0]["terminal"], BLOCK);
    assert!(shown["runs"][0]["ended_at"].is_string());
}

#[test]
fn retired_host_and_omp_history_survives_read_only_reopen_without_runtime_qualification() {
    let (dir, mut store) = setup();
    let run = launch(&mut store, OWNER, false);
    prepare(&mut store, &run);
    store
        .write(OWNER, false, |ctx| ctx.rex_register(&run.id, BLOCK))
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO omp_run
             (run_id,project,conversation,cwd,file,instance,socket,server_instance)
             VALUES (?1,'/historical/.trk','conversation',?2,'/history/session.json',
                     'old-instance','/history/control.sock','old-server')",
            rusqlite::params![run.id, CWD],
        )
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO run_host (run_id,instance_id,binding,registered_at)
             VALUES (?1,'old-host-instance','{\"adapter\":\"removed-version\"}',?2)",
            rusqlite::params![run.id, run.created_at],
        )
        .unwrap();
    for (message, state, instance) in [
        ("initial", "staged", None),
        ("accepted", "uncertain", Some("old-host-instance")),
        ("finished", "completed", Some("old-host-instance")),
    ] {
        store
            .conn()
            .execute(
                "INSERT INTO run_inbox
                 (message_id,run_id,generation,instance_id,source,actor,text,state,created_at)
                 VALUES (?1,?2,1,?3,'human-resume',?4,'Original instructions',?5,?6)",
                rusqlite::params![message, run.id, instance, HUMAN, state, run.created_at],
            )
            .unwrap();
    }
    drop(store);

    let store = Store::open_read_only(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
    let (retired, receipts, historical) = store
        .read(None, |ctx| {
            Ok((
                ctx.host_managed(&run.id)?,
                ctx.inbox_messages(&run.id)?,
                ctx.run_record(&run.id)?,
            ))
        })
        .unwrap();
    assert!(retired);
    assert_eq!(receipts[0]["state"], "staged");
    assert!(receipts[0]["grant"].is_null());
    assert_eq!(receipts[1]["state"], "uncertain");
    assert_eq!(receipts[1]["grant"]["run_id"], run.id.as_str());
    assert_eq!(receipts[1]["grant"]["message_id"], "accepted");
    assert_eq!(receipts[1]["grant"]["generation"], 1);
    assert_eq!(receipts[1]["grant"]["instance_id"], "old-host-instance");
    assert_eq!(receipts[1]["source"], "human-resume");
    assert_eq!(receipts[1]["actor"], HUMAN);
    assert_eq!(receipts[1]["text"], "Original instructions");
    assert_eq!(receipts[2]["state"], "completed");
    let binding = historical.omp.unwrap();
    assert_eq!(binding.file.as_deref(), Some("/history/session.json"));
    assert_eq!(binding.instance.as_deref(), Some("old-instance"));
    assert_eq!(binding.server_instance.as_deref(), Some("old-server"));
    assert_eq!(binding.block.as_deref(), Some(BLOCK));
    assert_eq!(historical.rex.unwrap().endpoint, ENDPOINT);
}

#[test]
fn spawn_confirmation_after_fast_completion_does_not_revive_worker_ownership() {
    let (_dir, mut store) = setup();
    let run = launch(&mut store, OWNER, true);
    prepare(&mut store, &run);
    store
        .write(OWNER, false, |ctx| {
            ctx.rex_register(&run.id, BLOCK)?;
            ctx.close(&run.issue_id, "done", None, false)
        })
        .unwrap();
    let ended = store.read(None, |ctx| ctx.run_record(&run.id)).unwrap();
    store
        .write(OWNER, false, |ctx| ctx.rex_started(&run.id))
        .unwrap();
    assert_eq!(
        store.read(None, |ctx| ctx.run_record(&run.id)).unwrap(),
        ended
    );
    assert!(
        store
            .read(None, |ctx| ctx.worker_attempts("bugs"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn worker_destination_is_human_owned_durable_and_does_not_rewrite_runs() {
    let (dir, mut store) = setup();
    let run = launch(&mut store, OWNER, true);
    let retained = prepare(&mut store, &run);
    let mut first = target(SESSION);
    first.endpoint = "unix:///tmp/rex.sock".into();
    let first = trk_core::rex::WorkerDestination {
        launcher: Some("rex".into()),
        target: first,
    };
    let mut second = first.clone();
    second.target.session_id = SECOND_SESSION.into();
    store
        .write(HUMAN, false, |ctx| {
            ctx.set_worker_rex_destination("bugs", &first)?;
            ctx.set_worker_rex_destination("other", &second)?;
            Ok(())
        })
        .unwrap();
    let denied = store
        .write(OWNER, false, |ctx| {
            ctx.set_worker_rex_destination("bugs", &second)
        })
        .unwrap_err();
    assert_eq!(denied.code(), Code::NotPermitted);
    drop(store);
    let mut reopened = Store::open(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
    assert_eq!(
        reopened
            .read(None, |ctx| ctx.worker_rex_destination("bugs"))
            .unwrap(),
        Some(first)
    );
    assert_eq!(
        reopened
            .read(None, |ctx| ctx.worker_rex_destination("other"))
            .unwrap(),
        Some(second.clone())
    );
    reopened
        .write(HUMAN, false, |ctx| {
            ctx.set_worker_rex_destination("bugs", &second)
        })
        .unwrap();
    let old_run = reopened
        .read(None, |ctx| ctx.rex_run(&run.id))
        .unwrap()
        .unwrap();
    assert_eq!(old_run.endpoint, retained.endpoint);
    assert_eq!(old_run.host_id, retained.host_id);
    assert_eq!(old_run.instance_id, retained.instance_id);
    assert_eq!(old_run.session_id, retained.session_id);
    assert!(
        !reopened
            .read(None, |ctx| ctx.worker_setting("bugs"))
            .unwrap()
            .enabled
    );
}

#[test]
fn fresh_install_does_not_invent_a_worker_destination() {
    let (_dir, mut store) = setup();
    assert!(
        store
            .read(None, |ctx| ctx.worker_rex_destination("bugs"))
            .unwrap()
            .is_none()
    );
    let mut destination = target(SESSION);
    destination.endpoint = "unix:///tmp/rex.sock".into();
    let destination = trk_core::rex::WorkerDestination {
        launcher: Some("rex".into()),
        target: destination,
    };
    store
        .write(HUMAN, false, |ctx| {
            ctx.set_worker_rex_destination("bugs", &destination)
        })
        .unwrap();
    assert_eq!(
        store
            .read(None, |ctx| ctx.worker_rex_destination("bugs"))
            .unwrap(),
        Some(destination)
    );
}
