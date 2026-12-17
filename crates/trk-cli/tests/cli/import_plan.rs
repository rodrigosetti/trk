use super::upgrade::snapshot;
use super::*;
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use trk_core::provenance::ImportMapping;

#[path = "import_plan/apply.rs"]
mod apply;
#[path = "import_plan/publication.rs"]
mod publication;

fn project(root: &Path, name: &str, git: bool) -> PathBuf {
    project_with_schema(
        root,
        name,
        git,
        concat!(
            include_str!("../../../trk-core/tests/fixtures/schema_v26.sql"),
            "\nPRAGMA user_version=26;"
        ),
    )
}

fn project_with_schema(root: &Path, name: &str, git: bool, schema: &str) -> PathBuf {
    let path = root.join(name);
    let dir = path.join(".trk");
    fs::create_dir_all(&dir).unwrap();
    if git {
        assert!(
            StdCommand::new("git")
                .args(["init", "-q", "-b", "main"])
                .current_dir(&path)
                .status()
                .unwrap()
                .success()
        );
    }
    let db = Connection::open(dir.join("trk.db")).unwrap();
    db.execute_batch(schema).unwrap();
    db.execute_batch(r#"
        INSERT INTO actor(id,kind,first_seen) VALUES ('human:test','human','2026-01-01');
        INSERT INTO epic(name,created_by,created_at) VALUES ('shared','human:test','2026-01-01');
        INSERT INTO issue(id,title,state,closed_at,close_reason,type,created_by,created_at,updated_at,epic)
        VALUES ('app-4kq','First','closed','2026-01-01','done','change','human:test','2026-01-01','2026-01-01','shared'),
               ('web-4kq','Second','closed','2026-01-01','done','change','human:test','2026-01-01','2026-01-01','shared');
        INSERT INTO dep VALUES ('app-4kq','web-4kq','human:test','2026-01-01');
        INSERT INTO claim(id,issue_id,actor,claimed_at,released_at,release_reason) VALUES (7,'app-4kq','human:test','2026-01-01','2026-01-01','closed');
        INSERT INTO event(seq,issue_id,actor,at,op,payload) VALUES
        (9,'app-4kq','human:test','2026-01-01','note','{"body":"historical text"}'),
        (11,'app-4kq','human:test','2026-01-01','note','{"body":"correction","amends":9}');
    "#).unwrap();
    db.execute("UPDATE issue SET title=?1 WHERE id='app-4kq'", [name])
        .unwrap();
    db.execute("INSERT INTO event(seq,issue_id,actor,at,op,payload) VALUES(1,'app-4kq','human:test','2026-01-01','create',json_object('title',?1))",[name]).unwrap();
    path.canonicalize().unwrap()
}

fn plan(e: &Env, paths: &[&Path], name: &str) -> Value {
    let output = e.dir.path().join(name);
    let mut args = vec!["import", "plan"];
    args.extend(paths.iter().map(|p| p.to_str().unwrap()));
    args.extend(["--output", output.to_str().unwrap()]);
    let report = e.ok(&args);
    let file = |name: &str| {
        serde_json::from_slice::<Value>(&fs::read(output.join(name)).unwrap()).unwrap()
    };
    assert_eq!(report, file("plan.json"));
    assert_eq!(report["mappings"], file("mappings.json"));
    assert_eq!(fs::read_dir(output).unwrap().count(), 2);
    report
}

fn source<'a>(report: &'a Value, path: &Path) -> &'a Value {
    report["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["root"] == json!(path))
        .unwrap_or_else(|| panic!("missing {}: {}", path.display(), report["blockers"]))
}

