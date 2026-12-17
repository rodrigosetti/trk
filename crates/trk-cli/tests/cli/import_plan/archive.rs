use super::*;

const LEGACY: &str = r#" { "wait_id":"retired", "revision":20, "kind":"legacy_shell",
    "condition":"touch replayed", "pending_work":"  café 雪  ", "original_claim":{"id":7} } "#;
const RESULT: &str =
    r#" { "result_id":"old-result", "wait_id":"retired", "exit":0, "output":"  雪\n" } "#;
const PROBE: &str = r#"[42,"old","old","2026-01-03","kill(pid, 0): ESRCH"]"#;

// Start with the historical ALTER chain, including its original note view.
// Reproduce the offline split before applying the ordinary v29 migration.
fn archived(e: &Env, name: &str, watchers: bool, validation: bool) -> PathBuf {
    let path = project_with_schema(
        e.dir.path(),
        name,
        false,
        include_str!("../../../../../scripts/fixtures/schema_v25.sql"),
    );
    history(&path, name);
    let db = Connection::open(path.join(".trk/trk.db")).unwrap();
    db.execute_batch(r#"
        PRAGMA foreign_keys=OFF;
        INSERT INTO event VALUES
          (16,'app-4kq','human:test','2026-01-02','wait','{"wait_id":"retired","condition":"touch replayed"}'),
          (17,'app-4kq','human:test','2026-01-02','note','{"body":"old session","gc_session":{"claim":7,"terminal":"old","host":"old","backend":"hc"}}'),
          (18,'app-4kq','human:test','2026-01-02','set','{"launch_delivery":{"run_id":"run-1","launcher_output":"run-1","warnings":[],"briefing_sent":false}}');
        INSERT INTO claim(id,issue_id,actor,claimed_at,released_at,release_reason)
          VALUES (8,'app-4kq','human:test','2026-01-03','2026-01-04','closed');
        INSERT INTO event VALUES
          (3,'app-4kq','human:test','2026-01-01','release','{"claim":7}'),
          (4,'app-4kq','human:test','2026-01-01','note','{"body":"resume"}'),
          (5,'app-4kq','human:test','2026-01-01','claim','{"claim":7,"restoration_cause":{"kind":"chat_resume","event":4,"wait_revision":3,"message":"old"}}'),
          (6,'app-4kq','human:test','2026-01-01','release','{"claim":7}'),
          (7,'app-4kq','human:test','2026-01-01','check','{"result":"failed"}'),
          (8,'app-4kq','human:test','2026-01-01','claim','{"claim":7,"restoration_cause":{"kind":"condition","event":7,"wait_revision":6,"result":"failed"}}'),
          (20,'app-4kq','human:test','2026-01-02','release','{"claim":7}'),
          (21,'app-4kq','human:test','2026-01-03','check','{"result":"failed"}'),
          (22,'app-4kq','human:test','2026-01-03','claim','{"claim":8,"restoration_cause":{"kind":"condition","wait_revision":20,"result":"failed","wait_id":"retired","result_id":"old-result","condition":"touch replayed","event":21}}');
        INSERT INTO wait_delivery SELECT 23,8,payload->'restoration_cause','delivered','old delivery' FROM event WHERE seq=22;
        INSERT INTO event SELECT event_id,'app-4kq','human:test','2026-01-03','note',
          json_object('body','Delivered','wait_delivery',json_object('claim',claim_id,'status',status,'detail',detail,'cause',json(cause))) FROM wait_delivery;
        UPDATE issue SET last_check_exit=0 WHERE id='app-4kq';
        CREATE TEMP TABLE original AS SELECT type,name,tbl_name,sql FROM main.sqlite_schema;
    "#).unwrap();
    db.execute(
        "INSERT INTO accepted_wait VALUES('retired','app-4kq',20,7,?)",
        [LEGACY],
    )
    .unwrap();
    db.execute(
        "INSERT INTO legacy_wait_result VALUES('old-result','retired',?)",
        [RESULT],
    )
    .unwrap();
    db.execute_batch(include_str!(
        "../../../../trk-core/tests/fixtures/schema25_archive.sql"
    ))
    .unwrap();
    db.execute_batch(
        "
        INSERT INTO schema25_object SELECT * FROM original;
        INSERT INTO schema25_issue_wait SELECT id,waiting_check,last_check_exit FROM issue;
        INSERT INTO schema25_accepted_wait SELECT * FROM accepted_wait;
        INSERT INTO schema25_legacy_wait_result SELECT * FROM legacy_wait_result;
        INSERT INTO schema25_gate_result SELECT * FROM gate_result;
        DELETE FROM accepted_wait WHERE wait_id='retired';
        ALTER TABLE issue ADD COLUMN tags TEXT NOT NULL DEFAULT '[]'
          CHECK (json_valid(tags) AND json_type(tags) = 'array');
    ",
    )
    .unwrap();
    db.execute_batch(include_str!("../../../../trk-core/src/migration_v27.sql"))
        .unwrap();
    db.execute_batch(include_str!("../../../../trk-core/src/migration_v28.sql"))
        .unwrap();
    db.execute_batch("PRAGMA user_version=28;").unwrap();
    if watchers {
        db.execute_batch("CREATE TABLE schema25_check_watch AS SELECT * FROM check_watch WHERE 0;
            INSERT INTO schema25_check_watch(pid,host,started_at,heartbeat_at)
              VALUES(42,'old','2026-01-01','2026-01-02');
            CREATE TABLE schema25_watcher_probe (
                    pid INTEGER NOT NULL, host TEXT NOT NULL, local_host TEXT NOT NULL,
                    checked_at TEXT NOT NULL, probe TEXT NOT NULL, PRIMARY KEY(pid,host));
            INSERT INTO schema25_watcher_probe VALUES(42,'old','old','2026-01-03','kill(pid, 0): ESRCH');").unwrap();
    }
    let tables = db.prepare("SELECT name FROM pragma_table_list WHERE schema='main' AND type='table' AND name NOT GLOB 'sqlite_*'").unwrap()
        .query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<Vec<String>>>().unwrap();
    for table in tables {
        if !validation && !table.starts_with("schema25_") {
            continue;
        }
        let reason = if validation {
            "schema25 validation copy is read-only; never activate"
        } else {
            "schema25 migration history is immutable"
        };
        for op in ["insert", "update", "delete"] {
            db.execute_batch(&format!(r#"CREATE TRIGGER "schema25_seal_{table}_{op}" BEFORE {} ON "{table}" BEGIN SELECT RAISE(ABORT, '{reason}'); END;"#, op.to_uppercase())).unwrap();
        }
    }
    if watchers {
        db.execute_batch(include_str!("../../../../trk-core/src/migration_v29.sql"))
            .unwrap();
        db.execute_batch("PRAGMA user_version=29;").unwrap();
    }
    path
}

#[test]
fn offline_history_is_mapped_but_never_revived_and_rolls_back_intact() {
    let e = Env::new();
    let a = archived(&e, "self-host", true, false);
    let b = archived(&e, "offline", false, false);
    let before = [snapshot(&a), snapshot(&b)];
    let report = build(&e, &[&a, &b], "review");
    let file = manifest(&e, "review");
    let counts = &source(&report, &a)["inventory"]["counts"];
    assert_eq!(counts["schema25_check_watch"], 1);
    assert_eq!(counts["schema25_watcher_probe"], 1);
    assert_eq!(counts["schema25_accepted_wait"], 2);
    assert_eq!(counts["schema25_legacy_wait_result"], 1);
    assert_eq!(counts["check_watch"], 0);
    assert_eq!(report["dependencies"].as_array().unwrap().len(), 2);
    let retired = |path: &Path| keys(&report, path)["schema25_accepted_wait"]["retired"].clone();
    assert_ne!(retired(&a), retired(&b));
    e.ok(&["import", "activate", &file]);
    {
        let db = Connection::open_with_flags(
            e.trk_dir().join("trk.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let original = |token: &str, kind: &str, old: &str| {
            db.query_row("SELECT original FROM import_mapping WHERE source_token=? AND entity_kind=? AND old_key=?", [token,kind,old], |r| r.get::<_,Vec<u8>>(0)).unwrap()
        };
        let token = |path: &Path| source(&report, path)["token"].as_str().unwrap();
        assert_eq!(
            original(token(&a), "schema25_watcher_probe", r#"[42,"old"]"#),
            PROBE.as_bytes()
        );
        assert_eq!(
            original(token(&a), "schema25_check_watch", r#"[42,"old"]"#),
            br#"[42,"old","2026-01-01","2026-01-02",null,null,null,null,null,null]"#
        );
        for path in [&a, &b] {
            let k = keys(&report, path);
            let token = token(path);
            assert_eq!(
                original(token, "schema25_accepted_wait", "retired"),
                LEGACY.as_bytes()
            );
            assert_eq!(
                original(token, "schema25_legacy_wait_result", "old-result"),
                RESULT.as_bytes()
            );
            assert_eq!(
                original(token, "schema25_issue_wait", "app-4kq"),
                br#"["app-4kq",null,0]"#
            );
            assert_eq!(
                original(token, "schema25_gate_result", "result-1"),
                original(token, "gate_result", "result-1")
            );
            assert_eq!(
                k["schema25_accepted_wait"]["wait-1"],
                k["accepted_wait"]["wait-1"]
            );
            let event = |seq: &str| -> Value {
                let text: String = db
                    .query_row(
                        "SELECT payload FROM event WHERE seq=? AND issue_id=?",
                        rusqlite::params![
                            number(&k["event"][seq]),
                            k["issue"]["app-4kq"].as_str().unwrap()
                        ],
                        |r| r.get(0),
                    )
                    .unwrap();
                serde_json::from_str(&text).unwrap()
            };
            assert_eq!(event("16")["wait_id"], retired(path));
            assert_eq!(event("17")["gc_session"]["claim"], number(&k["claim"]["7"]));
            assert_eq!(event("18")["launch_delivery"]["run_id"], k["run"]["run-1"]);
            assert_eq!(event("18")["launch_delivery"]["launcher_output"], "run-1");
            assert_eq!(
                event("5")["restoration_cause"]["event"],
                number(&k["event"]["4"])
            );
            assert_eq!(
                event("8")["restoration_cause"]["wait_revision"],
                number(&k["event"]["6"])
            );
            let cause = &event("22")["restoration_cause"];
            assert_eq!(cause["wait_id"], retired(path));
            assert_eq!(
                cause["result_id"],
                k["schema25_legacy_wait_result"]["old-result"]
            );
            assert_eq!(cause["event"], number(&k["event"]["21"]));
            assert_eq!(cause["wait_revision"], number(&k["event"]["20"]));
            assert_eq!(cause["condition"], "touch replayed");
            assert_eq!(&event("23")["wait_delivery"]["cause"], cause);
            let delivered: String = db
                .query_row(
                    "SELECT cause FROM wait_delivery WHERE event_id=? AND claim_id=?",
                    [number(&k["event"]["23"]), number(&k["claim"]["8"])],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(&serde_json::from_str::<Value>(&delivered).unwrap(), cause);
            assert_eq!(
                original(token, "event", "16"),
                br#"{"wait_id":"retired","condition":"touch replayed"}"#
            );
            assert!(
                !db.prepare("SELECT 1 FROM accepted_wait WHERE issue_id=?")
                    .unwrap()
                    .exists([k["issue"]["app-4kq"].as_str().unwrap()])
                    .unwrap()
            );
            assert!(!path.join("replayed").exists());
        }
        assert!(!db.prepare("SELECT 1 FROM check_watch UNION ALL SELECT 1 FROM run_session UNION ALL SELECT 1 FROM sqlite_schema WHERE name GLOB 'schema25_*'").unwrap().exists([]).unwrap());
    }
    assert_eq!(e.ok(&["list", "due"]), json!([]));
    assert_eq!(
        e.ok(&["import", "rollback", &file])["status"],
        "rolled_back"
    );
    assert_eq!(before, [snapshot(&a), snapshot(&b)]);
    assert_eq!(e.ok(&["list"]), json!([]));
}

#[test]
fn only_complete_offline_archives_qualify_and_ownership_still_blocks() {
    let e = Env::new();
    for (name, sql, reason) in [
        ("validation", "", "unsupported SQLite schema shape"),
        ("unknown", "CREATE TABLE schema25_extra(payload TEXT)", "unsupported SQLite schema shape"),
        ("missing", "DROP TRIGGER schema25_seal_schema25_check_watch_insert", "unsupported SQLite schema shape"),
        ("damaged", "DROP TRIGGER schema25_seal_schema25_watcher_probe_delete;
          CREATE TRIGGER schema25_seal_schema25_watcher_probe_delete BEFORE DELETE ON schema25_watcher_probe BEGIN SELECT 1; END", "unexpected definition"),
        ("view", "DROP VIEW note; CREATE VIEW note AS SELECT seq FROM event", "unexpected definition"),
        ("live", "INSERT INTO check_watch(pid,host,started_at,heartbeat_at) VALUES(43,'live','now','now')", "queue observer"),
        ("lineage", "INSERT INTO event VALUES(19,'web-4kq','human:test','now','wait','{\"wait_id\":\"retired\"}')", "archived event/wait lineage mismatch"),
        ("unresolved", "INSERT INTO event VALUES(19,'app-4kq','human:test','now','wait','{\"wait_id\":\"unknown\"}')", "unresolved wait_id"),
        ("wake", "INSERT INTO event VALUES(19,'app-4kq','human:test','now','note','{\"body\":\"never\",\"resume\":{\"wait_id\":\"retired\"}}')", "unresolved resume/wait_id"),
        ("wrong-result", r#"INSERT INTO event VALUES(24,'web-4kq','human:test','now','claim','{"restoration_cause":{"kind":"condition","event":21,"wait_revision":20,"wait_id":"retired","result_id":"old-result"}}')"#, "invalid historical restoration"),
        ("unbound", "DELETE FROM wait_delivery", "unbound historical delivery"),
    ] {
        let path = archived(&e, name, true, name == "validation");
        Connection::open(path.join(".trk/trk.db")).unwrap().execute_batch(sql).unwrap();
        let review = format!("review-{name}");
        unchanged(&e, &[&path], || {
            let p = plan(&e, &[&path], &review);
            assert_eq!(p["status"], "inspection_only", "{name}");
            assert!(p["blockers"].to_string().contains(reason), "{name}: {}", p["blockers"]);
            if name == "live" {
                assert_eq!(source(&p, &path)["inventory"]["counts"]["check_watch"], 1);
                assert!(keys(&p, &path)["schema25_accepted_wait"]["retired"].is_string());
            }
            e.err(&["import", "apply", &manifest(&e, &review)], 4, "invalid_state");
        });
    }
}
