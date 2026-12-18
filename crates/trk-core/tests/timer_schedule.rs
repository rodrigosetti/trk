use serde_json::json;
use trk_core::gate::DisplaySchema;
use trk_core::model::OnPass;
use trk_core::ops::{ClaimOpts, NewIssue};
use trk_core::waits::{GatePurpose, GateSchedule, GatedWait};
use trk_core::{Ctx, Store, StoreOpts};

#[test]
fn mixed_precision_deadlines_order_and_become_due_at_the_exact_instant() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trk.db");
    let now = "2026-12-01T00:00:00Z".parse().unwrap();
    let mut store = Store::install(
        &path,
        StoreOpts {
            now: Some(now),
            ..Default::default()
        },
    )
    .unwrap();
    let mut ids = Vec::new();
    for deadline in ["2026-12-01T00:00:01.000000001Z", "2026-12-01T00:00:01Z"] {
        let id = store
            .write("human:test@example.com", false, |c| {
                c.create(NewIssue {
                    title: deadline.into(),
                    ..Default::default()
                })
            })
            .unwrap();
        store
            .write("agent:omp:schedule-test", false, |c| {
                c.claim(
                    &id,
                    ClaimOpts {
                        terminal: Some("timer-test".into()),
                        host: trk_core::system::hostname().map(str::to_owned),
                        launcher: Some("test".into()),
                        ..Default::default()
                    },
                )?;
                c.wait_gated(
                    &id,
                    "inspect report",
                    GatedWait {
                        gate: "custom.gates.deadline".into(),
                        definition_fingerprint: "sha256:pinned".into(),
                        inputs: json!({}),
                        context: json!({}),
                        handler: json!({}),
                        display: DisplaySchema::default(),
                        schedule: GateSchedule {
                            interval_seconds: 300,
                            timeout_ms: 1000,
                            next_check_at: deadline.into(),
                            deadline: Some(deadline.into()),
                        },
                        on_pass: OnPass::Wake,
                        purpose: GatePurpose::Prerequisite,
                        obligations: json!({"schedule":{"repeat":false}}),
                    },
                )
            })
            .unwrap();
        ids.push(id);
    }
    // Read-only restarted observers use the same ordering and exact clock.
    drop(store);
    let mut store = Store::open_read_only(
        &path,
        StoreOpts {
            now: Some(now),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        store
            .read(None, |c: &Ctx<'_>| c.check_delay())
            .unwrap()
            .unwrap(),
        std::time::Duration::from_secs(1)
    );
    assert_eq!(
        store.read(None, |c| c.check_queue(false)).unwrap(),
        [] as [trk_core::model::Issue; 0]
    );
    let ordered = store.read(None, |c| c.check_queue(true)).unwrap();
    assert_eq!(ordered[0].id, ids[1]);
    assert_eq!(ordered[1].id, ids[0]);
    let list_ids = |query: &str, sort| {
        store
            .read(None, |c| {
                Ok(c.list(query, sort, None)?
                    .into_iter()
                    .map(|i| i.id)
                    .collect::<Vec<_>>())
            })
            .unwrap()
    };
    assert_eq!(
        list_ids("", Some("next-run")),
        vec![ids[1].clone(), ids[0].clone()]
    );
    assert_eq!(list_ids("", Some("-next-run")), ids);
    store.opts.now = Some("2026-12-01T00:00:01Z".parse().unwrap());
    let due = store.read(None, |c| c.check_queue(false)).unwrap();
    assert_eq!(due.iter().map(|i| &i.id).collect::<Vec<_>>(), vec![&ids[1]]);
    let due_ids = store.read(None, |c| c.list("due", None, None)).unwrap();
    let filtered = store
        .read(None, |c| c.list("next-run<=now", None, None))
        .unwrap();
    assert_eq!(
        filtered.iter().map(|i| &i.id).collect::<Vec<_>>(),
        due_ids.iter().map(|i| &i.id).collect::<Vec<_>>()
    );
    store.opts.now = Some("2026-12-01T00:00:01.000000001Z".parse().unwrap());
    let due = store.read(None, |c| c.check_queue(false)).unwrap();
    assert_eq!(
        due.iter().map(|i| &i.id).collect::<Vec<_>>(),
        vec![&ids[1], &ids[0]]
    );
    for query in [
        "next-run=2026-12-01T00:00:01.000000001Z",
        "next-run=now",
        "next-run=+0s",
        "next-run=-0s",
    ] {
        let exact = store.read(None, |c| c.list(query, None, None)).unwrap();
        assert_eq!(
            exact.iter().map(|i| &i.id).collect::<Vec<_>>(),
            vec![&ids[0]],
            "{query}"
        );
    }
}
