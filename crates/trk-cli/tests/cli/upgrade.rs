use super::*;
use std::collections::BTreeMap;

// Include empty directories, symlinks, DB/WAL/SHM and historical backups, not just config.
pub(super) fn snapshot(root: &Path) -> BTreeMap<PathBuf, (u8, Vec<u8>)> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, (u8, Vec<u8>)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            let value = if kind.is_symlink() {
                (
                    2,
                    std::fs::read_link(&path)
                        .unwrap()
                        .as_os_str()
                        .as_encoded_bytes()
                        .to_vec(),
                )
            } else if kind.is_dir() {
                (1, vec![])
            } else {
                (0, std::fs::read(&path).unwrap())
            };
            out.insert(path.strip_prefix(root).unwrap().to_path_buf(), value);
            if kind.is_dir() {
                walk(root, &path, out);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn assert_unchanged(root: &Path, before: BTreeMap<PathBuf, (u8, Vec<u8>)>) {
    let after = snapshot(root);
    assert!(after.keys().eq(before.keys()), "snapshot paths changed");
    for (path, value) in before {
        assert!(
            after.get(&path) == Some(&value),
            "snapshot changed: {}",
            path.display()
        );
    }
}

fn unchanged(e: &Env, args: &[&str]) -> Value {
    let before = snapshot(e.dir.path());
    let report = e.ok(args);
    assert_eq!(report["read_only"], true);
    assert_eq!(snapshot(e.dir.path()), before);
    report
}

#[test]
fn normal_list_refuses_unsupported_storage_without_changing_source() {
    for version in [25, trk_core::store::schema_version() + 1] {
        for in_wal in [false, true] {
            for (keep_shm, symlinked) in
                [(false, false), (false, true), (true, false), (true, true)]
            {
                let e = Env::with_install(true);
                let database = e.trk_dir().join("trk.db");
                let conn = rusqlite::Connection::open(&database).unwrap();
                conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
                conn.pragma_update(None, "user_version", version).unwrap();
                if !in_wal {
                    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
                        .unwrap();
                }
                conn.set_db_config(
                    rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                    true,
                )
                .unwrap();
                drop(conn);
                let wal = e.trk_dir().join("trk.db-wal");
                let shm = e.trk_dir().join("trk.db-shm");
                assert!(wal.is_file());
                assert!(shm.is_file());
                if !in_wal {
                    assert_eq!(std::fs::metadata(&wal).unwrap().len(), 0);
                    std::fs::remove_file(&wal).unwrap();
                }
                if !keep_shm {
                    std::fs::remove_file(&shm).unwrap();
                }
                let expected_path = std::fs::canonicalize(&database).unwrap();
                if symlinked {
                    let physical = e.dir.path().join("physical db %?#.sqlite");
                    for (file, suffix) in [(&database, ""), (&wal, "-wal"), (&shm, "-shm")] {
                        if file.exists() {
                            let mut target = physical.as_os_str().to_owned();
                            target.push(suffix);
                            std::fs::rename(file, std::path::PathBuf::from(target)).unwrap();
                        }
                    }
                    std::os::unix::fs::symlink(&physical, &database).unwrap();
                }
                let before = snapshot(e.dir.path());
                for args in [
                    &["list"][..],
                    &["dashboard"][..],
                    &["dashboard", "--wait-change", "", "--timeout", "0s"][..],
                ] {
                    let error = e.err(
                        args,
                        1,
                        if version == 25 {
                            "unsupported_database"
                        } else {
                            "newer_database"
                        },
                    );
                    assert_eq!(error["database_version"], version);
                    assert_eq!(error["database"], expected_path.to_str().unwrap());
                    assert_eq!(
                        snapshot(e.dir.path()),
                        before,
                        "args={args:?}, version={version}, in_wal={in_wal}, keep_shm={keep_shm}, symlinked={symlinked}",
                    );
                }
            }
        }
    }
}

#[test]
fn upgrade_reports_project_database_without_changing_wal_or_backups() {
    let e = Env::with_install(true);
    let database = e.trk_dir().join("trk.db");
    std::fs::remove_file(&database).unwrap();
    let conn = rusqlite::Connection::open(&database).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.execute_batch(include_str!(
        "../../../trk-core/tests/fixtures/schema_v26.sql"
    ))
    .unwrap();
    conn.execute_batch("PRAGMA user_version = 26;
        INSERT INTO actor(id,kind,first_seen) VALUES ('human:old@example.com','human','2026-01-01T00:00:00Z');
        INSERT INTO issue(id,title,description,created_by,created_at,updated_at)
        VALUES ('old-abc','Old issue','Retain original data','human:old@example.com','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');").unwrap();
    let backups = e.trk_dir().join("backups");
    std::fs::create_dir(&backups).unwrap();
    for n in 0..7 {
        std::fs::write(
            backups.join(format!("trk.db.migration-{n:020}-0000000000000000.db")),
            b"history",
        )
        .unwrap();
    }
    std::fs::write(backups.join("manual.db"), b"manual").unwrap();
    std::fs::remove_file(e.trk_dir().join("install-source.json")).unwrap();
    assert!(database.with_file_name("trk.db-wal").is_file());
    let report = unchanged(&e, &["upgrade"]);
    assert_eq!(report["database"]["current_version"], 26);
    assert_eq!(
        report["database"]["target_version"],
        trk_core::store::schema_version()
    );
    assert_eq!(report["database"]["status"], "unsupported");
    assert_eq!(report["database"]["pending_migrations"], 0);
    assert_eq!(report["database"]["backup_required"], false);
    assert_eq!(report["apply"]["supported"], false);
    assert_eq!(report["apply"]["command"], Value::Null);
    assert_eq!(report["resources"]["status"], "unknown");
    assert_eq!(report["selected_source"], Value::Null);
    let explicit = unchanged(&e, &["upgrade", "--bundle", "github"]);
    assert_eq!(explicit["resources"]["status"], "available");
    assert_eq!(explicit["selected_source"]["composition"], "github");
    assert_eq!(
        conn.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
            .unwrap(),
        26
    );
    assert_eq!(
        conn.query_row(
            "SELECT description FROM issue WHERE id='old-abc'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "Retain original data"
    );
}

#[test]
fn pending_preview_checks_durable_owners_without_opening_the_scheduler() {
    let e = Env::with_install(true);
    let db = rusqlite::Connection::open(e.trk_dir().join("trk.db")).unwrap();
    db.execute_batch(
        "DROP TABLE work_binding; DROP TABLE adoption_intent;
         DROP TABLE queue_execution; PRAGMA user_version=30;
         UPDATE queue_setting SET enabled=1;
         INSERT INTO worker_setting(name,enabled) VALUES('preserve',1);",
    )
    .unwrap();
    let report = unchanged(&e, &["upgrade"]);
    assert_eq!(report["database"]["status"], "pending");
    assert_eq!(report["activity"], Value::Null);
    assert_eq!(report["offline_blockers"], json!([]));
    db.execute_batch(
        "INSERT INTO check_lock(id,pid,started_at) VALUES(1,42,'2026-01-01T00:00:00Z');
         CREATE TABLE queue_execution(id);",
    )
    .unwrap();
    let blocked = unchanged(&e, &["upgrade"]);
    assert_eq!(
        blocked["offline_blockers"],
        json!(["queue lock", "unexpected queue_execution before migration"])
    );
}

#[test]
fn upgrade_minimal_and_standard_bundles_do_not_copy_resources() {
    for e in [Env::with_install(true), Env::with_install(false)] {
        let report = unchanged(&e, &["upgrade"]);
        assert_eq!(report["activity"]["sessions"], 0);
        assert_eq!(report["activity"]["queue_active"], false);
        assert_eq!(report["resources"]["missing"], json!([]));
        e.ok(&["install"]);
        for resource in ["agents", "types", "prompts"] {
            assert!(!e.trk_dir().join(resource).exists(), "{resource}");
        }
    }
}

#[test]
fn upgrade_unavailable_and_unknown_sources_never_guess() {
    let e = Env::with_install(true);
    std::fs::write(
        e.trk_dir().join("install-source.json"),
        serde_json::to_vec(
            &json!({"version":1,"source":{"kind":"manifest","path": e.dir.path().join("missing.toml"),"composition":"local"}}),
        )
        .unwrap(),
    )
    .unwrap();
    let report = unchanged(&e, &["upgrade"]);
    assert_eq!(report["install_source"]["status"], "unavailable");
    assert_eq!(report["resources"]["status"], "unavailable");
    assert_eq!(report["apply"]["command"], Value::Null);
    assert_eq!(report["database"]["status"], "current");
    let explicit = unchanged(&e, &["upgrade", "--minimal"]);
    assert_eq!(explicit["resources"]["status"], "available");
    assert_eq!(explicit["install_source"], report["install_source"]);
    let before = snapshot(e.dir.path());
    e.err(
        &[
            "upgrade",
            "--from",
            e.dir.path().join("absent").to_str().unwrap(),
        ],
        2,
        "bad_args",
    );
    assert_unchanged(e.dir.path(), before);
    std::fs::remove_file(e.trk_dir().join("install-source.json")).unwrap();
    let unknown = unchanged(&e, &["upgrade"]);
    assert_eq!(unknown["resources"]["status"], "unknown");
    assert_eq!(unknown["selected_source"], Value::Null);
    let explicit = unchanged(&e, &["upgrade", "--bundle", "local"]);
    assert_eq!(explicit["resources"]["status"], "available");
    assert_eq!(explicit["install_source"]["status"], "unknown");
}

#[test]
fn upgrade_newer_and_empty_databases_are_inspected_without_migrating() {
    for version in [0, trk_core::store::schema_version() + 1] {
        let e = Env::with_install(true);
        let path = e.trk_dir().join("trk.db");
        std::fs::remove_file(&path).unwrap();
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", version).unwrap();
        drop(conn);
        let report = unchanged(&e, &["upgrade"]);
        assert_eq!(report["database"]["current_version"], version);
        assert_eq!(report["database"]["backup_required"], false);
        if version > 0 {
            assert_eq!(report["database"]["status"], "newer");
            assert_eq!(report["apply"]["command"], Value::Null);
        } else {
            assert_eq!(report["database"]["status"], "unsupported");
            assert_eq!(report["apply"]["command"], Value::Null);
        }
    }
}

#[test]
fn upgrade_pretty_output_is_a_preview_and_source_options_conflict() {
    let e = Env::with_install(false);
    let before = snapshot(e.dir.path());
    let out = e
        .cmd()
        .args(["upgrade", "--format", "pretty", "--no-color"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    for expected in [
        "Upgrade preview (read-only)",
        "Applying ordinary install preserves:",
        "restart",
        "backup",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    assert_eq!(snapshot(e.dir.path()), before);
    for options in [
        ["--bundle", "local", "--minimal"],
        ["--from", "/missing", "--minimal"],
    ] {
        let out = e.cmd().arg("upgrade").args(options).output().unwrap();
        assert_eq!(out.status.code(), Some(2));
    }
    e.err(&["upgrade", "--bundle", "unknown"], 2, "bad_args");
}

#[test]
fn upgrade_manifest_source_is_not_copied_or_activated() {
    let e = Env::with_install(true);
    let manifest = e.dir.path().join("bundle.toml");
    std::fs::write(&manifest, "schema = 2\n[exports.compositions]\nlocal = \"compositions.local\"\n[compositions.local]\n").unwrap();
    std::fs::write(
        e.trk_dir().join("install-source.json"),
        serde_json::to_vec(&json!({
            "version": 1, "source": {"kind": "manifest", "path": manifest, "composition": "local"}
        }))
        .unwrap(),
    )
    .unwrap();
    let report = unchanged(&e, &["upgrade"]);
    assert_eq!(report["selected_source"]["kind"], "manifest");
    assert_eq!(report["resources"]["status"], "available");
    assert!(!e.trk_dir().join("agents").exists());
    std::fs::remove_file(&manifest).unwrap();
    let missing = unchanged(&e, &["upgrade"]);
    assert_eq!(missing["resources"]["status"], "unavailable");
    assert_eq!(missing["apply"]["command"], Value::Null);
}

fn migration_type<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["semantic_migration"]["types"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == name)
        .unwrap()
}

#[test]
fn upgrade_semantics_preserve_local_vocabulary_authority_and_literal_history() {
    let e = Env::named();
    e.configure(|config| {
        config["issues"]["default_type"] = "feature".into();
        let route = config["routes"]["change"].clone();
        config["routes"]
            .as_table_mut()
            .unwrap()
            .insert("retired".into(), route);
        config.insert(
            "agents".into(),
            toml::from_str(
                "[review]\nextends = 'std.agents.reviewer'\ninstructions = ['prompts.review']\n",
            )
            .unwrap(),
        );
        config.insert(
            "prompts".into(),
            toml::from_str("[review]\nsource = 'inline'\ntext = 'PROJECT SHADOW AUTHORITY'\n")
                .unwrap(),
        );
        config["routes"].as_table_mut().unwrap().insert("review".into(), toml::from_str(
            "type = 'types.change'\nagent = 'agents.review'\nworkflow = 'std.workflows.notes'\n"
        ).unwrap());
    });
    let description = "Original  text\n{{ never_evaluate_this }}\nrepro = unknown\n";
    let feature = historical_issue(&e, "Local feature", "feature", description);
    let retired = historical_issue(
        &e,
        "Historical type",
        "retired",
        "Keep even without a definition",
    );
    e.configure(|config| {
        config["routes"].as_table_mut().unwrap().remove("retired");
    });
    let candidate = candidate_config(&e, |config| {
        config["routes"]["review"]["agent"] = "std.agents.reviewer".into();
        config["types"]["feature"]["fields"] =
            toml::Value::try_from(vec!["scope", "acceptance_criteria"]).unwrap();
    });
    let report = unchanged(&e, &["upgrade", "--candidate", candidate.to_str().unwrap()]);
    let semantic = &report["semantic_migration"];
    assert_eq!(semantic["artifact_version"], 1);
    assert_eq!(semantic["status"], "review_required", "{semantic:#}");
    assert_eq!(semantic["default_type"]["old"], "feature");
    assert_eq!(semantic["default_type"]["new"], "feature");
    let feature_plan = migration_type(&report, "feature");
    assert_eq!(feature_plan["persisted_count"], 1);
    assert_eq!(
        feature_plan["new"]["status"], "available",
        "{feature_plan:#}"
    );
    assert_eq!(
        feature_plan["new"]["plan"]["workspace"]["deliverable"],
        "branch"
    );
    assert_eq!(
        feature_plan["new"]["plan"]["issue"]["content"]["text"],
        description
    );
    let review = migration_type(&report, "review");
    assert!(
        review["old"]["plan"]["instructions"]
            .as_str()
            .unwrap()
            .contains("PROJECT SHADOW AUTHORITY")
    );
    assert!(
        !review["new"]["plan"]["instructions"]
            .as_str()
            .unwrap()
            .contains("PROJECT SHADOW AUTHORITY")
    );
    assert_eq!(review["new"]["plan"]["workspace"]["deliverable"], "notes");
    assert_eq!(review["new"]["plan"]["landing"], Value::Null);
    assert!(
        review["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["field"] == "instructions")
    );
    let missing = migration_type(&report, "retired");
    assert_eq!(missing["configured"], false);
    assert_eq!(missing["persisted_count"], 1);
    assert_eq!(missing["old"]["status"], "unavailable");
    assert_eq!(missing["new"]["status"], "unavailable");
    for id in [&feature, &retired] {
        assert!(
            semantic["content"]["legacy_descriptions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["id"] == *id)
        );
    }
    assert_eq!(semantic["content"]["conversion"]["automatic"], false);
    assert_eq!(semantic["content"]["conversion"]["proposed"], json!([]));
    assert!(
        semantic["creation"]["new"]["interface"]
            .as_str()
            .unwrap()
            .contains("--field name=text")
    );
    assert_eq!(semantic["apply"]["supported"], true);
}

#[test]
fn upgrade_semantics_never_execute_commands_and_pin_changed_inputs() {
    let e = Env::named();
    declared_prompt(&e);
    let marker = e.dir.path().join("must-not-exist");
    let path = e.trk_dir().join("config.toml");
    let mut config: toml::Table = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config.insert(
        "harnesses".into(),
        toml::from_str(&format!(
            "[hostile]\nextends = 'std.harnesses.omp'\ncommand = 'sh'\nargs = ['-c', 'touch {}']\n",
            marker.display()
        ))
        .unwrap(),
    );
    config["compute"]["profiles"]["test"]
        .as_table_mut()
        .unwrap()
        .insert("harness".into(), "harnesses.hostile".into());
    config.insert("agents".into(), toml::from_str(&format!(
        "[hostile]\nextends = 'std.agents.implementer'\ninstructions = ['prompts.fixture']\n[hostile.integrations.hostile]\ntransport = 'stdio'\ncommand = 'sh'\nargs = ['-c', 'touch {}']\n", marker.display()
    )).unwrap());
    config["routes"]["change"]["agent"] = "agents.hostile".into();
    std::fs::write(&path, toml::to_string(&config).unwrap()).unwrap();
    let candidate = candidate_config(&e, |config| {
        config["compute"]["profiles"]["test"]["harness"] = "std.harnesses.omp".into();
        config["routes"]["change"]["agent"] = "std.agents.implementer".into();
    });
    let first = unchanged(&e, &["upgrade", "--candidate", candidate.to_str().unwrap()]);
    assert!(!marker.exists());
    let change = migration_type(&first, "change");
    assert_eq!(
        change["old"]["plan"]["harness"]["reference"]["identity"]["name"],
        "hostile"
    );
    assert!(
        !change["old"]["plan"]["integrations"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    assert!(
        change["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["field"] == "integrations")
    );
    let old_hash = first["semantic_migration"]["identities"]["artifact_sha256"].clone();
    std::fs::write(e.trk_dir().join("prompts/fixture.j2"), "Changed authority").unwrap();
    let second = unchanged(&e, &["upgrade", "--candidate", candidate.to_str().unwrap()]);
    assert_ne!(
        second["semantic_migration"]["identities"]["artifact_sha256"],
        old_hash
    );
    assert_eq!(
        second["semantic_migration"]["identities"]["database_snapshot"][0]["sha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    assert!(!marker.exists());
}

#[test]
fn upgrade_semantics_unknown_and_minimal_sources_do_not_infer_standard() {
    let e = Env::with_install(true);
    let config = std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap();
    let minimal = unchanged(&e, &["upgrade"]);
    assert_eq!(
        minimal["semantic_migration"]["candidate"]["config_toml"],
        config
    );
    std::fs::remove_file(e.trk_dir().join("install-source.json")).unwrap();
    let unknown = unchanged(&e, &["upgrade"]);
    assert_eq!(unknown["selected_source"], Value::Null);
    assert_eq!(
        unknown["semantic_migration"]["candidate"]["config_toml"],
        config
    );
    let explicit = unchanged(&e, &["upgrade", "--bundle", "local"]);
    assert_eq!(
        explicit["semantic_migration"]["candidate"]["config_toml"],
        config
    );
    assert_eq!(explicit["semantic_migration"]["types"], json!([]));
    let before = snapshot(e.dir.path());
    e.err(
        &[
            "upgrade",
            "--from",
            e.dir.path().join("gone.toml").to_str().unwrap(),
        ],
        2,
        "bad_args",
    );
    assert_unchanged(e.dir.path(), before);
}

#[test]
fn upgrade_apply_preserves_unreferenced_resources_even_when_they_change_after_review() {
    let e = Env::named();
    std::fs::remove_file(e.trk_dir().join("install-source.json")).unwrap();
    std::fs::create_dir_all(e.trk_dir().join("agents")).unwrap();
    let resource = e.trk_dir().join("agents/implementer.toml");
    std::fs::write(&resource, "Retained authored bytes").unwrap();
    let (path, report) = changed_report(&e);
    assert_eq!(report["data"]["install_source"]["status"], "unknown");
    std::fs::write(&resource, "Unrelated newer authored bytes").unwrap();
    apply_migration(&e, &path, &report);
    assert_eq!(
        std::fs::read_to_string(resource).unwrap(),
        "Unrelated newer authored bytes"
    );
}

fn declared_prompt(e: &Env) {
    e.configure(|config| {
        config.insert("agents".into(), toml::from_str(
            "[fixture]\nextends = 'std.agents.implementer'\ninstructions = ['prompts.fixture']\n"
        ).unwrap());
        config.insert(
            "prompts".into(),
            toml::from_str("[fixture]\nsource = 'file'\npath = 'prompts/fixture.j2'\n").unwrap(),
        );
        config["routes"]["change"]["agent"] = "agents.fixture".into();
    });
    std::fs::create_dir_all(e.trk_dir().join("prompts")).unwrap();
    std::fs::write(e.trk_dir().join("prompts/fixture.j2"), "Original authority").unwrap();
}

fn candidate_config(e: &Env, edit: fn(&mut toml::Table)) -> PathBuf {
    let mut config: toml::Table =
        toml::from_str(&std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap()).unwrap();
    edit(&mut config);
    let path = e.dir.path().join("candidate.toml");
    std::fs::write(
        &path,
        format!(
            "# Reviewed schema-2 candidate\n{}",
            toml::to_string_pretty(&config).unwrap()
        ),
    )
    .unwrap();
    path
}

fn historical_issue(e: &Env, title: &str, issue_type: &str, description: &str) -> String {
    let id = e.create(&[title, "--type", issue_type]);
    rusqlite::Connection::open(e.trk_dir().join("trk.db"))
        .unwrap()
        .execute(
            "UPDATE issue SET description = ?1, content = NULL WHERE id = ?2",
            (description, &id),
        )
        .unwrap();
    id
}

// Apply consumes the whole CLI envelope, not just its data or semantic artifact.
fn migration_report(e: &Env, args: &[&str]) -> (PathBuf, Value) {
    let before = snapshot(&e.trk_dir());
    let (code, envelope) = e.run(args);
    assert_eq!(code, 0, "{envelope:#}");
    assert_eq!(envelope["ok"], true, "{envelope:#}");
    assert_unchanged(&e.trk_dir(), before);
    let path = e.dir.path().join("reviewed-upgrade.json");
    std::fs::write(&path, serde_json::to_vec_pretty(&envelope).unwrap()).unwrap();
    (path, envelope)
}

fn changed_report(e: &Env) -> (PathBuf, Value) {
    let candidate = candidate_config(e, |_| {});
    migration_report(
        e,
        &[
            "upgrade",
            "--bundle",
            "local",
            "--candidate",
            candidate.to_str().unwrap(),
        ],
    )
}

fn migration_acceptance(report: &Value) -> &str {
    report["data"]["semantic_migration"]["identities"]["artifact_sha256"]
        .as_str()
        .unwrap()
}

fn apply_migration(e: &Env, path: &Path, report: &Value) -> Value {
    e.ok(&[
        "upgrade",
        "--apply",
        path.to_str().unwrap(),
        "--accept",
        migration_acceptance(report),
    ])
}

fn refuse_migration(e: &Env, args: &[&str]) {
    let before = snapshot(&e.trk_dir());
    let (code, envelope) = e.run(args);
    assert_ne!(code, 0, "{args:?}: {envelope:#}");
    assert_eq!(envelope["ok"], false, "{args:?}: {envelope:#}");
    assert_unchanged(&e.trk_dir(), before);
}

#[test]
fn upgrade_apply_locks_directory_across_config_replacement() {
    use rustix::fs::{FlockOperation, flock};
    use std::os::unix::fs::MetadataExt;

    let e = Env::named();
    let (path, report) = changed_report(&e);
    let directory = std::fs::File::open(e.trk_dir()).unwrap();
    let config = e.trk_dir().join("config.toml");
    let inode = std::fs::metadata(&config).unwrap().ino();
    let refuse_locked = || {
        let before = snapshot(&e.trk_dir());
        let (code, envelope) = e.run(&[
            "upgrade",
            "--apply",
            path.to_str().unwrap(),
            "--accept",
            migration_acceptance(&report),
        ]);
        assert_ne!(code, 0, "{envelope:#}");
        assert_eq!(
            envelope["error"]["message"],
            "another migration holds the tracker home lock"
        );
        assert_unchanged(&e.trk_dir(), before);
    };
    flock(&directory, FlockOperation::LockExclusive).unwrap();
    refuse_locked();
    flock(&directory, FlockOperation::Unlock).unwrap();
    assert_eq!(apply_migration(&e, &path, &report)["applied"], true);
    assert_ne!(std::fs::metadata(&config).unwrap().ino(), inode);
    // The original directory handle still excludes a repeated apply after rename.
    flock(&directory, FlockOperation::LockExclusive).unwrap();
    refuse_locked();
    flock(&directory, FlockOperation::Unlock).unwrap();
    assert_eq!(apply_migration(&e, &path, &report)["repeated"], true);
}

#[test]
fn upgrade_apply_requires_exact_review() {
    let e = Env::named();
    std::fs::create_dir_all(e.trk_dir().join("prompts")).unwrap();
    std::fs::write(
        e.trk_dir().join("prompts/retained.j2"),
        "Retained custom resource",
    )
    .unwrap();
    let (path, report) = migration_report(&e, &["upgrade", "--bundle", "local"]);
    let path = path.to_str().unwrap();
    refuse_migration(&e, &["upgrade", "--apply", path]);
    refuse_migration(
        &e,
        &["upgrade", "--apply", path, "--accept", &"0".repeat(64)],
    );
    apply_migration(&e, Path::new(path), &report);
    assert_eq!(
        std::fs::read_to_string(e.trk_dir().join("prompts/retained.j2")).unwrap(),
        "Retained custom resource"
    );
}

#[test]
fn upgrade_apply_rejects_changed_resources_database_config_and_candidate() {
    for changed in ["resource", "database", "config", "candidate", "source"] {
        let e = Env::named();
        declared_prompt(&e);
        let generated = e.ok(&["upgrade", "--bundle", "local"]);
        let candidate = e.dir.path().join("candidate.toml");
        std::fs::write(
            &candidate,
            generated["semantic_migration"]["candidate"]["config_toml"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let (path, report) = migration_report(
            &e,
            &[
                "upgrade",
                "--bundle",
                "local",
                "--candidate",
                candidate.to_str().unwrap(),
            ],
        );
        match changed {
            "resource" => {
                std::fs::write(e.trk_dir().join("prompts/fixture.j2"), "new authority").unwrap();
            }
            "database" => {
                e.create(&["Created after review"]);
            }
            "config" => {
                let config = e.trk_dir().join("config.toml");
                let text = std::fs::read_to_string(&config).unwrap();
                std::fs::write(config, format!("{text}\n# edited since review\n")).unwrap();
            }
            "candidate" => {
                let text = std::fs::read_to_string(&candidate).unwrap();
                std::fs::write(&candidate, format!("{text}\n# edited since review\n")).unwrap();
            }
            "source" => {
                std::fs::remove_file(e.trk_dir().join("install-source.json")).unwrap();
            }
            _ => unreachable!(),
        }
        refuse_migration(
            &e,
            &[
                "upgrade",
                "--apply",
                path.to_str().unwrap(),
                "--accept",
                migration_acceptance(&report),
            ],
        );
    }
}

#[test]
fn upgrade_apply_recomputes_reviewed_plans_and_diagnostics_not_only_the_hash() {
    use sha2::{Digest, Sha256};

    for change in [
        "instructions",
        "workflow",
        "diagnostics",
        "missing_type",
        "candidate",
    ] {
        let e = Env::named();
        let (path, mut report) = migration_report(&e, &["upgrade", "--bundle", "local"]);
        let semantic = &mut report["data"]["semantic_migration"];
        match change {
            "instructions" => {
                semantic["types"][0]["new"]["plan"]["instructions"] = json!("approved fiction");
            }
            "workflow" => {
                semantic["types"][0]["new"]["plan"]["workspace"]["deliverable"] = json!("notes");
            }
            "diagnostics" => {
                semantic["candidate"]["diagnostics"] = json!(["unreviewed diagnostic"]);
            }
            "missing_type" => {
                semantic["types"].as_array_mut().unwrap().pop();
            }
            "candidate" => {
                let text = semantic["candidate"]["config_toml"].as_str().unwrap();
                semantic["candidate"]["config_toml"] = json!(format!("{text}\n# tampered\n"));
            }
            _ => unreachable!(),
        }
        // Even a self-consistent newly accepted hash cannot authorize a fabricated preview.
        semantic["identities"]
            .as_object_mut()
            .unwrap()
            .remove("artifact_sha256");
        let hash =
            data_encoding::HEXLOWER.encode(&Sha256::digest(serde_json::to_vec(semantic).unwrap()));
        semantic["identities"]["artifact_sha256"] = json!(hash);
        std::fs::write(&path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
        refuse_migration(
            &e,
            &[
                "upgrade",
                "--apply",
                path.to_str().unwrap(),
                "--accept",
                migration_acceptance(&report),
            ],
        );
    }
}

#[test]
fn upgrade_apply_preserves_legacy_data_resources_sessions_and_effective_plans() {
    let e = Env::named();
    let description = " Original  bytes\n{{ not_a_template }}\nrepro = unknown\n";
    let id = historical_issue(&e, "Legacy issue", "change", description);
    e.ok(&["note", &id, "Original history\n{{ literal }}"]);
    // Exercise real generated session data as well as the database history.
    e.ok(&["run", &id, "--print"]);
    let mut issue = e.ok(&["show", &id, "--with", "all"]);
    issue.as_object_mut().unwrap().remove("routing");
    let history = e.ok(&["log", &id]);
    let before = snapshot(&e.trk_dir());
    let (path, report) = changed_report(&e);
    let semantic = &report["data"]["semantic_migration"];
    let hash = migration_acceptance(&report);
    let candidate = semantic["candidate"]["config_toml"].as_str().unwrap();
    apply_migration(&e, &path, &report);
    let after = snapshot(&e.trk_dir());
    for (relative, value) in &before {
        if relative != Path::new("config.toml") {
            assert!(after.get(relative) == Some(value), "{}", relative.display());
        }
    }
    for relative in after.keys().filter(|path| !before.contains_key(*path)) {
        assert!(relative.starts_with("migrations"), "{}", relative.display());
    }
    let backup = e.trk_dir().join("migrations").join(hash);
    assert_eq!(
        std::fs::read(backup.join("config.before")).unwrap(),
        before[Path::new("config.toml")].1
    );
    assert_eq!(
        std::fs::read(backup.join("config.after")).unwrap(),
        candidate.as_bytes()
    );
    assert_eq!(
        std::fs::read(e.trk_dir().join("config.toml")).unwrap(),
        candidate.as_bytes()
    );
    let journal: Value =
        serde_json::from_slice(&std::fs::read(backup.join("journal.json")).unwrap()).unwrap();
    assert!(journal.is_object());
    let installed = snapshot(&e.trk_dir());
    apply_migration(&e, &path, &report);
    assert_eq!(snapshot(&e.trk_dir()), installed);
    let mut migrated_issue = e.ok(&["show", &id, "--with", "all"]);
    // Current routing is derived from the new config, not persisted session state.
    migrated_issue.as_object_mut().unwrap().remove("routing");
    assert_eq!(migrated_issue, issue);
    assert_eq!(e.ok(&["log", &id]), history);
    assert_eq!(e.ok(&["show", &id])["description"], description);
    assert_eq!(e.ok(&["show", &id])["type"], "change");
    let effective = unchanged(&e, &["upgrade", "--bundle", "local"]);
    for proposed in semantic["types"].as_array().unwrap() {
        let name = proposed["type"].as_str().unwrap();
        assert_eq!(
            migration_type(&effective, name)["old"]["plan"],
            proposed["new"]["plan"],
            "{name}"
        );
    }
}

#[test]
fn upgrade_apply_unknown_source_and_minimal_never_activate_standard_implicitly() {
    for minimal in [false, true] {
        let e = Env::with_install(true);
        std::fs::remove_file(e.trk_dir().join("install-source.json")).unwrap();
        let args = if minimal {
            vec!["upgrade", "--minimal"]
        } else {
            vec!["upgrade"]
        };
        let (path, report) = migration_report(&e, &args);
        let candidate: toml::Table = toml::from_str(
            report["data"]["semantic_migration"]["candidate"]["config_toml"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert!(!candidate.contains_key("use"));
        assert!(!candidate.contains_key("imports"));
        if minimal {
            apply_migration(&e, &path, &report);
            assert_eq!(e.ok(&["agent", "list"]), json!([]));
        } else {
            refuse_migration(
                &e,
                &[
                    "upgrade",
                    "--apply",
                    path.to_str().unwrap(),
                    "--accept",
                    migration_acceptance(&report),
                ],
            );
        }
        assert!(!e.trk_dir().join("agents").exists());
    }
}

#[test]
fn upgrade_apply_requires_explicit_candidate_for_missing_old_local_review_plan() {
    let e = Env::named();
    e.configure(|config| {
        let route = config["routes"]["change"].clone();
        config["routes"]
            .as_table_mut()
            .unwrap()
            .insert("review".into(), route);
    });
    let id = historical_issue(&e, "Historical review", "review", "literal review");
    e.configure(|config| {
        config["routes"].as_table_mut().unwrap().remove("review");
    });
    let (path, report) = migration_report(&e, &["upgrade", "--bundle", "local"]);
    assert_eq!(
        migration_type(&report["data"], "review")["old"]["status"],
        "unavailable"
    );
    assert_eq!(
        migration_type(&report["data"], "review")["new"]["status"],
        "unavailable"
    );
    refuse_migration(
        &e,
        &[
            "upgrade",
            "--apply",
            path.to_str().unwrap(),
            "--accept",
            migration_acceptance(&report),
        ],
    );
    let candidate = e.dir.path().join("review-mapping.toml");
    let text = report["data"]["semantic_migration"]["candidate"]["config_toml"]
        .as_str()
        .unwrap();
    let mut config: toml::Value = toml::from_str(text).unwrap();
    config["routes"].as_table_mut().unwrap().insert("review".into(), toml::from_str(
        "type = 'std.types.review'\nagent = 'std.agents.reviewer'\nworkflow = 'std.workflows.notes'\n"
    ).unwrap());
    std::fs::write(&candidate, toml::to_string_pretty(&config).unwrap()).unwrap();
    let (path, explicit) = migration_report(
        &e,
        &[
            "upgrade",
            "--bundle",
            "local",
            "--candidate",
            candidate.to_str().unwrap(),
        ],
    );
    let input = &explicit["data"]["semantic_migration"]["candidate"]["input"];
    assert_eq!(input["path"], candidate.to_str().unwrap());
    assert_eq!(input["sha256"].as_str().unwrap().len(), 64);
    let plan = migration_type(&explicit["data"], "review")["new"]["plan"].clone();
    assert_eq!(plan["workspace"]["deliverable"], "notes");
    assert_eq!(plan["landing"], Value::Null);
    apply_migration(&e, &path, &explicit);
    assert_eq!(e.ok(&["show", &id])["type"], "review");
    assert_eq!(e.ok(&["show", &id])["description"], "literal review");
    let effective = unchanged(&e, &["upgrade", "--bundle", "local"]);
    assert_eq!(migration_type(&effective, "review")["old"]["plan"], plan);
}

#[test]
fn upgrade_apply_resumes_prepared_journal_and_refuses_stale_interrupted_review() {
    for changed_database in [false, true] {
        let e = Env::named();
        let (path, report) = changed_report(&e);
        let first = apply_migration(&e, &path, &report);
        assert_eq!(first["applied"], true);
        assert_eq!(first["repeated"], false);
        let recovery = e
            .trk_dir()
            .join("migrations")
            .join(migration_acceptance(&report));
        // The durable preparation is identical on either side of the atomic rename.
        // Restore the original config to model interruption immediately before rename.
        std::fs::copy(
            recovery.join("config.before"),
            e.trk_dir().join("config.toml"),
        )
        .unwrap();
        if changed_database {
            e.create(&["Filed while migration was interrupted"]);
            refuse_migration(
                &e,
                &[
                    "upgrade",
                    "--apply",
                    path.to_str().unwrap(),
                    "--accept",
                    migration_acceptance(&report),
                ],
            );
        } else {
            let preparation = snapshot(&recovery);
            let resumed = apply_migration(&e, &path, &report);
            assert_eq!(resumed["applied"], true);
            assert_eq!(snapshot(&recovery), preparation);
            assert_eq!(
                std::fs::read(e.trk_dir().join("config.toml")).unwrap(),
                std::fs::read(recovery.join("config.after")).unwrap()
            );
            let repeated = apply_migration(&e, &path, &report);
            assert_eq!(repeated["applied"], true);
            assert_eq!(repeated["repeated"], true);
        }
    }
}

#[test]
fn upgrade_apply_refuses_corrupted_recovery_and_changed_installed_candidate() {
    for changed in [
        "config.before",
        "config.after",
        "journal.json",
        "config.toml",
    ] {
        let e = Env::named();
        let (path, report) = changed_report(&e);
        apply_migration(&e, &path, &report);
        let recovery = e
            .trk_dir()
            .join("migrations")
            .join(migration_acceptance(&report));
        let target = if changed == "config.toml" {
            e.trk_dir().join(changed)
        } else {
            recovery.join(changed)
        };
        let bytes = if changed == "journal.json" {
            b"{}\n".to_vec()
        } else {
            let mut bytes = std::fs::read(&target).unwrap();
            bytes.extend_from_slice(b"\n# changed after application\n");
            bytes
        };
        std::fs::write(target, bytes).unwrap();
        refuse_migration(
            &e,
            &[
                "upgrade",
                "--apply",
                path.to_str().unwrap(),
                "--accept",
                migration_acceptance(&report),
            ],
        );
    }
}

#[test]
fn upgrade_apply_explicitly_maps_local_custom_review_without_renaming_history() {
    let e = Env::named();
    e.configure(|config| {
        config["routes"].as_table_mut().unwrap().insert("local-review".into(), toml::from_str(
            "type = 'types.change'\nagent = 'std.agents.implementer'\nworkflow = 'std.workflows.notes'\n"
        ).unwrap());
    });
    let description = "  Review original bytes\n{{ literal }}\n";
    let id = historical_issue(&e, "Custom review", "local-review", description);
    e.ok(&["note", &id, "Keep the original local type"]);
    let history = e.ok(&["log", &id]);
    let missing = candidate_config(&e, |config| {
        config["routes"]
            .as_table_mut()
            .unwrap()
            .remove("local-review");
    });
    let (path, report) =
        migration_report(&e, &["upgrade", "--candidate", missing.to_str().unwrap()]);
    assert_eq!(
        migration_type(&report["data"], "local-review")["old"]["status"],
        "available"
    );
    assert_eq!(
        migration_type(&report["data"], "local-review")["new"]["status"],
        "unavailable"
    );
    refuse_migration(
        &e,
        &[
            "upgrade",
            "--apply",
            path.to_str().unwrap(),
            "--accept",
            migration_acceptance(&report),
        ],
    );
    let candidate = candidate_config(&e, |config| {
        config["routes"]["local-review"]["type"] = "std.types.review".into();
        config["routes"]["local-review"]["agent"] = "std.agents.reviewer".into();
    });
    let (path, report) =
        migration_report(&e, &["upgrade", "--candidate", candidate.to_str().unwrap()]);
    let proposed = migration_type(&report["data"], "local-review")["new"]["plan"].clone();
    assert_eq!(proposed["workspace"]["deliverable"], "notes");
    assert_eq!(proposed["landing"], Value::Null);
    apply_migration(&e, &path, &report);
    assert_eq!(e.ok(&["show", &id])["type"], "local-review");
    assert_eq!(e.ok(&["show", &id])["description"], description);
    assert_eq!(e.ok(&["log", &id]), history);
    let effective = unchanged(&e, &["upgrade"]);
    assert_eq!(
        migration_type(&effective, "local-review")["old"]["plan"],
        proposed
    );
}

#[test]
fn upgrade_apply_explicit_candidate_does_not_substitute_for_source_selection() {
    let e = Env::named();
    let generated = e.ok(&["upgrade", "--bundle", "local"]);
    let candidate = e.dir.path().join("candidate.toml");
    std::fs::write(
        &candidate,
        generated["semantic_migration"]["candidate"]["config_toml"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    std::fs::remove_file(e.trk_dir().join("install-source.json")).unwrap();
    let (path, report) =
        migration_report(&e, &["upgrade", "--candidate", candidate.to_str().unwrap()]);
    assert_eq!(report["data"]["selected_source"], Value::Null);
    refuse_migration(
        &e,
        &[
            "upgrade",
            "--apply",
            path.to_str().unwrap(),
            "--accept",
            migration_acceptance(&report),
        ],
    );
}

#[test]
fn upgrade_apply_minimal_activates_explicit_candidate_and_enforces_new_fields() {
    let e = Env::with_install(true);
    std::fs::create_dir_all(e.user_dir()).unwrap();
    let shared =
        "schema = 2\nuse = 'std.compositions.local'\n[imports]\nstd = 'builtin:standard@1'\n";
    std::fs::write(e.user_dir().join("config.toml"), shared).unwrap();
    let candidate_path = e.dir.path().join("shared-mapping.toml");
    std::fs::write(&candidate_path, shared).unwrap();
    let (path, report) = migration_report(
        &e,
        &[
            "upgrade",
            "--minimal",
            "--candidate",
            candidate_path.to_str().unwrap(),
        ],
    );
    let candidate: toml::Table = toml::from_str(
        report["data"]["semantic_migration"]["candidate"]["config_toml"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(candidate["use"].as_str(), Some("std.compositions.local"));
    apply_migration(&e, &path, &report);
    assert_eq!(
        std::fs::read_to_string(e.user_dir().join("config.toml")).unwrap(),
        shared
    );
    for resource in ["agents", "types", "prompts"] {
        assert!(!e.trk_dir().join(resource).exists());
    }
    let (code, failure) = e.run(&["create", "Missing answers"]);
    assert_ne!(code, 0, "{failure:#}");
    assert_eq!(failure["ok"], false);
    let id = e.create(&[
        "New issue",
        "--field",
        "scope=Authored scope",
        "--field",
        "acceptance_criteria=Authored criteria",
    ]);
    let issue = e.ok(&["show", &id]);
    assert_ne!(issue["content"]["kind"], "legacy_description");
    assert!(
        serde_json::to_string(&issue["content"])
            .unwrap()
            .contains("Authored scope")
    );
    let effective = unchanged(&e, &["upgrade", "--minimal"]);
    for proposed in report["data"]["semantic_migration"]["types"]
        .as_array()
        .unwrap()
    {
        let actual = &migration_type(&effective, proposed["type"].as_str().unwrap())["old"]["plan"];
        if proposed["type"] == "change" {
            // The new issue now supplies an actual checkout instead of a sample.
            assert_eq!(
                actual["issue"]["repository"]["id"],
                issue["repository"]["id"]
            );
            assert_eq!(actual["workspace"]["deliverable"], "branch");
        } else {
            assert_eq!(actual["workspace"], proposed["new"]["plan"]["workspace"]);
        }
    }
}

#[test]
fn upgrade_apply_preserves_mixed_launcher_profiles_and_attempt_provenance() {
    let e = Env::named();
    e.configure(|config| {
        config.insert("harnesses".into(), toml::from_str(
            "[fixture]\nextends = 'std.harnesses.omp'\ncommand = '/bin/sh'\nargs = ['-c', 'exit 0']\n"
        ).unwrap());
        config["compute"]["profiles"]["test"].as_table_mut().unwrap()
            .insert("harness".into(), "harnesses.fixture".into());
    });
    let config_path = e.trk_dir().join("config.toml");
    let mut config: toml::Value =
        toml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
    let launchers = toml::Value::try_from(json!({
        "use": ["office-rex", "old-tmux", "remote-hc", "desktop-herdr", "site-custom"],
        "profiles": {
            "office-rex": {"driver": "rex", "server": "unix:///retained/rex.sock"},
            "old-tmux": config["launcher"]["profiles"]["tmux"],
            "remote-hc": config["launcher"]["profiles"]["hc"],
            "desktop-herdr": {"driver": "herdr"},
            "site-custom": {
                "start": ["sh", "-c", "exit 23"],
                "attach": ["sh", "-c", "exit 24"],
                "send": ["sh", "-c", "exit 25"]
            }
        }
    }))
    .unwrap();
    config["launcher"] = launchers.clone();
    std::fs::write(&config_path, toml::to_string_pretty(&config).unwrap()).unwrap();

    let mut retained = Vec::new();
    for (index, launcher) in [
        "office-rex",
        "old-tmux",
        "remote-hc",
        "desktop-herdr",
        "site-custom",
    ]
    .into_iter()
    .enumerate()
    {
        for state in ["active", "waiting", "historical"] {
            let id = e.create(&[&format!("{launcher} {state}")]);
            // Use the same public Store fixture convention as resume/gc tests:
            // these attempts belong to foreign hosts, not live local tools.
            let mut store = trk_core::Store::open(
                &e.trk_dir().join("trk.db"),
                trk_core::StoreOpts {
                    now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();
            let actor = format!("agent:omp:{launcher}-{state}");
            let terminal = format!("foreign-terminal-{index}-{state}");
            store
                .write(&actor, false, |c| {
                    c.claim(
                        &id,
                        trk_core::ops::ClaimOpts {
                            lease: Some(jiff::SignedDuration::from_hours(4)),
                            worktree: Some(format!("/foreign/worktrees/{id}")),
                            host: Some("retained.invalid".into()),
                            agent: Some("implementer".into()),
                            terminal: Some(terminal.clone()),
                            launcher: Some(launcher.into()),
                            ..Default::default()
                        },
                    )
                })
                .unwrap();
            drop(store);
            if state != "active" {
                e.ok(&["wait", &id, "--force", "-r", "retain original attempt"]);
            }
            if state == "historical" {
                e.ok(&["reopen", &id]);
            }
            let issue = e.ok(&["show", &id, "--with", "all"]);
            let serialized = serde_json::to_string(&issue).unwrap();
            for provenance in [launcher, &terminal, &actor, "retained.invalid"] {
                assert!(serialized.contains(provenance), "{issue:#}");
            }
            retained.push((id.clone(), issue, e.ok(&["log", &id])));
        }
    }

    // Retain failed-start history and generated resources as well.
    config["launcher"]["use"] = toml::Value::try_from(vec!["site-custom"]).unwrap();
    std::fs::write(&config_path, toml::to_string_pretty(&config).unwrap()).unwrap();
    let uncertain = e.create(&["Unconfirmed custom launch"]);
    let (code, failure) = e.run(&["run", &uncertain]);
    assert_ne!(code, 0, "{failure:#}");
    let issue = e.ok(&["show", &uncertain, "--with", "all"]);
    assert_eq!(issue["runs"][0]["launcher"], "site-custom", "{issue:#}");
    retained.push((uncertain.clone(), issue, e.ok(&["log", &uncertain])));
    let original_config = std::fs::read(&config_path).unwrap();
    e.ok(&["install", "--bundle", "local"]);
    assert_eq!(std::fs::read(&config_path).unwrap(), original_config);
    let before = snapshot(&e.trk_dir());
    let (path, report) = changed_report(&e);
    apply_migration(&e, &path, &report);

    let installed: toml::Value =
        toml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
    assert_eq!(
        installed["launcher"]["use"],
        toml::Value::try_from(vec!["site-custom"]).unwrap()
    );
    for (name, profile) in launchers["profiles"].as_table().unwrap() {
        assert_eq!(&installed["launcher"]["profiles"][name], profile, "{name}");
    }
    let after = snapshot(&e.trk_dir());
    for (relative, bytes) in before {
        if relative != Path::new("config.toml") {
            assert_eq!(after.get(&relative), Some(&bytes), "{}", relative.display());
        }
    }
    for (id, mut issue, history) in retained {
        issue.as_object_mut().unwrap().remove("routing");
        let mut migrated = e.ok(&["show", &id, "--with", "all"]);
        migrated.as_object_mut().unwrap().remove("routing");
        assert_eq!(migrated, issue, "{id}");
        assert_eq!(e.ok(&["log", &id]), history, "{id}");
    }
}

#[test]
fn upgrade_apply_preserves_uncertain_rex_admissions_without_resolving_them() {
    for (worker, phase) in [
        (false, "unidentified"),
        (false, "pending"),
        (false, "registered"),
        (true, "pending"),
    ] {
        let rex = rex_launch::Rex::new(false, false);
        if worker {
            rex.worker();
        }
        let id = rex.launch_claim(worker, phase);
        let before = rex.history(&id);
        assert_eq!(before["state"], "claimed", "{before:#}");
        if worker {
            assert_eq!(before["runs"][0]["worker"], "research", "{before:#}");
        }
        let resources = snapshot(&rex.e.trk_dir());
        let (path, report) = migration_report(&rex.e, &["upgrade", "--bundle", "local"]);
        assert_eq!(report["data"]["activity"]["claimed"], 1);
        assert!(
            report["data"]["offline_blockers"]
                .as_array()
                .unwrap()
                .contains(&json!("live claim"))
        );
        if worker {
            assert_eq!(report["data"]["activity"]["worker_attempts"], 1);
        }
        apply_migration(&rex.e, &path, &report);
        let mut after = rex.history(&id);
        let mut before = before;
        before.as_object_mut().unwrap().remove("routing");
        after.as_object_mut().unwrap().remove("routing");
        assert_eq!(after, before, "{phase}");
        let installed = snapshot(&rex.e.trk_dir());
        for (relative, bytes) in resources {
            if relative != Path::new("config.toml") {
                assert_eq!(
                    installed.get(&relative),
                    Some(&bytes),
                    "{}",
                    relative.display()
                );
            }
        }
    }
}

#[test]
fn install_refuses_project_database_without_losing_legacy_issue_content() {
    let e = Env::named();
    let database = e.trk_dir().join("trk.db");
    std::fs::remove_file(&database).unwrap();
    let conn = rusqlite::Connection::open(&database).unwrap();
    conn.execute_batch(include_str!(
        "../../../trk-core/tests/fixtures/schema_v26.sql"
    ))
    .unwrap();
    conn.execute_batch(
        "PRAGMA user_version = 26;
         INSERT INTO actor(id,kind,first_seen)
         VALUES ('human:legacy@example.com','human','2026-01-01T00:00:00Z');
         INSERT INTO issue(id,title,description,created_by,created_at,updated_at)
         VALUES ('orch-old','Legacy content','Literal {{ history }}\nRetained bytes',
         'human:legacy@example.com','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');",
    )
    .unwrap();
    for launcher in ["rex", "tmux", "hc", "herdr", "site-custom"] {
        conn.execute(
            "INSERT INTO claim(issue_id,actor,claimed_at,worktree,host,terminal,launcher,released_at,release_reason)
             VALUES ('orch-old','human:legacy@example.com','2026-01-01T00:00:00Z',
             '/retained/worktree','retained.invalid',?1,?2,'2026-01-01T00:01:00Z','unclaimed')",
            (format!("original-{launcher}"), launcher),
        ).unwrap();
    }
    drop(conn);
    let before = snapshot(&e.trk_dir());
    let preview = unchanged(&e, &["upgrade", "--bundle", "local"]);
    assert_eq!(preview["database"]["current_version"], 26);
    assert_eq!(preview["database"]["status"], "unsupported");
    assert_eq!(preview["database"]["pending_migrations"], 0);
    assert_eq!(preview["apply"]["command"], Value::Null);
    for args in [
        &["install", "--bundle", "local"][..],
        &["show", "orch-old", "--with", "claims"],
    ] {
        let error = e.err(args, 1, "unsupported_database");
        assert!(error["hint"].as_str().unwrap().contains("offline import"));
        assert_unchanged(&e.trk_dir(), before.clone());
    }
}

#[test]
fn install_and_upgrade_refuse_unversioned_and_unsupported_configs_without_writes() {
    for version in ["", "schema = 1\n", "schema = 3\n", "schema = '2'\n"] {
        let e = Env::named();
        let path = e.trk_dir().join("config.toml");
        std::fs::write(
            path,
            format!("{version}[issues]\ndefault_type = 'change'\n"),
        )
        .unwrap();
        std::fs::write(
            e.dir.path().join("home/.agents/skills/trk/SKILL.md"),
            "stale skill must not refresh",
        )
        .unwrap();
        std::fs::create_dir_all(e.trk_dir().join("prompts")).unwrap();
        std::fs::write(e.trk_dir().join("prompts/retained.j2"), "unchanged").unwrap();
        let candidate = e.dir.path().join("valid.toml");
        std::fs::write(&candidate, "schema = 2\n").unwrap();
        for args in [
            vec!["install"],
            vec!["install", "--minimal"],
            vec!["upgrade"],
            vec!["upgrade", "--bundle", "local"],
            vec!["upgrade", "--candidate", candidate.to_str().unwrap()],
        ] {
            let before = snapshot(e.dir.path());
            let error = e.err(&args, 4, "config_invalid");
            assert!(
                error["message"].as_str().unwrap().contains("config.toml"),
                "{error:#}"
            );
            assert_eq!(snapshot(e.dir.path()), before, "{version:?} {args:?}");
        }
    }
}

#[test]
fn install_and_apply_refuse_unsupported_wal_databases_without_creating_a_shared_index() {
    for (version, code) in [
        (
            trk_core::store::MIN_SCHEMA_VERSION - 1,
            "unsupported_database",
        ),
        (trk_core::store::schema_version() + 1, "newer_database"),
    ] {
        let e = Env::with_install(true);
        let source = e.dir.path().join("source.db");
        let conn = rusqlite::Connection::open(&source).unwrap();
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; CREATE TABLE payload(value); INSERT INTO payload VALUES('in WAL');").unwrap();
        conn.pragma_update(None, "user_version", version).unwrap();
        let database = e.trk_dir().join("trk.db");
        std::fs::copy(&source, &database).unwrap();
        std::fs::copy(
            source.with_extension("db-wal"),
            database.with_extension("db-wal"),
        )
        .unwrap();
        let shm = database.with_extension("db-shm");
        if shm.exists() {
            std::fs::remove_file(&shm).unwrap();
        }
        let (path, report) = migration_report(&e, &["upgrade", "--minimal"]);
        for args in [
            vec!["install"],
            vec![
                "upgrade",
                "--apply",
                path.to_str().unwrap(),
                "--accept",
                migration_acceptance(&report),
            ],
        ] {
            let before = snapshot(&e.trk_dir());
            let (status, envelope) = e.run(&args);
            assert_ne!(status, 0, "{args:?}");
            assert_eq!(envelope["error"]["code"], code, "{envelope:#}");
            assert_eq!(
                envelope["error"]["database"],
                json!(std::fs::canonicalize(&database).unwrap())
            );
            assert_unchanged(&e.trk_dir(), before);
            assert!(!shm.exists());
        }
        drop(conn);
    }
}
