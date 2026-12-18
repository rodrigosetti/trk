#![allow(
    clippy::unwrap_used,
    reason = "Test helpers require successful fixture setup and inspection"
)]

use serde_json::json;
use trk_core::queue::QueueSetting;
use trk_core::{Code, Ctx, Error, Store, StoreOpts};

const HUMAN: &str = "human:alice@example.com";
const OTHER_HUMAN: &str = "human:bob@example.com";
const AGENT: &str = "agent:omp:queue-test";
const INITIAL_TIME: &str = "2026-11-20T10:00:00Z";
const LATER_TIME: &str = "2026-11-20T11:00:00Z";

fn setup() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let opts = StoreOpts {
        now: Some(INITIAL_TIME.parse().unwrap()),
        ..Default::default()
    };
    let store = Store::install(&dir.path().join("trk.db"), opts).unwrap();
    (dir, store)
}

fn all_events(store: &Store) -> Vec<trk_core::model::Event> {
    store.read(None, |ctx: &Ctx<'_>| ctx.all_events()).unwrap()
}

fn setting(store: &Store) -> QueueSetting {
    store.read(None, |c: &Ctx<'_>| c.queue_setting()).unwrap()
}

fn disabled_default() -> QueueSetting {
    QueueSetting {
        enabled: false,
        set_by: None,
        set_at: None,
    }
}

#[test]
fn queue_defaults_disabled_and_changes_survive_reopen() {
    let (dir, mut store) = setup();
    assert_eq!(setting(&store), disabled_default());
    let unchanged = store
        .write(HUMAN, false, |c| c.set_queue_enabled(false))
        .unwrap();
    assert_eq!(unchanged, disabled_default());
    assert_eq!(all_events(&store), [] as [trk_core::model::Event; 0]);
    let opts = store.opts.clone();
    drop(store);
    let mut store = Store::open(&dir.path().join("trk.db"), opts.clone()).unwrap();
    assert_eq!(setting(&store), disabled_default());

    let enabled = store
        .write(HUMAN, false, |c| c.set_queue_enabled(true))
        .unwrap();
    assert_eq!(
        enabled,
        QueueSetting {
            enabled: true,
            set_by: Some(HUMAN.into()),
            set_at: Some(INITIAL_TIME.into()),
        }
    );
    drop(store);
    let mut store = Store::open(&dir.path().join("trk.db"), opts.clone()).unwrap();
    assert_eq!(setting(&store), enabled);
    let disabled = store
        .write(HUMAN, false, |c| c.set_queue_enabled(false))
        .unwrap();
    drop(store);
    let store = Store::open(&dir.path().join("trk.db"), opts).unwrap();
    assert_eq!(setting(&store), disabled);
    assert!(!disabled.enabled);
    assert_eq!(disabled.set_by.as_deref(), Some(HUMAN));
}

#[test]
fn changes_are_attributed_and_audited_but_same_value_sets_are_not() {
    let (_dir, mut store) = setup();
    let enabled = store
        .write(HUMAN, false, |c| c.set_queue_enabled(true))
        .unwrap();
    store.opts.now = Some(LATER_TIME.parse().unwrap());
    assert_eq!(
        store
            .write(OTHER_HUMAN, false, |c| c.set_queue_enabled(true))
            .unwrap(),
        enabled
    );
    let disabled = store
        .write(OTHER_HUMAN, false, |c| c.set_queue_enabled(false))
        .unwrap();
    assert_eq!(
        disabled,
        QueueSetting {
            enabled: false,
            set_by: Some(OTHER_HUMAN.into()),
            set_at: Some(LATER_TIME.into()),
        }
    );
    store.opts.now = Some("2026-11-20T12:00:00Z".parse().unwrap());
    assert_eq!(
        store
            .write(HUMAN, false, |c| c.set_queue_enabled(false))
            .unwrap(),
        disabled
    );
    let events = all_events(&store);
    assert_eq!(events.len(), 2);
    for (event, actor, at, from, to) in [
        (&events[0], HUMAN, INITIAL_TIME, false, true),
        (&events[1], OTHER_HUMAN, LATER_TIME, true, false),
    ] {
        assert!(event.issue_id.is_none());
        assert_eq!(event.op, "set");
        assert_eq!(event.actor, actor);
        assert_eq!(event.at, at);
        assert_eq!(event.payload, json!({"queue": {"from": from, "to": to}}));
    }
}

#[test]
fn agents_and_missing_actors_cannot_change_or_reaffirm_enablement() {
    let (_dir, mut store) = setup();
    store
        .write(HUMAN, false, |c| c.ensure_actor(AGENT, Some(HUMAN)))
        .unwrap();
    for enabled in [false, true] {
        store
            .write(HUMAN, false, |c| c.set_queue_enabled(enabled))
            .unwrap();
        let before = setting(&store);
        let events = all_events(&store);
        for requested in [false, true] {
            for actor in [AGENT, "agent:omp:without-human"] {
                let error = store
                    .write(actor, false, |c| c.set_queue_enabled(requested))
                    .unwrap_err();
                assert_eq!(error.code(), Code::NotPermitted);
            }
            let error = store
                .read(None, |c| c.set_queue_enabled(requested))
                .unwrap_err();
            assert_eq!(error.code(), Code::NotPermitted);
            assert_eq!(setting(&store), before);
            assert_eq!(all_events(&store), events);
        }
    }
}

#[test]
fn transaction_failure_and_dry_run_roll_back_setting_metadata_and_audit() {
    let (_dir, mut store) = setup();
    for enabled in [false, true] {
        store
            .write(HUMAN, false, |c| c.set_queue_enabled(enabled))
            .unwrap();
        let before = setting(&store);
        let events = all_events(&store);
        store.opts.now = Some(LATER_TIME.parse().unwrap());
        let proposed = store
            .write(OTHER_HUMAN, true, |c| c.set_queue_enabled(!enabled))
            .unwrap();
        assert_eq!(proposed.enabled, !enabled);
        assert_eq!(proposed.set_by.as_deref(), Some(OTHER_HUMAN));
        assert_eq!(proposed.set_at.as_deref(), Some(LATER_TIME));
        assert_eq!(setting(&store), before);
        assert_eq!(all_events(&store), events);

        let error = store
            .write(OTHER_HUMAN, false, |c| {
                c.set_queue_enabled(!enabled)?;
                Err::<(), _>(Error::new(Code::BadArgs, "abort transaction"))
            })
            .unwrap_err();
        assert_eq!(error.code(), Code::BadArgs);
        assert_eq!(setting(&store), before);
        assert_eq!(all_events(&store), events);
    }
}

#[test]
fn supervisor_filters_dead_reused_and_expired_identities_without_deleting_them() {
    use trk_core::queue::QueueSupervisor;
    let (_dir, mut store) = setup();
    let now = jiff::Timestamp::now().to_string();
    let local = trk_core::system::hostname().unwrap().to_string();
    let pid = i64::from(std::process::id());
    for (host, pid, started, heartbeat, live) in [
        (local.clone(), pid, now.clone(), now.clone(), true),
        (
            local.clone(),
            i64::from(i32::MAX),
            now.clone(),
            now.clone(),
            false,
        ),
        (
            local,
            pid,
            "2000-01-01T00:00:00Z".into(),
            now.clone(),
            false,
        ),
        (
            "remote.invalid".into(),
            i64::from(i32::MAX),
            now.clone(),
            now.clone(),
            true,
        ),
        (
            String::new(),
            i64::from(i32::MAX),
            now.clone(),
            now.clone(),
            true,
        ),
        (
            "remote.invalid".into(),
            pid,
            now.clone(),
            "2000-01-01T00:00:00Z".into(),
            false,
        ),
    ] {
        let supervisor = QueueSupervisor {
            pid,
            host,
            started_at: started,
            heartbeat_at: heartbeat,
        };
        store
            .write(HUMAN, false, |c| c.set_queue_supervisor(Some(&supervisor)))
            .unwrap();
        assert_eq!(
            store
                .read(None, |c: &Ctx<'_>| c.queue_supervisor())
                .unwrap(),
            live.then_some(supervisor),
        );
        let persisted: Option<String> = store
            .conn()
            .query_row(
                "SELECT supervisor FROM queue_supervisor WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            persisted.is_some(),
            "liveness reads must not delete stored identities"
        );
    }
}

#[test]
fn queue_failure_survives_stop_disable_and_reopen_while_retry_can_be_cleared() {
    use trk_core::queue::{QueueFailure, QueueSupervisor};
    let (dir, mut store) = setup();
    let now = jiff::Timestamp::now().to_string();
    let supervisor = QueueSupervisor {
        pid: 41,
        host: "remote.invalid".into(),
        started_at: now.clone(),
        heartbeat_at: now.clone(),
    };
    let mut failure = QueueFailure {
        at: now,
        message: "runner lost its database".into(),
        exit: Some(1),
        signal: None,
        consecutive_failures: 3,
        next_retry_at: Some("2026-12-01T00:00:00Z".into()),
    };
    store
        .write(HUMAN, false, |c| {
            c.set_queue_enabled(true)?;
            c.set_queue_supervisor(Some(&supervisor))?;
            c.record_queue_failure(&failure)
        })
        .unwrap();
    store
        .write(HUMAN, false, |c| {
            c.set_queue_enabled(false)?;
            c.set_queue_supervisor(None)?;
            c.clear_queue_retry()
        })
        .unwrap();
    failure.next_retry_at = None;
    let opts = store.opts.clone();
    drop(store);
    let store = Store::open(&dir.path().join("trk.db"), opts).unwrap();
    assert_eq!(
        store.read(None, |c: &Ctx<'_>| c.queue_failure()).unwrap(),
        Some(failure)
    );
    assert!(
        store
            .read(None, |c: &Ctx<'_>| c.queue_supervisor())
            .unwrap()
            .is_none()
    );
}
