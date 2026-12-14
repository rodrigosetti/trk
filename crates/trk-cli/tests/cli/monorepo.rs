use super::*;

fn git(repo: &Path, args: &[&str]) -> String {
    let out = StdCommand::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn success(e: &Env, home: &Path, cwd: &Path, args: &[&str]) -> Value {
    let out = e
        .cmd()
        .env("TRK_HOME", home)
        .current_dir(cwd)
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(out.status.success(), "{args:?}: {value:#}");
    value["data"].clone()
}

fn project_workflow(relative: &str, external: bool) {
    let e = Env::new();
    let repo = e.repo().canonicalize().unwrap();
    let project = repo.join(relative);
    let trk = e.dir.path().canonicalize().unwrap().join("tracker home");
    std::fs::rename(e.trk_dir(), &trk).unwrap();
    let run = |cwd: &Path, args: &[&str]| success(&e, &trk, cwd, args);
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join("src/example"), "tracked project\n").unwrap();
    git(&repo, &["add", "."]);
    git(
        &repo,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            "project sources",
        ],
    );
    let config = trk.join("config.toml");
    let mut settings: toml::Table =
        toml::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    let outside = trk.parent().unwrap().join("external-worktrees");
    if external {
        settings["run"]["worktrees"] = outside.to_str().unwrap().into();
    }
    let mut text = toml::to_string(&settings).unwrap();
    text.push_str(
        "\n[harnesses.cwd-proof]\nextends = 'std.harnesses.omp'\ncommand = 'sh'\n\
         args = ['-c', 'pwd > \"{{session_dir}}/observed-cwd\"']\n",
    );
    std::fs::write(config, text).unwrap();
    run(&project, &["install"]);
    assert!(!project.join(".trk").exists());
    assert!(!repo.join(".trk").exists());
    assert!(
        e.dir
            .path()
            .join("home/.agents/skills/trk/SKILL.md")
            .is_file()
    );
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");

    let issue = run(
        &project,
        &["create", "--repo", ".", "Exercise project worktree"],
    );
    let id = issue["id"].as_str().unwrap();
    let preview = run(
        &project,
        &["run", id, "--harness", "harnesses.cwd-proof", "--dry-run"],
    );
    let worktree = PathBuf::from(preview["workspace"]["worktree"].as_str().unwrap());
    if external {
        assert_eq!(worktree, outside.join(id));
    } else {
        assert!(worktree.starts_with(trk.join("worktrees")));
    }
    let cwd = worktree.join(relative);
    assert_eq!(
        Path::new(preview["workspace"]["cwd"].as_str().unwrap()),
        worktree.as_path()
    );
    let launched = run(
        &project,
        &[
            "run",
            id,
            "--harness",
            "harnesses.cwd-proof",
            "--foreground",
        ],
    );
    assert_eq!(launched["exit_code"], 0);
    assert!(worktree.join(".git").is_file());
    assert!(!worktree.join(".agents/skills/trk").exists());
    assert!(cwd.join("src/example").is_file());
    assert_eq!(
        git(&worktree, &["branch", "--show-current"]),
        format!("trk/{id}")
    );

    let shown = run(&cwd, &["show", id]);
    assert_eq!(shown["state"], "open");
    assert!(shown["claim"].is_null());
    let actor = launched["actor"].as_str().unwrap();
    let observed = trk
        .join("sessions")
        .join(actor.rsplit(':').next().unwrap())
        .join("observed-cwd");
    assert_eq!(
        std::fs::read_to_string(observed).unwrap().trim(),
        worktree.to_str().unwrap()
    );
    assert_eq!(git(&worktree, &["status", "--porcelain"]), "");

    // A manual claim from below the session root must still record that root.
    let manual = run(&cwd, &["create", "--repo", ".", "Manual claim"]);
    let manual_id = manual["id"].as_str().unwrap();
    let claim = run(&cwd, &["claim", manual_id]);
    assert_eq!(claim["claim"]["worktree"], json!(worktree));
    run(&cwd, &["release", manual_id]);

    // The foreground session has ended; manual completion needs a new actor,
    // not a metadata-less reclaim of the retired launched-session identity.
    let checker = "agent:cwd-proof:manual-check";
    let claim = run(&cwd, &["--as", checker, "claim", id]);
    assert_eq!(claim["claim"]["worktree"], json!(worktree));
    run(
        &cwd,
        &[
            "--as",
            checker,
            "close",
            id,
            "-m",
            "Verified project layout",
        ],
    );
    assert_eq!(run(&project, &["show", id])["state"], "closed");

    let protected = run(&cwd, &["gc", id]);
    assert_eq!(protected["issues"][0]["worktree"]["status"], "skipped");
    assert!(worktree.exists());
    let collected = run(&project, &["gc", id]);
    assert_eq!(
        collected["issues"][0]["worktree"]["status"], "removed",
        "{collected:#}"
    );
    assert_eq!(
        collected["issues"][0]["branch"]["status"], "removed",
        "{collected:#}"
    );
    assert!(!worktree.exists());
}

