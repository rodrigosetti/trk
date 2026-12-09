//! Count actual FTS document writes, not just successful search queries.

use rusqlite::Connection;
use trk_core::ops::{ClaimOpts, Edit, NewIssue, WaitOpts};
use trk_core::{State, Store, StoreOpts};

const HUMAN: &str = "human:alice@example.com";
const AGENT: &str = "agent:omp:fts";
const ID: &str = "trk-fts";

fn setup(mode: &str) -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let path = dir.path().join("trk.db");
    if matches!(mode, "v26" | "v27") {
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
        conn.execute_batch(include_str!("fixtures/schema_v26.sql"))
            .unwrap();
        conn.execute_batch(
            r#"INSERT INTO actor(id, kind, first_seen)
             VALUES ('human:alice@example.com', 'human', '2026-12-09T00:00:00Z');
             INSERT INTO issue(id, title, description, created_by, created_at, updated_at)
             VALUES ('trk-fts', 'quartz', 'cobalt', 'human:alice@example.com',
                     '2026-12-09T00:00:00Z', '2026-12-09T00:00:00Z');
             INSERT INTO event(issue_id, actor, at, op, payload)
             VALUES ('trk-fts', 'human:alice@example.com', '2026-12-09T00:00:00Z',
                     'note', '{"body":"saffron"}');"#,
        )
        .unwrap();
        if mode == "v27" {
            conn.execute_batch(include_str!("../src/migration_v27.sql"))
                .unwrap();
        }
        conn.pragma_update(None, "user_version", if mode == "v26" { 26 } else { 27 })
            .unwrap();
    }
    let mut store = Store::install(&path, StoreOpts::default()).unwrap();
    if matches!(mode, "fresh" | "baseline") {
        store
            .write(HUMAN, false, |c| {
                c.create(NewIssue {
                    id: Some(ID.into()),
                    title: "quartz".into(),
                    description: "cobalt".into(),
                    ..Default::default()
                })?;
                c.note(ID, "saffron", None)
            })
            .unwrap();
    }
    if mode == "baseline" {
        // Use the shipped old trigger verbatim against the same workload/store.
        let old = Connection::open_in_memory().unwrap();
        old.execute_batch(include_str!("fixtures/schema_v26.sql"))
            .unwrap();
        let trigger: String = old
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name = 'issue_fts_update'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        store
            .conn()
            .execute_batch(&format!("DROP TRIGGER issue_fts_update; {trigger}"))
            .unwrap();
    }
    // FTS5's content shadow table stores one row per indexed document. These
    // temporary observers count real INSERT/DELETE operations, including a
    // delete/reinsert that leaves the final search rows unchanged.
    store
        .conn()
        .execute_batch(
            "CREATE TEMP TABLE fts_writes(source TEXT, op TEXT);
             CREATE TEMP TRIGGER count_fts_insert AFTER INSERT ON main.search_content BEGIN
               INSERT INTO fts_writes VALUES (NEW.c1, 'insert');
             END;
             CREATE TEMP TRIGGER count_fts_delete AFTER DELETE ON main.search_content BEGIN
               INSERT INTO fts_writes VALUES (OLD.c1, 'delete');
             END;",
        )
        .unwrap();
    (dir, store)
}

fn matches(store: &Store, word: &str) -> bool {
    let issues = store
        .read(None, |c| c.list(&format!("text~{word}"), None, None))
        .unwrap();
    issues.iter().any(|issue| issue.id == ID)
}

fn measure(store: &mut Store, mode: &str, op: &str, expected: i64, f: impl FnOnce(&mut Store)) {
    store.conn().execute("DELETE FROM fts_writes", []).unwrap();
    f(store);
    let (inserts, deletes): (i64, i64) = store
        .conn()
        .query_row(
            "SELECT count(*) FILTER (WHERE op = 'insert'),
                    count(*) FILTER (WHERE op = 'delete')
             FROM fts_writes WHERE source = 'issue'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    println!("{mode} {op}: issue FTS inserts={inserts} deletes={deletes}");
    assert_eq!((inserts, deletes), (expected, expected), "{mode} {op}");
}

fn workload(mode: &str) {
    let (_dir, mut store) = setup(mode);
    for word in ["quartz", "cobalt", "saffron"] {
        assert!(matches(&store, word), "{mode}: preserved {word}");
    }
    let rewrites = i64::from(mode == "baseline");
    measure(&mut store, mode, "claim", rewrites, |s| {
        s.write(AGENT, false, |c| c.claim(ID, ClaimOpts::default()))
            .unwrap();
    });
    measure(&mut store, mode, "release", rewrites, |s| {
        s.write(AGENT, false, |c| c.release_claim(ID, false, None))
            .unwrap();
    });
    store
        .write(AGENT, false, |c| {
            c.claim(
                ID,
                ClaimOpts {
                    host: Some(trk_core::system::hostname().unwrap().into()),
                    terminal: Some("terminal".into()),
                    launcher: Some("launcher".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    measure(&mut store, mode, "wait", rewrites, |s| {
        s.write(AGENT, false, |c| {
            c.wait(
                ID,
                WaitOpts {
                    reason: Some("Decision".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    });
    measure(&mut store, mode, "resume", rewrites, |s| {
        s.write(HUMAN, false, |c| {
            c.resume(
                ID,
                c.session_claim(ID)?.unwrap().id,
                c.issue_revision(ID)?,
                "Continue",
                false,
            )
        })
        .unwrap();
    });
    measure(&mut store, mode, "close", rewrites, |s| {
        s.write(AGENT, false, |c| c.close(ID, "done", None, false))
            .unwrap();
    });
    assert_eq!(
        store.read(None, |c| c.issue(ID)).unwrap().state,
        State::Closed
    );
    measure(&mut store, mode, "title edit", 1, |s| {
        s.write(HUMAN, false, |c| {
            c.edit(
                ID,
                Edit {
                    title: Some("zircon".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    });
    assert!(!matches(&store, "quartz"));
    assert!(matches(&store, "zircon"));
    assert!(matches(&store, "cobalt"));
    measure(&mut store, mode, "description edit", 1, |s| {
        s.write(HUMAN, false, |c| {
            c.edit(
                ID,
                Edit {
                    description: Some("indigo".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    });
    assert!(!matches(&store, "cobalt"));
    assert!(matches(&store, "indigo"));
    assert!(matches(&store, "zircon"));
    measure(&mut store, mode, "unchanged text SQL", rewrites, |s| {
        s.conn()
            .execute(
                "UPDATE issue SET title = title, description = description WHERE id = ?1",
                [ID],
            )
            .unwrap();
    });
    measure(&mut store, mode, "note", 0, |s| {
        s.write(HUMAN, false, |c| c.note(ID, "vermillion", None))
            .unwrap();
    });
    let note_inserts: i64 = store
        .conn()
        .query_row(
            "SELECT count(*) FROM fts_writes WHERE source = 'note' AND op = 'insert'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(note_inserts, 1);
    assert!(matches(&store, "vermillion"));
    assert!(matches(&store, "saffron"));
}

#[test]
fn baseline_lifecycle_fts_writes() {
    workload("baseline");
}

#[test]
fn fresh_lifecycle_fts_writes() {
    workload("fresh");
}

#[test]
fn upgraded_v26_lifecycle_fts_writes() {
    workload("v26");
}

#[test]
fn upgraded_v27_lifecycle_fts_writes() {
    workload("v27");
}
