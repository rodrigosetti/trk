#![allow(
    clippy::unwrap_used,
    reason = "Test helpers require successful fixture setup and inspection"
)]

use std::collections::BTreeMap;

use rusqlite::types::Value as SqlValue;
use serde_json::{Value, json};
use trk_core::content::{FieldList, IssueContent};
use trk_core::ops::{ClaimOpts, Edit, NewIssue};
use trk_core::view::With;
use trk_core::{Code, Store, StoreOpts};

const HUMAN: &str = "human:alice@example.com";
const TEXT: &str = "  First line\n\n```sh\necho '{{ not a template }}'\n```\n尾\n  ";

fn field_list(fields: &[&str]) -> FieldList {
    FieldList {
        repository: trk_core::config_v2::RepositoryPolicy::Optional,
        fields: fields.iter().map(|s| (*s).into()).collect(),
        origin: json!({
            "resource": "team.types.bug",
            "source": "/bundles/team.toml",
            "chain": ["std.types.bug", "team.types.bug"],
        }),
    }
}

fn contracts() -> BTreeMap<String, FieldList> {
    BTreeMap::from([
        ("bug".into(), field_list(&["reproduction", "acceptance"])),
        ("task".into(), field_list(&["request"])),
        ("empty".into(), field_list(&[])),
    ])
}

fn setup() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let opts = StoreOpts {
        default_type: "bug".into(),
        type_fields: Some(contracts()),
        now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
        ..Default::default()
    };
    let store = Store::install(&dir.path().join("trk.db"), opts).unwrap();
    (dir, store)
}

fn answers(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect()
}

fn bug() -> NewIssue {
    NewIssue {
        title: "Keep original author text".into(),
        difficulty: Some("hard".into()),
        // Deliberately not in declaration order.
        answers: Some(answers(&[
            ("acceptance", "Must round trip"),
            ("reproduction", TEXT),
        ])),
        ..Default::default()
    }
}

fn show(store: &Store, id: &str) -> Value {
    store
        .read(None, |c| c.show(id, With::parse("all")))
        .unwrap()
}

fn snapshot(store: &Store) -> Vec<Vec<Vec<SqlValue>>> {
    ["issue", "event", "dep", "actor", "epic", "claim"]
        .iter()
        .map(|table| {
            let mut stmt = store
                .conn()
                .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
                .unwrap();
            let columns = stmt.column_count();
            stmt.query_map([], |r| (0..columns).map(|i| r.get(i)).collect())
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        })
        .collect()
}

#[test]
fn ordered_original_content_round_trips_through_shared_readers_and_backup() {
    let (dir, mut store) = setup();
    let id = store.write(HUMAN, false, |c| c.create(bug())).unwrap();
    let expected = json!({
        "kind": "fields",
        "fields": ["reproduction", "acceptance"],
        "origin": field_list(&[]).origin,
        "answers": {"reproduction": TEXT, "acceptance": "Must round trip"},
    });
    assert_eq!(show(&store, &id)["content"], expected);
    assert_eq!(show(&store, &id)["difficulty"], "hard");
    assert_eq!(show(&store, &id)["description"], "");
    store
        .read(None, |c| {
            let issue = c.issue(&id)?;
            assert_eq!(serde_json::to_value(&issue)?["content"], expected);
            let encoded = serde_json::to_string(&issue)?;
            let decoded: trk_core::model::Issue = serde_json::from_str(&encoded)?;
            assert_eq!(issue, decoded);
            assert_eq!(
                serde_json::to_value(c.issue_view(&issue, With::default())?)?["content"],
                expected
            );
            assert_eq!(
                serde_json::to_value(c.dashboard_detail(&id)?)?["content"],
                expected
            );
            assert_eq!(c.list("", None, None)?[0].content, issue.content);
            assert_eq!(c.events(&id)?[0].payload["content"], expected);
            Ok(())
        })
        .unwrap();

    // Historical reads and unrelated writes never consult today's field list.
    store.opts.type_fields = Some(BTreeMap::new());
    store.opts.known_types.clear();
    store
        .write(HUMAN, false, |c| {
            c.edit(
                &id,
                Edit {
                    title: Some("Still editable after type removal".into()),
                    ..Default::default()
                },
            )?;
            c.note(&id, "Original evidence remains available", None)?;
            c.claim(&id, ClaimOpts::default())?;
            c.close(&id, "done", None, false)
        })
        .unwrap();
    assert_eq!(show(&store, &id)["content"], expected);
    store
        .read(None, |c| {
            let issue = c.issue(&id)?;
            assert_eq!(serde_json::to_value(&issue)?["content"], expected);
            assert_eq!(
                serde_json::to_value(c.issue_view(&issue, With::default())?)?["content"],
                expected
            );
            assert_eq!(
                serde_json::to_value(c.dashboard_detail(&id)?)?["content"],
                expected
            );
            assert_eq!(
                c.list("state=closed", None, None)?[0].content,
                issue.content
            );
            Ok(())
        })
        .unwrap();
    let backup = dir.path().join("export.db");
    store.backup(&backup).unwrap();
    drop(store);
    let reopened = Store::open_read_only(&backup, StoreOpts::default()).unwrap();
    assert_eq!(show(&reopened, &id)["content"], expected);
    assert_eq!(show(&reopened, &id)["state"], "closed");
}

