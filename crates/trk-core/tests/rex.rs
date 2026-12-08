use std::path::Path;
use std::sync::Barrier;

use trk_core::ops::{ClaimOpts, NewIssue};
use trk_core::rex::RexBinding;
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

fn bind_project(store: &mut Store, run: &RunRecord) -> RexBinding {
    store
        .write(&run.actor, false, |ctx| {
            assert!(ctx.rex_reserve_binding(ENDPOINT, HOST, INSTANCE, &run.id)?);
            ctx.rex_bind_session(&run.id, SESSION)?;
            Ok(ctx.rex_binding()?.unwrap())
        })
        .unwrap()
}

fn prepare(store: &mut Store, run: &RunRecord) -> RexBinding {
    let binding = bind_project(store, run);
    store
        .write(&run.actor, false, |ctx| {
            assert!(ctx.rex_prepare(&run.id, &binding, CWD)?);
            Ok(())
        })
        .unwrap();
    binding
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
fn concurrent_project_binding_converges_without_adopting_the_pending_creator() {
    let (dir, mut store) = setup();
    let runs = [
        launch(&mut store, OWNER, false),
        launch(&mut store, OTHER, false),
    ];
    let inserted = race(
        &dir.path().join("trk.db"),
        store.opts.clone(),
        [OWNER, OTHER],
        |index, ctx| ctx.rex_reserve_binding(ENDPOINT, HOST, INSTANCE, &runs[index].id),
    )
    .map(std::result::Result::unwrap);
    assert_ne!(inserted[0], inserted[1]);
    let winner = usize::from(inserted[1]);
    let loser = 1 - winner;
    let pending = store.read(None, |ctx| ctx.rex_binding()).unwrap().unwrap();
    assert_eq!(pending.owner_run, runs[winner].id);
    assert_eq!(pending.session_id, None);
    assert_eq!(
        store
            .write(&runs[loser].actor, false, |ctx| {
                ctx.rex_bind_session(&runs[loser].id, SESSION)
            })
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
    store
        .write(&runs[winner].actor, false, |ctx| {
            ctx.rex_bind_session(&runs[winner].id, SESSION)?;
            ctx.rex_bind_session(&runs[winner].id, SESSION)
        })
        .unwrap();
    assert!(
        store
            .write(&runs[winner].actor, false, |ctx| {
                ctx.rex_bind_session(&runs[winner].id, SECOND_SESSION)
            })
            .is_err()
    );
    let binding = store.read(None, |ctx| ctx.rex_binding()).unwrap().unwrap();
    assert_eq!(binding.session_id.as_deref(), Some(SESSION));
    assert_eq!(binding.owner_run, runs[winner].id);
    store
        .write(&runs[loser].actor, false, |ctx| {
            assert!(!ctx.rex_reserve_binding(ENDPOINT, HOST, INSTANCE, &runs[loser].id)?);
            assert!(ctx.rex_prepare(&runs[loser].id, &binding, CWD)?);
            Ok(())
        })
        .unwrap();
}

#[test]
fn pending_project_binding_is_not_recreated_after_its_owner_ends() {
    let (_dir, mut store) = setup();
    let first = launch(&mut store, OWNER, false);
    store
        .write(OWNER, false, |ctx| {
            assert!(ctx.rex_reserve_binding(ENDPOINT, HOST, INSTANCE, &first.id)?);
            ctx.release_claim(&first.issue_id, false, None)
        })
        .unwrap();
    let original = store.read(None, |ctx| ctx.rex_binding()).unwrap();
    let next = launch(&mut store, OTHER, false);
    store
        .write(OTHER, false, |ctx| {
            assert!(!ctx.rex_reserve_binding(ENDPOINT, HOST, INSTANCE, &next.id)?);
            Ok(())
        })
        .unwrap();
    assert!(
        store
            .write(OTHER, false, |ctx| ctx.rex_bind_session(&next.id, SESSION))
            .is_err()
    );
    assert!(
        store
            .write(OWNER, false, |ctx| ctx.rex_bind_session(&first.id, SESSION))
            .is_err()
    );
    assert!(
        store
            .write(OWNER, false, |ctx| {
                ctx.rex_reserve_binding(ENDPOINT, HOST, INSTANCE, &first.id)
            })
            .is_err()
    );
    assert_eq!(store.read(None, |ctx| ctx.rex_binding()).unwrap(), original);
}

#[test]
fn binding_rejects_exact_endpoint_host_and_instance_mismatches() {
    let (_dir, mut store) = setup();
    let run = launch(&mut store, OWNER, false);
    let binding = bind_project(&mut store, &run);
    for (endpoint, host, instance) in [
        ("http://localhost:4780", HOST, INSTANCE),
        (ENDPOINT, "another-host", INSTANCE),
        (ENDPOINT, HOST, "restarted-instance"),
    ] {
        assert!(
            store
                .write(OWNER, false, |ctx| {
                    ctx.rex_reserve_binding(endpoint, host, instance, &run.id)
                })
                .is_err()
        );
        let mismatched = RexBinding {
            endpoint: endpoint.into(),
            host_id: host.into(),
            instance_id: instance.into(),
            ..binding.clone()
        };
        assert!(
            store
                .write(OWNER, false, |ctx| ctx.rex_prepare(
                    &run.id,
                    &mismatched,
                    CWD
                ))
                .is_err()
        );
    }
    assert_eq!(
        store.read(None, |ctx| ctx.rex_binding()).unwrap(),
        Some(binding)
    );
    assert!(
        store
            .read(None, |ctx| ctx.rex_run(&run.id))
            .unwrap()
            .is_none()
    );
}

#[test]
fn prepare_waits_for_a_session_and_authorizes_only_one_window_request() {
    let (dir, mut store) = setup();
    let run = launch(&mut store, OWNER, false);
    let pending = store
        .write(OWNER, false, |ctx| {
            ctx.rex_reserve_binding(ENDPOINT, HOST, INSTANCE, &run.id)?;
            Ok(ctx.rex_binding()?.unwrap())
        })
        .unwrap();
    assert!(
        store
            .write(OWNER, false, |ctx| ctx.rex_prepare(&run.id, &pending, CWD))
            .is_err()
    );
    let binding = store
        .write(OWNER, false, |ctx| {
            ctx.rex_bind_session(&run.id, SESSION)?;
            Ok(ctx.rex_binding()?.unwrap())
        })
        .unwrap();
    let inserted = race(
        &dir.path().join("trk.db"),
        store.opts.clone(),
        [OWNER, OWNER],
        |_, ctx| ctx.rex_prepare(&run.id, &binding, CWD),
    )
    .map(std::result::Result::unwrap);
    assert_ne!(inserted[0], inserted[1]);
    assert!(
        store
            .write(OWNER, false, |ctx| ctx.rex_prepare(
                &run.id,
                &binding,
                "/elsewhere"
            ))
            .is_err()
    );
    let saved = store
        .read(None, |ctx| ctx.rex_run(&run.id))
        .unwrap()
        .unwrap();
    assert_eq!(saved.session_id, SESSION);
    assert_eq!(saved.cwd, CWD);
    assert_eq!(saved.block_id, None);
    assert_eq!(saved.window_id, None);
    assert!(!saved.registered);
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
fn registration_and_spawn_confirmation_fence_actor_run_and_generation() {
    let (_dir, mut store) = setup();
    let run = launch(&mut store, OWNER, false);
    prepare(&mut store, &run);
    assert_eq!(
        store
            .write(OTHER, false, |ctx| ctx.rex_register(&run.id, BLOCK))
            .unwrap_err()
            .code(),
        Code::NotClaimant
    );
    for authority in [
        RunAuthority {
            run_id: "another-run".into(),
            generation: None,
        },
        RunAuthority {
            run_id: run.id.clone(),
            generation: Some(run.authority_generation + 1),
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
        assert!(
            store
                .write(OWNER, false, |ctx| ctx
                    .rex_reserve_binding(ENDPOINT, HOST, INSTANCE, &run.id))
                .is_err()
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
    store.opts.run_authority.as_mut().unwrap().generation = Some(run.authority_generation + 1);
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
fn an_ended_run_cannot_register_against_its_replacement_claim() {
    let (_dir, mut store) = setup();
    let run = launch(&mut store, OWNER, false);
    prepare(&mut store, &run);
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
    // Waiting on the project session has no rex_run row yet. Registered without
    // a spawned child is still uncertain, so neither case permits a replacement.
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
    assert_eq!(receipts[1]["grant"]["run_id"], run.id);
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
fn migration_preserves_existing_runs_without_inventing_rex_bindings() {
    let (dir, mut store) = setup();
    let run = launch(&mut store, OWNER, false);
    let claim = store
        .read(None, |ctx| ctx.active_claim(&run.issue_id))
        .unwrap();
    // Reconstruct migration 20 with a real durable run so reopening exercises
    // all subsequent upgrade transactions without inventing session bindings.
    store
        .conn()
        .execute_batch(
            "DROP TABLE wait_delivery;
             DROP TABLE legacy_wait_result;
             DROP TABLE gate_result;
             DROP TABLE accepted_wait;
             DROP TRIGGER run_inbox_claim_end;
             DROP TRIGGER run_inbox_generation;
             DROP TRIGGER run_inbox_replacement;
             DROP TABLE run_inbox;
             DROP TABLE run_host;
             DROP TABLE run_host_preparation;
             DROP TRIGGER run_session_end;
             DROP TRIGGER run_session_replacement;
             DROP TRIGGER run_session_issue_end;
             DROP TABLE run_session;
             DROP TABLE omp_instance; DROP TABLE omp_run;
             ALTER TABLE issue DROP COLUMN tags;
             DROP TABLE rex_run; DROP TABLE rex_binding; PRAGMA user_version = 20;",
        )
        .unwrap();
    let opts = store.opts.clone();
    drop(store);
    let mut store = Store::open(&dir.path().join("trk.db"), opts).unwrap();
    assert_eq!(
        store.read(None, |ctx| ctx.run_record(&run.id)).unwrap(),
        run
    );
    assert_eq!(
        store
            .read(None, |ctx| ctx.active_claim(&run.issue_id))
            .unwrap(),
        claim
    );
    assert!(store.read(None, |ctx| ctx.rex_binding()).unwrap().is_none());
    prepare(&mut store, &run);
    store
        .write(OWNER, false, |ctx| ctx.rex_register(&run.id, BLOCK))
        .unwrap();
    assert_eq!(
        store
            .read(None, |ctx| ctx.active_claim(&run.issue_id))
            .unwrap()
            .unwrap()
            .terminal
            .as_deref(),
        Some(BLOCK)
    );
}
