use super::*;

fn git(repo: &Path, args: &[&str]) {
    let out = StdCommand::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn run(e: &Env, cwd: &Path, args: &[&str], inherited_dir: bool) -> (i32, Value) {
    let mut command = e.cmd();
    command.current_dir(cwd).arg("--json").args(args);
    if inherited_dir {
        command.env("TRK_DIR", e.trk_dir());
    }
    let out = command.output().unwrap();
    let value = serde_json::from_slice(&out.stdout).unwrap();
    (out.status.code().unwrap(), value)
}

fn ok(e: &Env, cwd: &Path, args: &[&str]) -> Value {
    let (code, value) = run(e, cwd, args, false);
    assert_eq!(code, 0, "{args:?}: {value:#}");
    value["data"].clone()
}

fn copy_config(e: &Env, root: &Path, prefix: &str) {
    let mut config: toml::Table =
        toml::from_str(&std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap()).unwrap();
    config["issues"]["prefix"] = prefix.into();
    std::fs::write(
        root.join(".trk/config.toml"),
        toml::to_string_pretty(&config).unwrap(),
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
    ok(e, &root, &["install", "--minimal", "--prefix", "api"]);
    copy_config(e, &root, "api");
    ok(e, &root, &["create", "API issue", "--id", "api-4kq"]);
    ok(e, &root, &["note", "api-4kq", "Target project note"]);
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
    e.create(&["Local issue", "--id", "orch-4kq"]);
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
        for inherited_dir in [false, true] {
            let (code, value) = run(
                &e,
                &cwd,
                &[
                    "show",
                    "--verbose",
                    "../api:api-4kq",
                    "../api:4kq",
                    ".:4kq",
                    "4kq",
                    "orch-4kq",
                ],
                inherited_dir,
            );
            assert_eq!(code, 0, "{cwd:?}: {value:#}");
            let items = value["data"].as_array().unwrap();
            assert_eq!(items.len(), 5);
            for item in &items[..2] {
                assert_eq!(item["id"], "api-4kq");
                assert_eq!(item["title"], "API issue");
                assert_eq!(item["notes"][0]["body"], "Target project note");
                assert_eq!(item["routing"]["type"], "change");
                assert_eq!(
                    item["routing"]["route"]["workflow"]["identity"]["name"],
                    "fixture"
                );
            }
            for item in &items[2..] {
                assert_eq!(item["id"], "orch-4kq");
                assert_eq!(item["title"], "Local issue");
            }
        }
    }
    assert_eq!(snapshot(&target), before);
    e.err(&["show", "api-4kq"], 3, "not_found");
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
        let reference = format!("{}:api-4kq", path.display());
        assert_eq!(e.ok(&["show", &reference])["title"], "API issue");
    }
    let pretty = e
        .cmd()
        .args(["show", "../api:4kq", "--format", "pretty", "--no-color"])
        .output()
        .unwrap();
    assert!(pretty.status.success());
    let text = String::from_utf8(pretty.stdout).unwrap();
    assert!(text.contains("api-4kq"));
    assert!(text.contains("API issue"));
    assert!(text.contains("Target project note"));
}

#[test]
fn qualified_show_errors_do_not_initialize_migrate_or_modify_targets() {
    let e = Env::new();
    let target = api(&e);
    e.create(&["Only local", "--id", "orch-zzz"]);
    let before = snapshot(&target);
    let error = e.err(&["show", "../api:zzz"], 3, "not_found");
    assert!(error["message"].as_str().unwrap().contains("api"));
    assert!(error["hint"].as_str().unwrap().contains("trk list"));
    assert_eq!(error["issue"], "../api:zzz");
    assert_eq!(snapshot(&target), before);

    let missing = e.dir.path().join("missing");
    let error = e.err(&["show", "../missing:api-4kq"], 3, "not_found");
    assert!(error["hint"].as_str().unwrap().contains("checkout"));
    assert!(!missing.exists());

    let uninstalled = e.repo().join("uninstalled");
    std::fs::create_dir(&uninstalled).unwrap();
    let before = snapshot(&uninstalled);
    let error = e.err(&["show", "uninstalled:orch-zzz"], 3, "not_installed");
    assert!(error["message"].as_str().unwrap().contains("uninstalled"));
    assert!(error["hint"].as_str().unwrap().contains("trk install"));
    assert_eq!(snapshot(&uninstalled), before);

    let file = e.repo().join("not-a-directory");
    std::fs::write(&file, "keep").unwrap();
    e.err(&["show", "not-a-directory:api-4kq"], 3, "not_found");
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
    let error = e.err(&["show", "../api:api-4kq"], 1, "unsupported_database");
    assert!(
        error["hint"]
            .as_str()
            .unwrap()
            .contains("observers never migrate")
    );
    assert_eq!(snapshot(&target), before);

    for reference in [":api-4kq", "../api:", ".: "] {
        e.err(&["show", reference], 2, "bad_args");
    }
}