#[test]
fn empty_lists_remain_fields_and_require_no_answers() {
    let (_dir, mut store) = setup();
    store.opts.default_type = "empty".into();
    for explicit in [false, true] {
        for submitted in [None, Some(Vec::new())] {
            let id = store
                .write(HUMAN, false, |c| {
                    c.create(NewIssue {
                        issue_type: explicit.then(|| "empty".into()),
                        answers: submitted,
                        ..bug()
                    })
                })
                .unwrap();
            let content = show(&store, &id)["content"].clone();
            assert_eq!(content["kind"], "fields");
            assert_eq!(content["fields"], json!([]));
            assert_eq!(content["answers"], json!({}));
            assert_eq!(content["origin"], field_list(&[]).origin);
        }
    }
    let before = snapshot(&store);
    assert_eq!(
        store
            .write(HUMAN, false, |c| c.create(NewIssue {
                issue_type: Some("empty".into()),
                answers: Some(answers(&[("description", "not accepted")])),
                ..bug()
            }))
            .unwrap_err()
            .code(),
        Code::InvalidField
    );
    assert_eq!(snapshot(&store), before);
}

#[test]
fn invalid_create_answers_never_write_any_associated_records() {
    let (_dir, mut store) = setup();
    let parent = store.write(HUMAN, false, |c| c.create(bug())).unwrap();
    store
        .write(HUMAN, false, |c| c.create_epic("content", "Content tests"))
        .unwrap();
    let invalid = [
        (None, "missing", json!(["reproduction", "acceptance"])),
        (
            Some(answers(&[])),
            "missing",
            json!(["reproduction", "acceptance"]),
        ),
        (
            Some(answers(&[("reproduction", "reported")])),
            "missing",
            json!(["acceptance"]),
        ),
        (
            Some(answers(&[("reproduction", ""), ("acceptance", "criteria")])),
            "blank",
            json!(["reproduction"]),
        ),
        (
            Some(answers(&[
                ("reproduction", " \n\t\u{2003}"),
                ("acceptance", "criteria"),
            ])),
            "blank",
            json!(["reproduction"]),
        ),
        (
            Some(answers(&[
                ("reproduction", "reported"),
                ("reproduction", "duplicate"),
                ("acceptance", "criteria"),
            ])),
            "duplicate",
            json!(["reproduction"]),
        ),
        (
            Some(answers(&[
                ("reproduction", "reported"),
                ("acceptance", "criteria"),
                ("unknown", "extra"),
            ])),
            "unknown",
            json!(["unknown"]),
        ),
    ];
    for explicit in [false, true] {
        for (submitted, category, names) in &invalid {
            let before = snapshot(&store);
            let error = store
                .write("human:rejected@example.com", false, |c| {
                    c.create(NewIssue {
                        id: Some("0ab7z".into()),
                        issue_type: explicit.then(|| "bug".into()),
                        answers: submitted.clone(),
                        epic: Some("content".into()),
                        blocked_by: vec![parent.clone()],
                        blocks: vec![parent.clone()],
                        followup_of: Some(parent.clone()),
                        ..bug()
                    })
                })
                .unwrap_err();
            assert_eq!(error.code(), Code::InvalidField);
            let error = error.to_json();
            assert_eq!(error["type"], "bug");
            assert_eq!(error[*category], *names);
            assert_eq!(error["allowed"], json!(["reproduction", "acceptance"]));
            assert_eq!(error["origin"], field_list(&[]).origin);
            assert!(error["hint"].as_str().unwrap().contains("resolved fields"));
            assert_eq!(snapshot(&store), before);
        }
    }
    for input in [
        NewIssue {
            description: "cannot substitute description".into(),
            ..bug()
        },
        NewIssue {
            issue_type: Some("inactive".into()),
            ..bug()
        },
    ] {
        let before = snapshot(&store);
        assert_eq!(
            store
                .write(HUMAN, false, |c| c.create(input))
                .unwrap_err()
                .code(),
            Code::InvalidField
        );
        assert_eq!(snapshot(&store), before);
    }
    // A failure after issue/event/membership/first edge insertion also rolls back.
    let before = snapshot(&store);
    assert!(
        store
            .write(HUMAN, false, |c| c.create(NewIssue {
                epic: Some("content".into()),
                blocked_by: vec![parent.clone()],
                blocks: vec![parent],
                ..bug()
            }))
            .is_err()
    );
    assert_eq!(snapshot(&store), before);
}