#[test]
fn nested_invocations_run_at_the_checkout_root_and_protect_active_worktrees() {
    for external in [false, true] {
        project_workflow("services/api", external);
    }
}

#[test]
fn repository_root_invocations_keep_run_and_gc_behavior() {
    for external in [false, true] {
        project_workflow("", external);
    }
}

#[test]
fn home_in_another_repository_does_not_select_the_checkout_for_preview_review_or_launch() {
    let e = Env::new();
    let repo = e.repo().canonicalize().unwrap();
    let project = repo.join("services/api");
    let other = e.dir.path().canonicalize().unwrap().join("other");
    let state = other.join("custom state");
    let worktrees = e.dir.path().canonicalize().unwrap().join("external trees");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir(&other).unwrap();
    git(&other, &["init", "-q", "-b", "other"]);
    e.configure(|config| {
        config["run"]["worktrees"] = worktrees.to_str().unwrap().into();
        config["types"]["change"].as_table_mut().unwrap().insert(
            "guidance".into(),
            toml::Value::try_from(["kit.prompts.info"]).unwrap(),
        );
        config["imports"]
            .as_table_mut()
            .unwrap()
            .insert("kit".into(), "kit/bundle.toml".into());
    });
    std::fs::rename(e.trk_dir(), &state).unwrap();
    let kit = state.join("kit");
    std::fs::create_dir(&kit).unwrap();
    std::fs::write(
        kit.join("bundle.toml"),
        "schema = 2\n[exports.prompts]\ninfo = 'prompts.info'\n[prompts.info]\nsource = 'file'\npath = 'main.j2'\n",
    ).unwrap();
    std::fs::write(kit.join("main.j2"), "{% include 'source.j2' %}").unwrap();
    std::fs::write(kit.join("source.j2"), "DECLARING BUNDLE {{ project.root }}").unwrap();
    std::fs::write(state.join("source.j2"), "wrong source").unwrap();
    let selected = |args: &[&str]| success(&e, &state, &project, args);
    let issue = selected(&[
        "create",
        "--repo",
        ".",
        "Keep the checkout and runtime distinct",
    ]);
    let id = issue["id"].as_str().unwrap();
    let worktree = worktrees.join(id);
    let preview = selected(&["run", id, "--dry-run", "--full"]);
    assert_eq!(preview["workspace"]["worktree"], json!(worktree));
    assert_eq!(preview["workspace"]["cwd"], json!(worktree));
    assert!(
        preview["instructions"]
            .as_str()
            .unwrap()
            .contains(&format!("DECLARING BUNDLE {}", repo.display()))
    );
    let agent = selected(&["agent", "preview", "agents.worker", "--issue", id]);
    assert_eq!(agent["workspace"], preview["workspace"]);
    let report = selected(&["upgrade"]);
    let change = report["semantic_migration"]["types"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["type"] == "change")
        .unwrap();
    for version in ["old", "new"] {
        assert_eq!(
            change[version]["plan"]["workspace"]["cwd"],
            json!(worktrees.join("migration-preview"))
        );
    }
    assert!(!worktree.exists());
    let prepared = selected(&["run", id, "--print", "--full"]);
    assert_eq!(prepared["workspace"], preview["workspace"]);
    let session = Path::new(prepared["identity"]["session_dir"].as_str().unwrap());
    assert!(session.starts_with(state.join("sessions")));
    assert!(session.join("briefing.md").is_file());
    assert_eq!(
        git(&worktree, &["branch", "--show-current"]),
        format!("trk/{id}")
    );
    assert!(git(&repo, &["worktree", "list", "--porcelain"]).contains(worktree.to_str().unwrap()));
    assert!(!repo.join(".trk").exists());
    assert!(!project.join(".trk").exists());
}
