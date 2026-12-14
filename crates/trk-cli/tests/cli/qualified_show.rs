use super::*;

fn git(repo: &Path, args: &[&str]) {
    let out = StdCommand::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn ok(e: &Env, cwd: &Path, root: &Path, args: &[&str]) -> Value {
    let out = e
        .cmd()
        .env("TRK_HOME", root.join(".trk"))
        .current_dir(cwd)
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(out.status.success(), "{args:?}: {value:#}");
    value["data"].clone()
}

fn copy_config(e: &Env, root: &Path) {
    std::fs::copy(
        e.trk_dir().join("config.toml"),
        root.join(".trk/config.toml"),
    )
    .unwrap();
}

fn api(e: &Env) -> PathBuf {
    let root = e.dir.path().join("api");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(
        &root,
        &[
            "-c",
            "user.email=t@e.st",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ],
    );
    ok(e, &root, &root, &["install", "--minimal"]);
    copy_config(e, &root);
    ok(
        e,
        &root,
        &root,
        &["create", "--repo", ".", "API issue", "--id", "004kq"],
    );
    ok(e, &root, &root, &["note", "004kq", "Target project note"]);
    std::fs::canonicalize(root).unwrap()
}

fn snapshot(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    fn visit(root: &Path, path: &Path, files: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(root, &path, files);
            } else {
                // A parent-process close of DB/SHM would release this test's
                // live SQLite record locks. Inspect those in a child instead.
                let bytes = if path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("trk.db")
                {
                    let out = StdCommand::new("cat").arg(&path).output().unwrap();
                    assert!(out.status.success());
                    out.stdout
                } else {
                    std::fs::read(&path).unwrap()
                };
                files.insert(path.strip_prefix(root).unwrap().to_owned(), bytes);
            }
        }
    }
    let mut files = std::collections::BTreeMap::new();
    visit(root, root, &mut files);
    files
}

#[test]
fn qualified_show_is_stable_from_root_nested_directory_and_linked_worktree() {
    let e = Env::new();
    let target = api(&e);
    e.create(&["Local issue", "--id", "004kq"]);
    let nested = e.repo().join("nested/deeper");
    std::fs::create_dir_all(&nested).unwrap();
    let worktree = e.dir.path().join("issue-worktree");
    git(
        &e.repo(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "issue",
            worktree.to_str().unwrap(),
        ],
    );
    let before = snapshot(&target);
    for cwd in [e.repo(), nested, worktree] {
        let items = ok(
            &e,
            &cwd,
            &e.repo(),
            &["show", "--verbose", "../api:004kq", ".:004kq", "004kq"],
        );
        let items = items.as_array().unwrap();
        assert_eq!(items.len(), 3);
        let item = &items[0];
        assert_eq!(item["id"], "004kq");
        assert_eq!(item["title"], "API issue");
        assert_eq!(item["notes"][0]["body"], "Target project note");
        assert_eq!(item["routing"]["type"], "change");
        assert_eq!(
            item["routing"]["route"]["workflow"]["identity"]["name"],
            "fixture"
        );
        for item in &items[1..] {
            assert_eq!(item["id"], "004kq");
            assert_eq!(item["title"], "Local issue");
        }
    }
    assert_eq!(snapshot(&target), before);
    e.err(&["show", "../api:04kq"], 3, "not_found");
}

#[test]
fn qualified_show_accepts_absolute_paths_spaces_and_target_worktrees() {
    let e = Env::new();
    let target = api(&e);
    let worktree = e.dir.path().join("api linked checkout");
    git(
        &target,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "issue",
            worktree.to_str().unwrap(),
        ],
    );
    for path in [target, worktree] {
        let reference = format!("{}:004kq", path.display());
        assert_eq!(e.ok(&["show", &reference])["title"], "API issue");
    }
    let pretty = e
        .cmd()
        .args(["show", "../api:004kq", "--format", "pretty", "--no-color"])
        .output()
        .unwrap();
    assert!(pretty.status.success());
    let text = String::from_utf8(pretty.stdout).unwrap();
    assert!(text.contains("004kq"));
    assert!(text.contains("API issue"));
    assert!(text.contains("Target project note"));
}