#[test]
fn wal_inventory_reserves_namespaces_without_mutating_trackers() {
    let e = Env::new();
    e.create(&["Existing", "--id", "00001"]);
    e.ok(&["epic", "create", "shared", "-d", "Destination epic"]);
    let a = project(e.dir.path(), "a", true);
    let b = project(e.dir.path(), "b", false);
    let db = Connection::open(a.join(".trk/trk.db")).unwrap();
    db.execute_batch(r#"PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
        INSERT INTO event VALUES (12,'app-4kq','human:test','2026-01-02','note','{"body":"../b:app-4kq"}');
        INSERT INTO event VALUES (13,'web-4kq','human:test','2026-01-02','create','{"followup_of":"../b:web-4kq"}');"#).unwrap();
    let dest = Connection::open(e.trk_dir().join("trk.db")).unwrap();
    dest.execute_batch("PRAGMA wal_autocheckpoint=0; INSERT INTO event(issue_id,actor,at,op,payload) VALUES ('00001','human:alice@example.com','2026-01-01','note','{}');").unwrap();
    let before = [snapshot(&a), snapshot(&b), snapshot(&e.trk_dir())];
    let p = plan(&e, &[&a, &b], "first");
    let repeated = plan(&e, &[&b, &a], "second");
    assert_eq!(p["mappings"], repeated["mappings"]);
    assert_eq!(
        p["destination"]["input_fingerprint"],
        repeated["destination"]["input_fingerprint"]
    );
    assert_eq!(before, [snapshot(&a), snapshot(&b), snapshot(&e.trk_dir())]);
    assert_eq!(p["destination"]["contains_work"], true);
    assert_eq!(p["status"], "review", "{}", p["blockers"]);
    let sa = source(&p, &a);
    let sb = source(&p, &b);
    assert_eq!(sa["inventory"]["states"]["closed"], 2);
    assert!(sa["repository_id"].is_string());
    assert_eq!(sb["association"], "non_git");
    assert!(sb["repository_id"].is_null());
    let keys = |s: &Value| &p["mappings"][s["token"].as_str().unwrap()];
    let (ka, kb) = (keys(sa), keys(sb));
    let candidates = p["ambiguous_issues"]["app-4kq"].as_array().unwrap();
    assert!(candidates.contains(&sa["token"]) && candidates.contains(&sb["token"]));
    assert_eq!(ka["source_path"]["../b"], sb["token"]);
    assert_ne!(ka["epic"]["shared"], kb["epic"]["shared"]);
    assert_ne!(ka["epic"]["shared"], "shared");
    assert_ne!(ka["claim"]["7"], kb["claim"]["7"]);
    assert_ne!(ka["event"]["9"], kb["event"]["9"]);
    let mut seen = BTreeSet::new();
    for k in [ka, kb] {
        for old in ["app-4kq", "web-4kq"] {
            let id = k["issue"][old].as_str().unwrap();
            assert!(
                id.len() >= 5
                    && id
                        .chars()
                        .all(|c| "0123456789abcdefghjkmnpqrstvwxyz".contains(c))
            );
            assert!(id != "00001" && seen.insert(id));
        }
        let seq = |old: &str| k["event"][old].as_str().unwrap().parse::<i64>().unwrap();
        assert!(
            seq("9")
                > p["destination"]["inventory"]["counts"]["event"]
                    .as_i64()
                    .unwrap()
                && seq("9") < seq("11")
        );
        assert!(
            p["references"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["field"] == "amends" && r["destination_key"] == k["event"]["9"])
        );
        assert!(
            p["dependencies"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["blocker"] == k["issue"]["app-4kq"]
                    && r["blocked"] == k["issue"]["web-4kq"])
        );
    }
    assert!(
        p["references"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["field"] == "followup_of" && r["destination_key"] == kb["issue"]["web-4kq"])
    );
    e.err(
        &[
            "import",
            "plan",
            a.to_str().unwrap(),
            "--output",
            e.dir.path().join("first").to_str().unwrap(),
        ],
        2,
        "bad_args",
    );
    e.err(
        &[
            "import",
            "plan",
            a.to_str().unwrap(),
            "--output",
            a.join(".trk/new").to_str().unwrap(),
        ],
        2,
        "bad_args",
    );
    assert!(!a.join(".trk/new").exists());
    drop(db);
    drop(dest);
    let collision = ka["issue"]["app-4kq"].as_str().unwrap();
    e.create(&["Reserve the first proposal", "--id", collision]);
    let newer = plan(&e, &[&a], "collision");
    assert_ne!(
        p["destination"]["fingerprint"],
        newer["destination"]["fingerprint"]
    );
    assert_eq!(source(&newer, &a)["fingerprint"], sa["fingerprint"]);
    assert_ne!(
        newer["mappings"][sa["token"].as_str().unwrap()]["issue"]["app-4kq"],
        collision
    );
}

#[test]
fn prior_imports_are_translated_never_appended_or_retargeted() {
    let e = Env::new();
    let a = project(e.dir.path(), "old", false);
    let initial = plan(&e, &[&a], "review");
    let source_a = source(&initial, &a);
    let token = source_a["token"].as_str().unwrap();
    let keys = &initial["mappings"][token];
    let mut mappings = Vec::new();
    for kind in ["issue", "source_root", "source_history", "source_inputs"] {
        for (key, new) in keys[kind].as_object().unwrap() {
            if kind == "issue" {
                e.create(&["Imported", "--id", new.as_str().unwrap()]);
            }
            mappings.push(ImportMapping {
                entity_kind: kind.into(),
                old_key: key.clone(),
                destination_key: new.as_str().unwrap().into(),
                original: None,
            });
        }
    }
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    store
        .write("human:test", false, |c| {
            c.record_import(token, source_a["fingerprint"].as_str().unwrap(), &mappings)
        })
        .unwrap();
    drop(store);
    let same = plan(&e, &[&a], "repeat");
    assert_eq!(source(&same, &a)["status"], "already_imported");
    assert_eq!(same["mappings"][token]["issue"], keys["issue"]);
    assert_eq!(
        e.ok(&["import", "lookup", "app-4kq", "--source", token])["id"],
        keys["issue"]["app-4kq"]
    );
    let copy = project(e.dir.path(), "copy", false);
    fs::copy(a.join(".trk/trk.db"), copy.join(".trk/trk.db")).unwrap();
    let copied = plan(&e, &[&copy], "copied");
    assert_eq!(source(&copied, &copy)["status"], "reconcile");
    assert_eq!(copied["status"], "inspection_only");
    let addition = project(e.dir.path(), "addition", false);
    Connection::open(addition.join(".trk/trk.db")).unwrap().execute_batch(r#"INSERT INTO event VALUES(12,'web-4kq','human:test','2026-01-01','create','{"followup_of":"../old:app-4kq"}');"#).unwrap();
    let later = plan(&e, &[&addition], "later");
    assert_eq!(later["status"], "review", "{}", later["blockers"]);
    assert!(
        later["references"].as_array().unwrap().iter().any(
            |r| r["field"] == "followup_of" && r["destination_key"] == keys["issue"]["app-4kq"]
        )
    );
    Connection::open(a.join(".trk/trk.db"))
        .unwrap()
        .execute_batch("UPDATE issue SET title='divergent'")
        .unwrap();
    let changed = plan(&e, &[&a], "changed");
    assert_eq!(source(&changed, &a)["status"], "diverged");
    assert_eq!(changed["status"], "inspection_only");
    assert_eq!(changed["mappings"][token]["issue"], keys["issue"]);
}

#[test]
fn ownership_recovery_cycles_and_unresolved_edges_are_inspection_only() {
    let e = Env::with_install(true);
    let a = project(e.dir.path(), "broken", false);
    let dir = a.join(".trk");
    let op = dir.join("checks/operations/wait-1");
    fs::create_dir_all(&op).unwrap();
    fs::write(
        op.join("operation.json"),
        r#"{"stage":"publishing","operation_id":"first"}"#,
    )
    .unwrap();
    fs::write(a.join(".git"), "gitdir: ../missing").unwrap();
    let db = Connection::open(dir.join("trk.db")).unwrap();
    db.execute_batch(r#"PRAGMA foreign_keys=OFF;
        UPDATE issue SET state='claimed',closed_at=NULL,close_reason=NULL WHERE id='app-4kq';
        INSERT INTO claim(id,issue_id,actor,claimed_at,run_id,authority_generation) VALUES (8,'app-4kq','human:test','2026-01-01','r',1);
        INSERT INTO run(id,issue_id,actor,authority_generation,current_claim,phase,created_at) VALUES ('r','app-4kq','human:test',1,8,'started','2026-01-01');
        INSERT INTO run_session VALUES ('r',100,'birth','local',0);
        UPDATE issue SET state='waiting',waiting_check='never-run',closed_at=NULL,close_reason=NULL WHERE id='web-4kq';
        INSERT INTO accepted_wait VALUES ('wait-1','web-4kq',1,NULL,'{"kind":"gated"}');
        INSERT INTO dep VALUES ('web-4kq','app-4kq','human:test','2026-01-01');
        INSERT INTO dep VALUES ('../absent:app-4kq','web-4kq','human:test','2026-01-01');
        UPDATE queue_setting SET enabled=1;
        INSERT INTO worker_setting(name,enabled) VALUES ('build',1);
        INSERT INTO event VALUES(12,'app-4kq','human:test','2026-01-01','note','{"gate_attempt":{"wait_id":"wait-1","attempt_id":"never-finished"}}');"#).unwrap();
    drop(db);
    let before = snapshot(&a);
    let p = plan(&e, &[&a], "blocked");
    assert_eq!(snapshot(&a), before);
    assert_eq!(source(&p, &a)["association"], "missing_checkout");
    assert_eq!(p["status"], "inspection_only");
    let errors = p["blockers"].to_string();
    for expected in [
        "live claim",
        "live run",
        "executable wait",
        "enabled worker",
        "enabled queue",
        "recoverable session",
        "publication recovery",
        "missing checkout",
        "interrupted gate attempt",
        "blocker cycle",
        "unresolved dependency",
        "foreign key",
        "inconsistent accepted wait",
    ] {
        assert!(errors.contains(expected), "missing {expected}: {errors}");
    }
    assert_eq!(p["dependencies"].as_array().unwrap().len(), 3);
    assert!(
        p["dependencies"]
            .as_array()
            .unwrap()
            .iter()
            .any(|edge| edge["src"] == "../absent:app-4kq" && edge["blocker"].is_null())
    );
}

#[test]
fn review_explicit_catalogs_aliases_and_unsupported_versions_without_execution() {
    let e = Env::new();
    let a = project(e.dir.path(), "api", true);
    let b = project(&a, "nested", false);
    let alias = e.dir.path().join("alias");
    symlink(&a, &alias).unwrap();
    let dir = a.join(".trk");
    let marker = e.dir.path().join("never-created");
    let handler = dir.join("observe");
    fs::write(
        &handler,
        format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&handler, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(dir.join("local.j2"), "sensitive prompt text").unwrap();
    fs::write(
        dir.join("config.toml"),
        r#"schema = 2
use = "std.compositions.local"
[imports]
std = "builtin:standard@1"
[issues]
prefix = "app"
[run]
verify = "do-not-run"
[prompts.local]
source = "file"
path = "local.j2"
[gates.report]
description = "Observe"
purpose = "prerequisite"
permissions = ["report:read"]
handler = { kind = "executable", argv = ["./observe"], protocol = "gate-v1" }
display = { fields = [], link_hosts = [] }
"#,
    )
    .unwrap();
    fs::write(b.join(".trk/config.toml"), "schema=900\n").unwrap();
    let unlisted = project(&e.dir.path().join("home"), "unlisted", false);
    let invalid = project(e.dir.path(), "unsupported", false);
    let invalid_db = Connection::open(invalid.join(".trk/trk.db")).unwrap();
    invalid_db.pragma_update(None, "user_version", 99).unwrap();
    drop(invalid_db);
    let before = snapshot(&a);
    let p = plan(&e, &[&a, &alias, &b, &invalid], "review");
    assert_eq!(before, snapshot(&a));
    assert!(!marker.exists());
    assert_eq!(p["sources"].as_array().unwrap().len(), 3);
    assert!(!p.to_string().contains(unlisted.to_str().unwrap()));
    assert!(!p.to_string().contains("sensitive prompt text"));
    assert!(!p.to_string().contains("do-not-run"));
    let errors = p["blockers"].to_string();
    for expected in [
        "duplicate source",
        "share checkout",
        "nested project",
        "unsupported or unversioned configuration",
        "storage version 99",
        "compatible trk",
    ] {
        assert!(errors.contains(expected), "missing {expected}: {errors}");
    }
    let cfg = &source(&p, &a)["configuration"];
    assert_eq!(cfg["source"]["remove"], json!(["issues.prefix"]));
    assert_eq!(
        cfg["before"]["settings"]["run"]["verify"]["configured"], true,
        "{errors}"
    );
    assert_eq!(
        cfg["before"]["types"]["change"]["preview"]["status"], "available",
        "{errors}"
    );
    let assets = cfg["source"]["resources"].as_array().unwrap();
    assert!(
        assets
            .iter()
            .any(|a| a["source"] == json!(handler) && a["sha256"].is_string())
    );
    assert!(
        assets
            .iter()
            .any(|a| a["source"] == json!(dir.join("local.j2")) && a["sha256"].is_string())
    );
    fs::write(dir.join("local.j2"), "revised").unwrap();
    let revised = plan(&e, &[&a], "revised");
    assert_ne!(
        source(&p, &a)["source_inputs"],
        source(&revised, &a)["source_inputs"]
    );
    let empty = e.dir.path().join("configuration-only/.trk");
    fs::create_dir_all(&empty).unwrap();
    fs::write(empty.join("config.toml"), "schema = 2").unwrap();
    e.err(
        &[
            "import",
            "plan",
            empty.to_str().unwrap(),
            "--output",
            "nothing",
        ],
        2,
        "bad_args",
    );
}

#[test]
fn non_git_active_policy_conflicts_but_manual_archival_wait_has_no_executable_authority() {
    let e = Env::with_install(true);
    let a = project(e.dir.path(), "notes", false);
    fs::write(
        a.join(".trk/config.toml"),
        trk_core::seed::BUNDLE_CONFIG
            .replace("{{COMPOSITION}}", "local")
            .replace("{{EMAIL_LINE}}", ""),
    )
    .unwrap();
    let db = Connection::open(a.join(".trk/trk.db")).unwrap();
    db.execute_batch(r#"UPDATE issue SET state='waiting',closed_at=NULL,close_reason=NULL,waiting_reason='review' WHERE id='web-4kq';
        INSERT INTO event VALUES (12,'web-4kq','human:test','2026-01-01','wait','{}');
        INSERT INTO accepted_wait VALUES ('manual','web-4kq',12,NULL,'{"kind":"manual","wait_id":"manual","revision":12,"accepted_at":"2026-01-01T00:00:00Z","pending_work":"review","obligations":{}}');"#).unwrap();
    drop(db);
    let b = project(e.dir.path(), "other", true);
    Connection::open(b.join(".trk/trk.db"))
        .unwrap()
        .execute_batch("UPDATE actor SET meta='{\"session\":\"other\"}'")
        .unwrap();
    let p = plan(&e, &[&a, &b], "review");
    let errors = p["blockers"].to_string();
    assert!(
        errors.contains("conflicting actor") && errors.contains("requires a repository"),
        "{errors}"
    );
    assert!(
        !errors.contains("executable wait") && !errors.contains("inconsistent accepted wait"),
        "{errors}"
    );
    let report = source(&p, &a);
    assert_eq!(
        report["configuration"]["active_types"]["change"]["decision"],
        "review_required"
    );
    assert!(report["repository_id"].is_null());
}
