#![allow(
    clippy::unwrap_used,
    reason = "Test helpers require successful fixture setup and inspection"
)]

use std::collections::BTreeSet;

use serde_json::json;
use trk_core::model::Issue;
use trk_core::ops::{Edit, NewIssue};
use trk_core::{Code, Error, Store, StoreOpts};

const HUMAN: &str = "human:alice@example.com";

fn tags(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).into()).collect()
}

fn setup() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let opts = StoreOpts {
        now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
        tags: [
            ("zeta".into(), "Last tag".into()),
            ("alpha".into(), "First tag".into()),
            ("beta".into(), "Middle tag".into()),
        ]
        .into(),
        ..Default::default()
    };
    let store = Store::install(&dir.path().join("trk.db"), opts).unwrap();
    (dir, store)
}

fn new(names: &[&str]) -> NewIssue {
    NewIssue {
        title: "Tagged issue".into(),
        description: "Keep this description".into(),
        tags: tags(names),
        ..Default::default()
    }
}

fn issue(store: &Store, id: &str) -> Issue {
    store.read(None, |ctx| ctx.issue(id)).unwrap()
}

fn stored_tags(store: &Store, id: &str) -> String {
    store
        .conn()
        .query_row("SELECT tags FROM issue WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .unwrap()
}

#[test]
fn create_tags_are_unique_sorted_arrays_in_storage_json_and_history() {
    let (_dir, mut store) = setup();
    let id = store
        .write(HUMAN, false, |ctx| {
            ctx.create(new(&["zeta", "alpha", "zeta", "alpha"]))
        })
        .unwrap();
    assert_eq!(issue(&store, &id).tags, tags(&["alpha", "zeta"]));
    assert_eq!(stored_tags(&store, &id), r#"["alpha","zeta"]"#);
    assert_eq!(
        serde_json::to_value(issue(&store, &id)).unwrap()["tags"],
        json!(["alpha", "zeta"])
    );
    let events = store.read(None, |ctx| ctx.events(&id)).unwrap();
    assert_eq!(events[0].op, "create");
    assert_eq!(events[0].actor, HUMAN);
    assert_eq!(events[0].payload["tags"], json!(["alpha", "zeta"]));

    let empty = store
        .write(HUMAN, false, |ctx| ctx.create(new(&[])))
        .unwrap();
    assert_eq!(stored_tags(&store, &empty), "[]");
    assert_eq!(
        serde_json::to_value(issue(&store, &empty)).unwrap()["tags"],
        json!([])
    );
    assert_eq!(
        store.read(None, |ctx| ctx.events(&empty)).unwrap()[0].payload["tags"],
        json!([])
    );
}

#[test]
fn unknown_create_tags_report_sorted_allowed_names_and_roll_back_the_transaction() {
    let (_dir, mut store) = setup();
    let error = store
        .write(HUMAN, false, |ctx| {
            ctx.create(new(&["alpha"]))?;
            ctx.create(new(&["beta", "missing"]))
        })
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidField);
    let Error::Coded(error) = error else {
        panic!("expected a field validation error");
    };
    assert!(error.message.contains("missing"));
    assert_eq!(error.detail["allowed"], json!(["alpha", "beta", "zeta"]));
    let counts: (i64, i64) = store
        .conn()
        .query_row(
            "SELECT (SELECT count(*) FROM issue), (SELECT count(*) FROM event)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(counts, (0, 0));

    store.opts.tags.clear();
    let error = store
        .write(HUMAN, false, |ctx| ctx.create(new(&["alpha"])))
        .unwrap_err();
    let Error::Coded(error) = error else {
        panic!("expected a field validation error");
    };
    assert_eq!(error.code, Code::InvalidField);
    assert_eq!(error.detail["allowed"], json!([]));
}

#[test]
fn edits_record_membership_changes_preserve_fields_and_ignore_noops() {
    let (_dir, mut store) = setup();
    let id = store
        .write(HUMAN, false, |ctx| ctx.create(new(&["alpha", "zeta"])))
        .unwrap();
    let changes = store
        .write(HUMAN, false, |ctx| {
            ctx.edit(
                &id,
                Edit {
                    title: Some("Renamed issue".into()),
                    add_tags: tags(&["beta", "beta"]),
                    remove_tags: tags(&["alpha", "not-assigned"]),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let expected = json!({"from": ["alpha", "zeta"], "to": ["beta", "zeta"]});
    assert_eq!(changes["tags"], expected);
    let after = issue(&store, &id);
    assert_eq!(after.title, "Renamed issue");
    assert_eq!(after.description, "Keep this description");
    assert_eq!(after.priority, "P2");
    assert_eq!(stored_tags(&store, &id), r#"["beta","zeta"]"#);
    let events = store.read(None, |ctx| ctx.events(&id)).unwrap();
    let event = events.last().unwrap();
    assert_eq!(event.op, "set");
    assert_eq!(event.actor, HUMAN);
    assert_eq!(event.payload["changes"]["tags"], expected);

    store.opts.now = Some("2026-11-20T11:00:00Z".parse().unwrap());
    let changes = store
        .write(HUMAN, false, |ctx| {
            ctx.edit(
                &id,
                Edit {
                    add_tags: tags(&["beta", "beta"]),
                    remove_tags: tags(&["not-assigned"]),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert!(changes.is_empty());
    assert_eq!(issue(&store, &id), after);
    assert_eq!(store.read(None, |ctx| ctx.events(&id)).unwrap(), events);
}

#[test]
fn invalid_mixed_edits_and_cancelled_unknown_additions_roll_back() {
    let (_dir, mut store) = setup();
    let id = store
        .write(HUMAN, false, |ctx| ctx.create(new(&["alpha"])))
        .unwrap();
    let before = issue(&store, &id);
    let events = store.read(None, |ctx| ctx.events(&id)).unwrap();
    for edit in [
        Edit {
            title: Some("Must not stick".into()),
            priority: Some("P0".into()),
            add_tags: tags(&["beta", "missing"]),
            remove_tags: tags(&["alpha"]),
            ..Default::default()
        },
        Edit {
            description: Some("Must not stick".into()),
            add_tags: tags(&["missing"]),
            remove_tags: tags(&["missing"]),
            ..Default::default()
        },
        Edit {
            tags: Some(tags(&["beta", "missing"])),
            ..Default::default()
        },
        Edit {
            priority: Some("not-a-priority".into()),
            add_tags: tags(&["beta"]),
            ..Default::default()
        },
    ] {
        assert_eq!(
            store
                .write(HUMAN, false, |ctx| ctx.edit(&id, edit))
                .unwrap_err()
                .code(),
            Code::InvalidField
        );
        assert_eq!(issue(&store, &id), before);
        assert_eq!(stored_tags(&store, &id), r#"["alpha"]"#);
        assert_eq!(store.read(None, |ctx| ctx.events(&id)).unwrap(), events);
    }
}

#[test]
fn dry_runs_validate_and_preview_without_persisting_tags_or_history() {
    let (_dir, mut store) = setup();
    let preview = store
        .write(HUMAN, true, |ctx| ctx.create(new(&["beta"])))
        .unwrap();
    assert_eq!(
        store
            .read(None, |ctx| ctx.issue(&preview))
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    assert_eq!(
        store
            .write(HUMAN, true, |ctx| ctx.create(new(&["missing"])))
            .unwrap_err()
            .code(),
        Code::InvalidField
    );
    let id = store
        .write(HUMAN, false, |ctx| ctx.create(new(&["alpha"])))
        .unwrap();
    let before = issue(&store, &id);
    let events = store.read(None, |ctx| ctx.events(&id)).unwrap();
    let changes = store
        .write(HUMAN, true, |ctx| {
            ctx.edit(
                &id,
                Edit {
                    add_tags: tags(&["beta"]),
                    remove_tags: tags(&["alpha"]),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(changes["tags"], json!({"from": ["alpha"], "to": ["beta"]}));
    assert_eq!(issue(&store, &id), before);
    assert_eq!(store.read(None, |ctx| ctx.events(&id)).unwrap(), events);
    assert_eq!(
        store
            .write(HUMAN, true, |ctx| {
                ctx.edit(
                    &id,
                    Edit {
                        add_tags: tags(&["missing"]),
                        ..Default::default()
                    },
                )
            })
            .unwrap_err()
            .code(),
        Code::InvalidField
    );
}

#[test]
fn orphan_tags_survive_unrelated_edits_and_replacements_but_can_be_removed() {
    let (_dir, mut store) = setup();
    let id = store
        .write(HUMAN, false, |ctx| ctx.create(new(&["alpha", "zeta"])))
        .unwrap();
    store.opts.tags.remove("alpha");
    store.opts.tags.remove("zeta");
    store
        .opts
        .tags
        .insert("renamed".into(), "New definition".into());
    assert_eq!(issue(&store, &id).tags, tags(&["alpha", "zeta"]));
    store
        .write(HUMAN, false, |ctx| {
            ctx.edit(
                &id,
                Edit {
                    priority: Some("P1".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(issue(&store, &id).tags, tags(&["alpha", "zeta"]));
    let changes = store
        .write(HUMAN, false, |ctx| {
            ctx.edit(
                &id,
                Edit {
                    tags: Some(tags(&["zeta", "beta", "alpha", "alpha"])),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(
        changes["tags"],
        json!({"from": ["alpha", "zeta"], "to": ["alpha", "beta", "zeta"]})
    );
    let round_trip = issue(&store, &id).tags;
    let events = store.read(None, |ctx| ctx.events(&id)).unwrap();
    let changes = store
        .write(HUMAN, false, |ctx| {
            ctx.edit(
                &id,
                Edit {
                    tags: Some(round_trip),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert!(changes.is_empty());
    assert_eq!(store.read(None, |ctx| ctx.events(&id)).unwrap(), events);

    store
        .write(HUMAN, false, |ctx| {
            ctx.edit(
                &id,
                Edit {
                    remove_tags: tags(&["alpha"]),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(issue(&store, &id).tags, tags(&["beta", "zeta"]));
    // An orphan that was removed cannot be introduced by a replacement.
    let error = store
        .write(HUMAN, false, |ctx| {
            ctx.edit(
                &id,
                Edit {
                    tags: Some(tags(&["alpha", "beta", "zeta"])),
                    ..Default::default()
                },
            )
        })
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidField);
    assert_eq!(issue(&store, &id).tags, tags(&["beta", "zeta"]));

    let changes = store
        .write(HUMAN, false, |ctx| {
            ctx.edit(
                &id,
                Edit {
                    clear_tags: true,
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(changes["tags"], json!({"from": ["beta", "zeta"], "to": []}));
    assert_eq!(stored_tags(&store, &id), "[]");
    assert_eq!(issue(&store, &id).priority, "P1");
    let events = store.read(None, |ctx| ctx.events(&id)).unwrap();
    assert_eq!(
        events.last().unwrap().payload["changes"]["tags"],
        changes["tags"]
    );
}

#[test]
fn historical_issue_preserves_tag_arrays_without_rewriting_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.db");
    let store = Store::install(&path, StoreOpts::default()).unwrap();
    let conn = store.conn();
    conn.execute(
        "INSERT INTO actor(id, kind, first_seen) VALUES (?1, 'human', '2026-11-20T10:00:00Z')",
        [HUMAN],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO issue(id, title, description, type, created_by, created_at, updated_at)
         VALUES ('trk-old', 'Historical issue', 'Historical text', 'removed-type', ?1,
                 '2026-11-20T10:00:00Z', '2026-11-20T10:00:00Z')",
        [HUMAN],
    )
    .unwrap();
    drop(store);

    let mut store = Store::open(&path, StoreOpts::default()).unwrap();
    let before = issue(&store, "trk-old");
    assert!(before.tags.is_empty());
    assert_eq!(stored_tags(&store, "trk-old"), "[]");
    assert_eq!(before.title, "Historical issue");
    assert_eq!(before.description, "Historical text");
    assert_eq!(before.issue_type, "removed-type");
    assert_eq!(before.updated_at, "2026-11-20T10:00:00Z");
    let mut historical_json = serde_json::to_value(&before).unwrap();
    assert_eq!(historical_json["tags"], json!([]));
    historical_json.as_object_mut().unwrap().remove("tags");
    assert_eq!(
        serde_json::from_value::<Issue>(historical_json).unwrap(),
        before
    );

    store
        .write(HUMAN, false, |ctx| {
            ctx.edit(
                "trk-old",
                Edit {
                    title: Some("Edited historical issue".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(stored_tags(&store, "trk-old"), "[]");
    assert_eq!(issue(&store, "trk-old").description, before.description);
    assert_eq!(issue(&store, "trk-old").issue_type, before.issue_type);
}