#[test]
fn edits_validate_current_contract_and_change_type_and_answers_atomically() {
    let (_dir, mut store) = setup();
    let id = store.write(HUMAN, false, |c| c.create(bug())).unwrap();
    let old_content = show(&store, &id)["content"].clone();
    for submitted in [
        None,
        Some(answers(&[])),
        Some(answers(&[("request", "")])),
        Some(answers(&[("request", " \n\t")])),
        Some(answers(&[("request", "one"), ("request", "two")])),
        Some(answers(&[("request", "one"), ("reproduction", TEXT)])),
    ] {
        let before = snapshot(&store);
        assert_eq!(
            store
                .write(HUMAN, false, |c| c.edit(
                    &id,
                    Edit {
                        title: Some("Must not change".into()),
                        priority: Some("P0".into()),
                        issue_type: Some("task".into()),
                        answers: submitted,
                        ..Default::default()
                    }
                ))
                .unwrap_err()
                .code(),
            Code::InvalidField
        );
        assert_eq!(snapshot(&store), before);
    }
    let before = snapshot(&store);
    assert_eq!(
        store
            .write(HUMAN, false, |c| c.edit(
                &id,
                Edit {
                    description: Some(String::new()),
                    ..Default::default()
                }
            ))
            .unwrap_err()
            .code(),
        Code::InvalidField
    );
    assert_eq!(snapshot(&store), before);

    // Answer edits use the then-effective list, not the filing-time list.
    store
        .opts
        .type_fields
        .as_mut()
        .unwrap()
        .insert("bug".into(), field_list(&["new_input"]));
    let before = snapshot(&store);
    assert_eq!(
        store
            .write(HUMAN, false, |c| c.edit(
                &id,
                Edit {
                    answers: bug().answers,
                    ..Default::default()
                }
            ))
            .unwrap_err()
            .code(),
        Code::InvalidField
    );
    assert_eq!(snapshot(&store), before);
    assert_eq!(show(&store, &id)["content"], old_content);

    let changes = store
        .write(HUMAN, false, |c| {
            c.edit(
                &id,
                Edit {
                    issue_type: Some("task".into()),
                    answers: Some(answers(&[("request", "New task\nwith details\n")])),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let now = show(&store, &id);
    assert_eq!(now["type"], "task");
    assert_eq!(now["content"]["fields"], json!(["request"]));
    assert_eq!(
        now["content"]["answers"],
        json!({"request": "New task\nwith details\n"})
    );
    assert_eq!(changes["content"]["from"], old_content);
    assert_eq!(changes["content"]["to"], now["content"]);
    assert_eq!(
        now["events"].as_array().unwrap().last().unwrap()["payload"]["changes"]["content"]["from"],
        old_content
    );
    store.opts.type_fields = None;
    let before = snapshot(&store);
    assert_eq!(
        store
            .write(HUMAN, false, |c| c.edit(
                &id,
                Edit {
                    issue_type: Some("change".into()),
                    ..Default::default()
                }
            ))
            .unwrap_err()
            .code(),
        Code::InvalidField
    );
    assert_eq!(snapshot(&store), before);
}

#[test]
fn legacy_edits_stay_legacy_until_explicit_validated_conversion() {
    let (_dir, mut store) = setup();
    store.opts.type_fields = None;
    store.opts.default_type = "change".into();
    let id = store
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                title: "Legacy issue".into(),
                description: TEXT.into(),
                ..Default::default()
            })
        })
        .unwrap();
    store.opts.type_fields = Some(contracts());
    store.opts.known_types.clear();
    store
        .write(HUMAN, false, |c| {
            c.edit(
                &id,
                Edit {
                    title: Some("An unrelated edit".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(
        show(&store, &id)["content"],
        json!({"kind": "legacy_description", "text": TEXT})
    );
    store
        .write(HUMAN, false, |c| {
            c.edit(
                &id,
                Edit {
                    description: Some(format!("{TEXT}Appended\n")),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let legacy = show(&store, &id)["content"].clone();
    let before = snapshot(&store);
    assert!(
        store
            .write(HUMAN, false, |c| c.edit(
                &id,
                Edit {
                    issue_type: Some("bug".into()),
                    ..Default::default()
                }
            ))
            .is_err()
    );
    assert_eq!(snapshot(&store), before);
    let changes = store
        .write(HUMAN, false, |c| {
            c.edit(
                &id,
                Edit {
                    issue_type: Some("bug".into()),
                    answers: bug().answers,
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(changes["content"]["from"], legacy);
    let converted = show(&store, &id);
    assert_eq!(converted["content"]["kind"], "fields");
    assert_eq!(converted["content"]["answers"]["reproduction"], TEXT);
    assert_eq!(converted["description"], "");
    store
        .opts
        .type_fields
        .as_mut()
        .unwrap()
        .insert("bug".into(), field_list(&[]));
    store
        .write(HUMAN, false, |c| {
            c.edit(
                &id,
                Edit {
                    answers: Some(Vec::new()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(show(&store, &id)["content"]["fields"], json!([]));
}

#[test]
fn historical_content_reads_without_converting_descriptions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.db");
    let store = Store::install(&path, StoreOpts::default()).unwrap();
    let conn = store.conn();
    conn.execute(
        "INSERT INTO actor(id, kind, first_seen) VALUES (?1, 'human', '2026-11-20T10:00:00Z')",
        [HUMAN],
    )
    .unwrap();
    conn.execute("INSERT INTO issue(id, title, description, type, created_by, created_at, updated_at) VALUES ('trk-old', 'Historical', ?1, 'removed-type', ?2, '2026-11-20T10:00:00Z', '2026-11-20T10:00:00Z')", [TEXT, HUMAN]).unwrap();
    drop(store);
    let mut store = Store::open(
        &path,
        StoreOpts {
            type_fields: Some(contracts()),
            ..Default::default()
        },
    )
    .unwrap();
    let issue = store.read(None, |c| c.issue("trk-old")).unwrap();
    assert_eq!(issue.description, TEXT);
    assert_eq!(
        issue.content,
        IssueContent::LegacyDescription { text: TEXT.into() }
    );
    assert_eq!(
        show(&store, "trk-old")["content"],
        json!({"kind": "legacy_description", "text": TEXT})
    );
    store
        .write(HUMAN, false, |c| {
            c.edit(
                "trk-old",
                Edit {
                    priority: Some("P1".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let raw: (String, Option<String>) = store
        .conn()
        .query_row(
            "SELECT description, content FROM issue WHERE id = 'trk-old'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(raw, (TEXT.into(), None));
    assert_eq!(
        store
            .read(None, |c| c.dashboard_detail("trk-old"))
            .unwrap()
            .content,
        issue.content
    );
    store
        .read(None, |c| {
            assert_eq!(c.list("", None, None)?[0].content, issue.content);
            assert_eq!(
                serde_json::to_value(c.issue_view(&issue, With::default())?)?["content"],
                json!({"kind": "legacy_description", "text": TEXT})
            );
            Ok(())
        })
        .unwrap();
    drop(store);
    let reopened = Store::open_read_only(&path, StoreOpts::default()).unwrap();
    assert_eq!(show(&reopened, "trk-old")["content"]["text"], TEXT);
}
