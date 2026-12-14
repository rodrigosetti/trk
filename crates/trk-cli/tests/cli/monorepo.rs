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

fn success(mut command: Command, cwd: &Path, args: &[&str]) -> Value {
    let out = command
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
    // Explicit installation allows a project below an existing root project.
    success(
        e.cmd(),
        &project,
        &["--dir", ".trk", "install", "--minimal"],
    );
    let trk = project.join(".trk");
    let config = trk.join("config.toml");
    let mut text = std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap();
    text = text.replace("links = []", "links = [\".claude/skills/trk\"]");
    if external {
        let outside = e
            .dir
            .path()
            .canonicalize()
            .unwrap()
            .join("external-worktrees");
        text = text.replace(
            "worktrees = \".trk/worktrees\"",
            &format!("worktrees = {:?}", outside.to_str().unwrap()),
        );
    }
    text.push_str(
        "\n[harnesses.cwd-proof]\nextends = 'std.harnesses.omp'\ncommand = 'sh'\n\
         args = ['-c', 'pwd > \"{{session_dir}}/observed-cwd\"']\n",
    );
    std::fs::write(config, text).unwrap();
    success(e.cmd(), &project, &["--dir", ".trk", "install"]);
    for path in [".agents/skills/trk/SKILL.md", ".claude/skills/trk"] {
        git(&project, &["check-ignore", path]);
    }
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");

    let issue = success(e.cmd(), &project, &["create", "Exercise project worktree"]);
    let id = issue["id"].as_str().unwrap();
    let preview = success(
        e.cmd(),
        &project,
        &["run", id, "--harness", "harnesses.cwd-proof", "--dry-run"],
    );
    let worktree = PathBuf::from(preview["workspace"]["worktree"].as_str().unwrap());
    let cwd = if relative.is_empty() {
        worktree.clone()
    } else {
        worktree.join(relative)
    };
    assert_eq!(
        Path::new(preview["workspace"]["cwd"].as_str().unwrap()),
        cwd.as_path()
    );
    let launched = success(
        e.cmd(),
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
    assert!(cwd.join("src/example").is_file());
    assert_eq!(
        git(&worktree, &["branch", "--show-current"]),
        format!("trk/{id}")
    );

    // No TRK_DIR: discovery must map the session's path to the primary project,
    // including when a root project exists and when worktrees live outside it.
    let shown = success(e.cmd(), &cwd, &["show", id]);
    assert_eq!(shown["state"], "open");
    assert!(shown["claim"].is_null());
    let actor = launched["actor"].as_str().unwrap();
    let observed = trk
        .join("sessions")
        .join(actor.rsplit(':').next().unwrap())
        .join("observed-cwd");
    assert_eq!(
        std::fs::read_to_string(observed).unwrap().trim(),
        cwd.to_str().unwrap()
    );
    assert_eq!(git(&worktree, &["status", "--porcelain"]), "");

    // A manual claim from below the session root must still record that root.
    let manual = success(e.cmd(), &cwd, &["create", "Manual claim"]);
    let manual_id = manual["id"].as_str().unwrap();
    let claim = success(e.cmd(), &cwd, &["claim", manual_id]);
    assert_eq!(claim["claim"]["worktree"], json!(worktree));
    success(e.cmd(), &cwd, &["release", manual_id]);

    // The foreground session has ended; manual completion needs a new actor,
    // not a metadata-less reclaim of the retired launched-session identity.
    let checker = "agent:cwd-proof:manual-check";
    let claim = success(e.cmd(), &cwd, &["--as", checker, "claim", id]);
    assert_eq!(claim["claim"]["worktree"], json!(worktree));
    success(
        e.cmd(),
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
    assert_eq!(success(e.cmd(), &project, &["show", id])["state"], "closed");

    let protected = success(e.cmd(), &cwd, &["gc", id]);
    assert_eq!(protected["issues"][0]["worktree"]["status"], "skipped");
    assert!(worktree.exists());
    let collected = success(e.cmd(), &project, &["gc", id]);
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
fn subdirectory_projects_run_check_and_gc() {
    for external in [false, true] {
        project_workflow("services/api", external);
    }
}

#[test]
fn repository_root_projects_keep_run_check_and_gc_behavior() {
    for external in [false, true] {
        project_workflow("", external);
    }
}

#[test]
fn explicit_tracker_uses_selected_checkout_for_preview_review_and_launch() {
    let e = Env::new();
    let repo = e.repo().canonicalize().unwrap();
    let project = repo.join("services/api");
    let state = project.join("custom state");
    let worktrees = e.dir.path().canonicalize().unwrap().join("external trees");
    let caller = e.dir.path().join("other");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir(&caller).unwrap();
    git(&caller, &["init", "-q", "-b", "other"]);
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
    let selected = |args: &[&str]| {
        let mut cmd = e.cmd();
        cmd.env("TRK_DIR", &state);
        success(cmd, &caller, args)
    };
    let issue = selected(&["create", "Keep the checkout and runtime distinct"]);
    let id = issue["id"].as_str().unwrap();
    let worktree = worktrees.join(id);
    let preview = selected(&["run", id, "--dry-run", "--full"]);
    assert_eq!(preview["workspace"]["worktree"], json!(worktree));
    assert_eq!(
        preview["workspace"]["cwd"],
        json!(worktree.join("services/api"))
    );
    assert!(
        preview["instructions"]
            .as_str()
            .unwrap()
            .contains(&format!("DECLARING BUNDLE {}", project.display()))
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
            json!(worktrees.join("migration-preview/services/api"))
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
    assert!(!caller.join(".trk").exists());
    assert!(!project.join(".trk").exists());
}