#[test]
fn qualified_show_errors_do_not_initialize_migrate_or_modify_targets() {
    let e = Env::new();
    let target = api(&e);
    e.create(&["Only local", "--id", "00zzz"]);
    let before = snapshot(&target);
    let error = e.err(&["show", "../api:00zzz"], 3, "not_found");
    assert!(error["message"].as_str().unwrap().contains("api"));
    assert!(error["hint"].as_str().unwrap().contains("trk list"));
    assert_eq!(error["issue"], "../api:00zzz");
    assert_eq!(snapshot(&target), before);

    let missing = e.dir.path().join("missing");
    let error = e.err(&["show", "../missing:004kq"], 3, "not_found");
    assert!(error["hint"].as_str().unwrap().contains("checkout"));
    assert!(!missing.exists());

    let uninstalled = e.repo().join("uninstalled");
    std::fs::create_dir(&uninstalled).unwrap();
    let before = snapshot(&uninstalled);
    let error = e.err(&["show", "uninstalled:00zzz"], 3, "not_installed");
    assert!(error["message"].as_str().unwrap().contains("uninstalled"));
    assert!(error["hint"].as_str().unwrap().contains("trk install"));
    assert_eq!(snapshot(&uninstalled), before);

    let file = e.repo().join("not-a-directory");
    std::fs::write(&file, "keep").unwrap();
    e.err(&["show", "not-a-directory:004kq"], 3, "not_found");
    assert_eq!(std::fs::read_to_string(file).unwrap(), "keep");

    let store = trk_core::Store::open(&target.join(".trk/trk.db"), Default::default()).unwrap();
    let version: u32 = store
        .conn()
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    store
        .conn()
        .pragma_update(None, "user_version", version - 1)
        .unwrap();
    drop(store);
    let before = snapshot(&target);
    let error = e.err(&["show", "../api:004kq"], 1, "unsupported_database");
    assert!(
        error["hint"]
            .as_str()
            .unwrap()
            .contains("observers never migrate")
    );
    assert_eq!(snapshot(&target), before);

    for reference in [":004kq", "../api:", ".: "] {
        e.err(&["show", reference], 2, "bad_args");
    }
}

#[test]
fn qualified_show_rejects_partial_ids_in_the_selected_tracker() {
    let e = Env::new();
    let target = api(&e);
    ok(
        &e,
        &target,
        &target,
        &["create", "--repo", ".", "Second API issue", "--id", "004kr"],
    );
    e.err(&["show", "../api:004k"], 3, "not_found");
    assert_eq!(e.ok(&["show", "../api:004kr"])["title"], "Second API issue");
}

#[test]
fn qualified_show_resolves_explicit_paths_from_the_primary_checkout() {
    let e = Env::new();
    let target = api(&e);
    let project = e.repo().join("services/web");
    std::fs::create_dir_all(&project).unwrap();
    e.create(&["Root issue", "--id", "004kq"]);
    ok(&e, &project, &project, &["install", "--minimal"]);
    std::fs::write(
        project.join(".trk/config.toml"),
        r#"schema = 2
        [issues]
        default_type = "web"
        [types.web]
        repository = "optional"
        fields = []
        [imports]
        std = "builtin:standard@1"
        [routes.web]
        agent = "std.agents.researcher"
        workflow = "std.workflows.notes"
        [compute]
        default = "std.compute.normal"
    "#,
    )
    .unwrap();
    ok(
        &e,
        &project,
        &project,
        &["create", "Web issue", "--id", "004kq"],
    );
    let nested = project.join("nested");
    std::fs::create_dir(&nested).unwrap();
    let worktree = e.dir.path().join("web-worktree");
    git(
        &e.repo(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "web",
            worktree.to_str().unwrap(),
        ],
    );
    let worktree_project = worktree.join("services/web");
    std::fs::create_dir_all(&worktree_project).unwrap();
    for cwd in [project, nested, worktree_project] {
        let issues = ok(
            &e,
            &cwd,
            &e.repo(),
            &[
                "show",
                "../api:004kq",
                "services/web:004kq",
                ".:004kq",
                "004kq",
            ],
        );
        assert_eq!(issues[0]["title"], "API issue");
        assert_eq!(issues[1]["title"], "Web issue");
        assert_eq!(issues[2]["title"], "Root issue");
        assert_eq!(issues[3]["title"], "Root issue");
    }
    let reference = format!("{}:004kq", target.display());
    assert_eq!(e.ok(&["show", &reference])["title"], "API issue");
}