#[test]
fn qualified_show_preserves_target_ambiguity() {
    let e = Env::new();
    let target = api(&e);
    ok(
        &e,
        &target,
        &["create", "Second API issue", "--id", "api-4kr"],
    );
    let error = e.err(&["show", "../api:4k"], 3, "ambiguous_id");
    assert_eq!(error["candidates"], json!(["api-4kq", "api-4kr"]));
}

#[test]
fn qualified_show_uses_primary_root_for_subdirectory_projects_and_dot_selects_self() {
    let e = Env::new();
    let target = api(&e);
    let project = e.repo().join("services/web");
    std::fs::create_dir_all(&project).unwrap();
    let trk_dir = project.join(".trk");
    let trk_dir = trk_dir.to_str().unwrap();
    e.ok(&["--dir", trk_dir, "install", "--minimal", "--prefix", "web"]);
    copy_config(&e, &project, "web");
    e.ok(&["--dir", trk_dir, "create", "Web issue", "--id", "web-4kq"]);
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
        let issues = ok(&e, &cwd, &["show", "../api:4kq", ".:4kq"]);
        assert_eq!(issues[0]["id"], "api-4kq");
        assert_eq!(issues[1]["id"], "web-4kq");
    }
    let reference = format!("{}:4kq", target.display());
    assert_eq!(e.ok(&["show", &reference])["id"], "api-4kq");
}

#[test]
fn qualified_show_outside_git_uses_project_root() {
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
    let ok = |cwd: &Path, args: &[&str]| {
        let out = e
            .cmd()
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
    let project_dir = root.join(".trk");
    ok(
        &root,
        &[
            "--dir",
            project_dir.to_str().unwrap(),
            "install",
            "--minimal",
            "--prefix",
            "plain",
        ],
    );
    copy_config(&e, &root, "plain");
    ok(&root, &["create", "Plain issue", "--id", "plain-4kq"]);
    let dir = target.join(".trk");
    ok(
        &target,
        &[
            "--dir",
            dir.to_str().unwrap(),
            "install",
            "--minimal",
            "--prefix",
            "other",
        ],
    );
    copy_config(&e, &target, "other");
    ok(&target, &["create", "Other issue", "--id", "other-4kq"]);
    for cwd in [&root, &nested] {
        let issues = ok(cwd, &["show", "other:4kq", ".:4kq"]);
        assert_eq!(issues[0]["id"], "other-4kq");
        assert_eq!(issues[1]["id"], "plain-4kq");
    }
}

#[test]
fn qualified_show_reads_committed_wal_without_touching_source_or_reader_locks() {
    let e = Env::new();
    let target = api(&e);
    let database = target.join(".trk/trk.db");
    let store = trk_core::Store::open(&database, Default::default()).unwrap();
    // This commit remains in WAL while the connection above keeps it alive.
    ok(&e, &target, &["note", "api-4kq", "Committed WAL note"]);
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
    let shown = e.ok(&["show", "../api:4kq"]);
    assert_eq!(shown["notes"][1]["body"], "Committed WAL note");
    assert_eq!(snapshot(&target), before);
    store.conn().execute_batch("ROLLBACK").unwrap();

    store.conn().execute_batch("BEGIN IMMEDIATE").unwrap();
    let before = snapshot(&target);
    let error = e.err(&["show", "../api:4kq"], 5, "busy");
    assert!(error["hint"].as_str().unwrap().contains("retry"));
    assert_eq!(snapshot(&target), before);
    store.conn().execute_batch("ROLLBACK").unwrap();
    assert_eq!(
        e.ok(&["show", "../api:4kq"])["notes"][1]["body"],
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
        e.ok(&["show", "../api:4kq"])["notes"][1]["body"],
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
    let error = e.err(&["show", "../api:4kq"], 5, "busy");
    assert!(error["hint"].as_str().unwrap().contains("retry"));
    assert_eq!(snapshot(&target), before);
    store.conn().execute_batch("ROLLBACK").unwrap();
    assert_eq!(e.ok(&["show", "../api:4kq"])["title"], "API issue");
    assert_eq!(snapshot(&target), before);
}

#[test]
fn qualified_show_can_follow_local_reads_in_the_same_tracker() {
    let e = Env::new();
    e.create(&["Local issue", "--id", "orch-4kq"]);
    let issues = e.ok(&["show", "4kq", ".:4kq", "4kq", ".:4kq"]);
    for issue in issues.as_array().unwrap() {
        assert_eq!(issue["title"], "Local issue");
    }
}
