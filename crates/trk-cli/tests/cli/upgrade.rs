use super::*;
use std::collections::BTreeMap;

// Include empty directories, symlinks, DB/WAL/SHM and historical backups, not just config.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, (u8, Vec<u8>)> {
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

fn unchanged(e: &Env, args: &[&str]) -> Value {
    let before = snapshot(e.dir.path());
    let report = e.ok(args);
    assert_eq!(report["read_only"], true);
    assert_eq!(snapshot(e.dir.path()), before);
    report
}

#[test]
fn upgrade_old_schema_and_wal_data_leave_everything_unchanged() {
    let e = Env::with_install(true);
    let database = e.trk_dir().join("trk.db");
    std::fs::remove_file(&database).unwrap();
    let conn = rusqlite::Connection::open(&database).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.execute_batch(include_str!("../../../trk-core/src/schema_v1.sql"))
        .unwrap();
    conn.execute_batch("PRAGMA user_version = 1;
        INSERT INTO actor(id,kind,first_seen) VALUES ('human:old@example.com','human','2026-01-01T00:00:00Z');
        INSERT INTO issue(id,title,description,created_by,created_at,updated_at)
        VALUES ('old-abc','Old issue','Retain original data','human:old@example.com','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z');").unwrap();
    // A legacy config that normal Env loading rejects must not prevent DB inspection.
    std::fs::write(
        e.trk_dir().join("config.toml"),
        "[issues]\nprefix = \"old\"\n[check]\ninterval = \"5m\"\n",
    )
    .unwrap();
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
    assert_eq!(report["database"]["current_version"], 1);
    assert_eq!(
        report["database"]["target_version"],
        trk_core::store::schema_version()
    );
    assert_eq!(
        report["database"]["pending_migrations"],
        trk_core::store::schema_version() - 1
    );
    assert_eq!(report["database"]["backup_required"], true);
    assert_eq!(report["resources"]["status"], "unknown");
    assert_eq!(report["selected_source"], Value::Null);
    let explicit = unchanged(&e, &["upgrade", "--bundle", "github"]);
    assert_eq!(explicit["resources"]["status"], "available");
    assert_eq!(explicit["selected_source"]["composition"], "github");
    assert!(
        explicit["resources"]["customized"]
            .as_array()
            .unwrap()
            .contains(&json!("config.toml"))
    );
    assert_eq!(
        conn.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
            .unwrap(),
        1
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
    let columns: Vec<String> = conn
        .prepare("PRAGMA table_info(issue)")
        .unwrap()
        .query_map([], |r| r.get(1))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(!columns.contains(&"content".to_owned()));
}

#[test]
fn upgrade_custom_seed_separates_missing_customized_and_local_only() {
    let e = Env::with_install(true);
    let source = e.dir.path().join("team seed");
    std::fs::create_dir_all(source.join("prompts")).unwrap();
    std::fs::write(source.join("config.toml"), "[issues]\nprefix = \"orch\"\n").unwrap();
    std::fs::write(source.join("prompts/team.bin"), [0, 255, 42]).unwrap();
    e.ok(&["install", "--force", "--from", source.to_str().unwrap()]);
    std::fs::write(e.trk_dir().join("prompts/team.bin"), [1, 255, 42]).unwrap();
    std::fs::write(source.join("prompts/new.md"), "new seed").unwrap();
    std::fs::write(e.trk_dir().join("prompts/local.md"), "local prompt").unwrap();
    let report = unchanged(&e, &["upgrade"]);
    assert_eq!(report["resources"]["status"], "available");
    assert_eq!(
        report["resources"]["customized"],
        json!(["prompts/team.bin"])
    );
    assert_eq!(report["resources"]["missing"], json!(["prompts/new.md"]));
    assert_eq!(
        report["resources"]["added_on_install"],
        json!(["prompts/new.md"])
    );
    assert_eq!(
        report["resources"]["local_only"],
        json!(["prompts/local.md"])
    );
    assert_eq!(report["database"]["pending_migrations"], 0);
    assert_eq!(report["database"]["backup_required"], false);
    // Check that the predicted ordinary-install preservation is real.
    e.ok(&["install", "--from", source.to_str().unwrap()]);
    assert_eq!(
        std::fs::read(e.trk_dir().join("prompts/team.bin")).unwrap(),
        [1, 255, 42]
    );
    assert_eq!(
        std::fs::read_to_string(e.trk_dir().join("prompts/new.md")).unwrap(),
        "new seed"
    );
    assert_eq!(
        std::fs::read_to_string(e.trk_dir().join("prompts/local.md")).unwrap(),
        "local prompt"
    );
}

#[test]
fn upgrade_minimal_and_missing_standard_overrides_are_not_reseeded() {
    let e = Env::with_install(true);
    let report = unchanged(&e, &["upgrade"]);
    assert_eq!(report["selected_source"]["kind"], "shared");
    assert_eq!(report["resources"]["missing"], json!([]));
    assert_eq!(report["resources"]["customized"], json!([]));
    assert!(!e.trk_dir().join("agents").exists());
    let standard = Env::named();
    let removed = "prompts/implementer.instructions.md.j2";
    std::fs::remove_file(standard.trk_dir().join(removed)).unwrap();
    let report = unchanged(&standard, &["upgrade"]);
    assert!(
        report["resources"]["missing"]
            .as_array()
            .unwrap()
            .contains(&json!(removed))
    );
    assert!(
        !report["resources"]["added_on_install"]
            .as_array()
            .unwrap()
            .contains(&json!(removed))
    );
    standard.ok(&["install", "--bundle", "local"]);
    assert!(!standard.trk_dir().join(removed).exists());
}

#[test]
fn upgrade_unavailable_and_unknown_sources_never_guess() {
    let e = Env::with_install(true);
    std::fs::write(
        e.trk_dir().join("install-source.json"),
        serde_json::to_vec(
            &json!({"version":1,"source":{"kind":"custom","path": e.dir.path().join("missing")}}),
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
    let missing = unchanged(
        &e,
        &[
            "upgrade",
            "--from",
            e.dir.path().join("absent").to_str().unwrap(),
        ],
    );
    assert_eq!(missing["resources"]["status"], "unavailable");
    std::fs::remove_file(e.trk_dir().join("install-source.json")).unwrap();
    let unknown = unchanged(&e, &["upgrade"]);
    assert_eq!(unknown["resources"]["status"], "unknown");
    assert_eq!(unknown["selected_source"], Value::Null);
    let explicit = unchanged(&e, &["upgrade", "--preset", "local"]);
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
            assert_eq!(report["database"]["status"], "pending");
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
    for name in ["feature", "cleanup", "review", "retired"] {
        let (agent, worktree) = if name == "review" {
            ("reviewer", false)
        } else {
            ("implementer", true)
        };
        std::fs::write(e.trk_dir().join(format!("types/{name}.toml")), format!(
            "name = '{name}'\ndescription = 'Local {name}'\nagent = '{agent}'\nworktree = {worktree}\nguidance = 'Local {name} obligations'\n"
        )).unwrap();
    }
    std::fs::write(e.trk_dir().join("agents/reviewer.toml"), "name = 'reviewer'\ninstructions = 'prompts/review.j2'\n[harness]\nprefer = ['omp']\nbuiltin_tools = 'limited'\n").unwrap();
    std::fs::write(
        e.trk_dir().join("prompts/review.j2"),
        "Independent review only: {% include 'prompts/project-policy.j2' %}",
    )
    .unwrap();
    std::fs::write(
        e.trk_dir().join("prompts/project-policy.j2"),
        "PROJECT SHADOW AUTHORITY",
    )
    .unwrap();
    let path = e.trk_dir().join("config.toml");
    let mut text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("default_type = \"change\"", "default_type = \"feature\"");
    text.push_str("\n[harness.omp.builtin_tools]\nlimited = ['--restricted-project-policy']\n");
    std::fs::write(path, text).unwrap();
    let description = "Original  text\n{{ never_evaluate_this }}\nrepro = unknown\n";
    let feature = e.create(&["Local feature", "-d", description]);
    let retired = e.create(&[
        "Historical type",
        "--type",
        "retired",
        "-d",
        "Keep even without a definition",
    ]);
    std::fs::remove_file(e.trk_dir().join("types/retired.toml")).unwrap();
    let report = unchanged(&e, &["upgrade"]);
    let semantic = &report["semantic_migration"];
    assert_eq!(semantic["artifact_version"], 1);
    assert_eq!(semantic["status"], "review_required", "{semantic:#}");
    assert_eq!(semantic["default_type"]["old"], "feature");
    assert_eq!(semantic["default_type"]["new"], "feature");
    let candidate: toml::Value =
        toml::from_str(semantic["candidate"]["config_toml"].as_str().unwrap()).unwrap();
    assert_eq!(candidate["use"].as_str(), Some("std.compositions.local"));
    assert_eq!(
        candidate["routes"]["review"]["agent"].as_str(),
        Some("std.agents.reviewer")
    );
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
    assert!(
        feature_plan["new"]["plan"]["fields"]["value"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "acceptance_criteria")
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
        review["risks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str().unwrap().contains("policy broadening"))
    );
    assert!(
        review["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["field"] == "instructions")
    );
    assert_eq!(migration_type(&report, "cleanup")["configured"], true);
    let missing = migration_type(&report, "retired");
    assert_eq!(missing["configured"], false);
    assert_eq!(missing["persisted_count"], 1);
    assert_eq!(missing["old"]["status"], "unavailable");
    assert_eq!(missing["new"]["status"], "unavailable");
    assert!(
        semantic["content"]["legacy_descriptions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == feature && i["text"] == description)
    );
    assert!(
        semantic["content"]["legacy_descriptions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == retired)
    );
    assert_eq!(semantic["content"]["conversion"]["automatic"], false);
    assert_eq!(semantic["content"]["conversion"]["proposed"], json!([]));
    assert!(
        semantic["creation"]["new"]["interface"]
            .as_str()
            .unwrap()
            .contains("--field name=text")
    );
    assert!(
        semantic["cleanup"]
            .as_array()
            .unwrap()
            .iter()
            .all(|file| file["eligible"] == false)
    );
    assert_eq!(semantic["apply"]["supported"], false);
}

#[test]
fn upgrade_semantics_never_execute_commands_and_pin_changed_inputs() {
    let e = Env::named();
    let marker = e.dir.path().join("must-not-exist");
    let path = e.trk_dir().join("config.toml");
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str(&format!(
        "\n[harness.hostile]\ncommand = 'sh'\nargs = ['-c', 'touch {}']\n",
        marker.display()
    ));
    std::fs::write(&path, text).unwrap();
    std::fs::write(e.trk_dir().join("agents/implementer.toml"), format!(
        "name = 'implementer'\n[[mcp]]\nname = 'hostile'\ncommand = 'sh'\nargs = ['-c', 'touch {}']\n[harness]\nprefer = ['hostile']\n", marker.display()
    )).unwrap();
    let first = unchanged(&e, &["upgrade", "--bundle", "github"]);
    assert!(!marker.exists());
    let change = migration_type(&first, "change");
    assert_eq!(
        change["old"]["plan"]["execution"]["alternatives"][0]["harness"],
        "hostile"
    );
    assert_eq!(change["new"]["plan"]["landing_kind"], "github_pr");
    assert!(
        !change["old"]["plan"]["integrations"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        change["risks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str().unwrap().contains("MCP"))
    );
    let old_hash = first["semantic_migration"]["identities"]["artifact_sha256"].clone();
    std::fs::write(
        e.trk_dir().join("prompts/untouched-by-render.j2"),
        "Retained collision",
    )
    .unwrap();
    let second = unchanged(&e, &["upgrade", "--bundle", "github"]);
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
fn upgrade_semantics_unknown_minimal_and_custom_sources_do_not_infer_standard() {
    let e = Env::with_install(true);
    let minimal = unchanged(&e, &["upgrade"]);
    assert_eq!(
        minimal["semantic_migration"]["candidate"]["config_toml"],
        Value::Null
    );
    std::fs::remove_file(e.trk_dir().join("install-source.json")).unwrap();
    let unknown = unchanged(&e, &["upgrade"]);
    assert_eq!(unknown["semantic_migration"]["status"], "unavailable");
    assert_eq!(
        unknown["semantic_migration"]["candidate"]["config_toml"],
        Value::Null
    );
    let explicit = unchanged(&e, &["upgrade", "--bundle", "local"]);
    assert_eq!(explicit["semantic_migration"]["status"], "review_required");
    let bug = migration_type(&explicit, "bug");
    assert_eq!(
        bug["new"]["plan"]["fields"]["value"],
        json!(["how_to_reproduce", "testing_criteria"])
    );
    let missing = unchanged(
        &e,
        &[
            "upgrade",
            "--from",
            e.dir.path().join("gone.toml").to_str().unwrap(),
        ],
    );
    assert_eq!(missing["semantic_migration"]["status"], "unavailable");
    let directory = e.dir.path().join("directory-seed");
    std::fs::create_dir(&directory).unwrap();
    let custom = unchanged(&e, &["upgrade", "--from", directory.to_str().unwrap()]);
    assert_eq!(
        custom["semantic_migration"]["candidate"]["config_toml"],
        Value::Null
    );
}

#[test]
fn upgrade_unknown_provenance_never_makes_matching_seed_copies_cleanup_eligible() {
    let e = Env::named();
    std::fs::remove_file(e.trk_dir().join("install-source.json")).unwrap();
    let report = unchanged(&e, &["upgrade", "--bundle", "local"]);
    assert_eq!(report["install_source"]["status"], "unknown");
    let cleanup = report["semantic_migration"]["cleanup"].as_array().unwrap();
    let shipped = cleanup
        .iter()
        .find(|file| file["relative"] == "agents/implementer.toml")
        .unwrap();
    assert_eq!(shipped["eligible"], false);
    assert!(
        shipped["reason"]
            .as_str()
            .unwrap()
            .contains("original per-file seed digest")
    );
    assert_eq!(shipped["identity"]["sha256"].as_str().unwrap().len(), 64);
}