#[test]
fn qualified_show_outside_git_reads_explicit_targets_without_switching_home() {
    let e = Env::new();
    // Deliberately enclose the plain project in a disposable Git repository.
    // Worktree-local TMPDIR must not turn this into a Git-resolution test.
    let ceiling = std::fs::canonicalize(e.repo()).unwrap();
    e.configure(|config| {
        config["types"]["change"]
            .as_table_mut()
            .unwrap()
            .insert("repository".into(), "optional".into());
        config["routes"]["change"]["workflow"] = "workflows.scratch".into();
        config["workflows"].as_table_mut().unwrap().insert(
            "scratch".into(),
            toml::Value::try_from(json!({
                "workspace": "session_directory", "deliverable": "notes"
            }))
            .unwrap(),
        );
    });
    let ok = |cwd: &Path, root: &Path, args: &[&str]| {
        let out = e
            .cmd()
            .env("TRK_HOME", root.join(".trk"))
            .env("GIT_CEILING_DIRECTORIES", &ceiling)
            .current_dir(cwd)
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(out.status.success(), "{args:?}: {value:#}");
        value["data"].clone()
    };
    let root = e.repo().join("plain");
    let target = root.join("other");
    let nested = root.join("nested");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::create_dir(&nested).unwrap();
    ok(&root, &root, &["install", "--minimal"]);
    copy_config(&e, &root);
    ok(&root, &root, &["create", "Plain issue", "--id", "004kq"]);
    ok(&target, &target, &["install", "--minimal"]);
    copy_config(&e, &target);
    ok(
        &target,
        &target,
        &["create", "Other issue", "--id", "004kq"],
    );
    for (cwd, reference) in [(&root, "other:004kq"), (&nested, "../other:004kq")] {
        let issues = ok(cwd, &root, &["show", reference, "004kq"]);
        assert_eq!(issues[0]["title"], "Other issue");
        assert_eq!(issues[1]["title"], "Plain issue");
    }
}

#[test]
fn qualified_show_reads_committed_wal_without_touching_source_or_reader_locks() {
    let e = Env::new();
    let target = api(&e);
    let database = target.join(".trk/trk.db");
    let store = trk_core::Store::open(&database, Default::default()).unwrap();
    // This commit remains in WAL while the connection above keeps it alive.
    ok(
        &e,
        &target,
        &target,
        &["note", "004kq", "Committed WAL note"],
    );
    assert!(
        std::fs::metadata(target.join(".trk/trk.db-wal"))
            .unwrap()
            .len()
            > 0
    );
    store
        .conn()
        .execute_batch("BEGIN; SELECT count(*) FROM sqlite_schema;")
        .unwrap();
    let before = snapshot(&target);
    let shown = e.ok(&["show", "../api:004kq"]);
    assert_eq!(shown["notes"][1]["body"], "Committed WAL note");
    assert_eq!(snapshot(&target), before);
    store.conn().execute_batch("ROLLBACK").unwrap();

    store.conn().execute_batch("BEGIN IMMEDIATE").unwrap();
    let before = snapshot(&target);
    let error = e.err(&["show", "../api:004kq"], 5, "busy");
    assert!(error["hint"].as_str().unwrap().contains("retry"));
    assert_eq!(snapshot(&target), before);
    store.conn().execute_batch("ROLLBACK").unwrap();
    assert_eq!(
        e.ok(&["show", "../api:004kq"])["notes"][1]["body"],
        "Committed WAL note"
    );

    // Reconstruct a valid post-crash state: committed WAL, no WAL index.
    let database_bytes = std::fs::read(&database).unwrap();
    let wal = target.join(".trk/trk.db-wal");
    let wal_bytes = std::fs::read(&wal).unwrap();
    drop(store);
    std::fs::write(&database, database_bytes).unwrap();
    std::fs::write(&wal, wal_bytes).unwrap();
    assert!(!target.join(".trk/trk.db-shm").exists());
    let before = snapshot(&target);
    assert_eq!(
        e.ok(&["show", "../api:004kq"])["notes"][1]["body"],
        "Committed WAL note"
    );
    assert_eq!(snapshot(&target), before);
}

#[test]
fn qualified_show_without_wal_index_requires_exclusive_database_lock() {
    let e = Env::new();
    let target = api(&e);
    let database = target.join(".trk/trk.db");
    let store = trk_core::Store::open(&database, Default::default()).unwrap();
    store
        .conn()
        .execute_batch("PRAGMA journal_mode=DELETE; BEGIN; SELECT count(*) FROM sqlite_schema;")
        .unwrap();
    assert!(!target.join(".trk/trk.db-shm").exists());
    let before = snapshot(&target);
    let error = e.err(&["show", "../api:004kq"], 5, "busy");
    assert!(error["hint"].as_str().unwrap().contains("retry"));
    assert_eq!(snapshot(&target), before);
    store.conn().execute_batch("ROLLBACK").unwrap();
    assert_eq!(e.ok(&["show", "../api:004kq"])["title"], "API issue");
    assert_eq!(snapshot(&target), before);
}

#[test]
fn qualified_show_can_follow_local_reads_in_the_same_tracker() {
    let e = Env::new();
    e.create(&["Local issue", "--id", "004kq"]);
    let issues = e.ok(&["show", "004kq", ".:004kq", "004kq", ".:004kq"]);
    for issue in issues.as_array().unwrap() {
        assert_eq!(issue["title"], "Local issue");
    }
}
