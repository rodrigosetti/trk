use super::*;

#[test]
fn commands_require_explicit_user_installation_even_outside_git_without_tools() {
    let dir = tempfile::tempdir().unwrap();
    let bare = dir.path().join("bare");
    std::fs::create_dir_all(&bare).unwrap();
    let home = dir.path().join("home");
    let tracker = home.join(".trk");
    let trk = |args: &[&str]| {
        let out = Command::cargo_bin("trk")
            .unwrap()
            .current_dir(&bare)
            .env("HOME", &home)
            .env("PATH", dir.path().join("empty-bin"))
            .env("TRK_USER_DIR", dir.path().join("user-config"))
            .env("TRK_ACTOR", "human:alice@example.com")
            // No Git or launcher on PATH.
            .env("GIT_CEILING_DIRECTORIES", dir.path())
            .env_remove("TRK_HOME")
            .env_remove("TRK_DIR")
            .env_remove("TRK_RUN_ID")
            .env_remove("TRK_AUTHORITY_GENERATION")
            .env_remove("TRK_FORMAT")
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        (out.status.code().unwrap(), v)
    };
    for args in [
        &["list"][..],
        &["create", "x"],
        &["whoami"],
        &["agent", "list"],
    ] {
        let (code, v) = trk(args);
        assert_eq!(code, 3, "{args:?}: {v:#}");
        assert_eq!(v["error"]["code"], "not_installed", "{args:?}");
        assert!(
            v["error"]["hint"].as_str().unwrap().contains("trk install"),
            "{v:#}"
        );
    }
    // Nothing was created by the refused commands.
    assert!(!bare.join(".trk").exists());
    assert!(!home.exists());

    // Outside Git, explicit setup creates only user files.
    let (code, v) = trk(&["install"]);
    assert_eq!(code, 0, "{v:#}");
    assert!(v["data"].get("prefix").is_none());
    assert_eq!(v["data"]["db_created"], true);
    assert!(tracker.join("trk.db").is_file());
    assert!(home.join(".agents/skills/trk/SKILL.md").is_file());
    assert!(!bare.join(".trk").exists());
    assert!(!bare.join(".agents").exists());
    assert_eq!(v["data"]["detected"]["launchers"], json!([]));
    assert_eq!(trk(&["install"]).1["data"]["db_created"], false);
    let (code, v) = trk(&["fields", "--type", "change"]);
    assert_eq!(code, 0);
    assert_eq!(v["data"]["repository"], "required");
    let (code, v) = trk(&["create", "First", "--type", "change"]);
    assert_eq!(
        (code, v["error"]["code"].as_str()),
        (4, Some("invalid_field"))
    );
    let path = tracker.join("config.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        format!(
            r#"{text}
[types.local]
fields = []
repository = "optional"
[routes.local]
agent = "std.agents.researcher"
workflow = "workflows.scratch"
[workflows.scratch]
workspace = "session_directory"
deliverable = "notes"
"#
        ),
    )
    .unwrap();
    let (code, v) = trk(&["create", "First", "--type", "local"]);
    assert_eq!(code, 0, "{v:#}");
    let id = v["data"]["id"].as_str().unwrap();
    assert_eq!(id.len(), 5);
    assert!(
        id.bytes()
            .all(|byte| b"0123456789abcdefghjkmnpqrstvwxyz".contains(&byte))
    );
    // The removed commands and scopes are gone.
    for args in [
        &["init"][..],
        &["project", "list"],
        &["repo", "list"],
        &["skill", "install"],
        &["list", "--all-projects"],
        &["--project", "x", "list"],
    ] {
        let out = Command::cargo_bin("trk")
            .unwrap()
            .current_dir(&bare)
            .env("TRK_USER_DIR", dir.path().join("user-config"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
    let (code, v) = trk(&["list", "project=bare"]);
    assert_eq!((code, v["error"]["code"].as_str()), (2, Some("bad_query")));
}

#[test]
fn install_writes_the_selected_home_and_shared_user_skill() {
    let e = Env::with_install(false);
    let repo = e.repo();
    let dir = e.trk_dir();
    // Everything is in .trk/, written explicitly, and ignored by git.
    for f in [".gitignore", "trk.db", "config.toml"] {
        assert!(dir.join(f).is_file(), "{f}");
    }
    let config = std::fs::read_to_string(dir.join("config.toml")).unwrap();
    let parsed: toml::Value = toml::from_str(&config).unwrap();
    assert_eq!(parsed["schema"].as_integer(), Some(2));
    assert_eq!(parsed["user"]["email"].as_str(), Some("alice@example.com"));
    assert_eq!(parsed["claims"]["agent_lease"].as_str(), Some("30m"));
    assert_eq!(parsed["run"]["worktrees"].as_str(), Some("worktrees"));
    assert!(parsed["run"].get("base").is_none());
    assert!(!repo.join(".agents").exists());
    let skill = e.dir.path().join("home/.agents/skills/trk");
    let installed = std::fs::read_to_string(skill.join("SKILL.md")).unwrap();
    assert!(installed.starts_with("---\nname: trk\n"), "{installed}");
    assert_eq!(installed, include_str!("../../../../skills/trk/SKILL.md"));
    assert!(skill.join("references/reference.md").is_file());
    assert!(!repo.join(".claude").exists(), "no Claude Code here");
    let status = StdCommand::new("git")
        .current_dir(&repo)
        .args(["status", "--porcelain", "--untracked-files=all"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&status.stdout), "");
    let id = e.create(&[
        "Survives a second install",
        "--field",
        "scope=Preserve",
        "--field",
        "acceptance_criteria=Still readable",
    ]);
    // Again: config, provenance and custom skill contents are kept.
    std::fs::create_dir_all(dir.join("prompts")).unwrap();
    std::fs::write(dir.join("prompts/briefing.md.j2"), "mine").unwrap();
    let provenance = std::fs::read(dir.join("install-source.json")).unwrap();
    let issue = e.ok(&["show", &id]);
    let history = e.ok(&["log", &id]);
    std::fs::write(
        skill.join("SKILL.md"),
        "obsolete: wait --condition; install --preset; install --from DIR",
    )
    .unwrap();
    std::fs::write(skill.join("references/reference.md"), "obsolete reference").unwrap();
    assert_eq!(e.ok(&["whoami"])["skill"], "custom");
    let v = e.ok(&["install"]);
    assert_eq!(v["db_created"], false);
    assert_eq!(v["written"], json!([]));
    assert_eq!(v["differ"], json!([]));
    assert_eq!(v["skill"]["state"], "custom");
    assert_eq!(e.ok(&["show", &id]), issue);
    assert_eq!(e.ok(&["log", &id]), history);
    assert_eq!(
        std::fs::read_to_string(dir.join("config.toml")).unwrap(),
        config
    );
    assert_eq!(
        std::fs::read(dir.join("install-source.json")).unwrap(),
        provenance
    );
    assert_eq!(
        std::fs::read_to_string(skill.join("SKILL.md")).unwrap(),
        "obsolete: wait --condition; install --preset; install --from DIR"
    );
    assert_eq!(
        std::fs::read_to_string(skill.join("references/reference.md")).unwrap(),
        "obsolete reference"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("prompts/briefing.md.j2")).unwrap(),
        "mine"
    );
    e.cmd().args(["install", "--force"]).assert().failure();
    assert_eq!(
        std::fs::read_to_string(dir.join("config.toml")).unwrap(),
        config
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("prompts/briefing.md.j2")).unwrap(),
        "mine"
    );
    assert_eq!(e.ok(&["show", &id])["id"], json!(id), "old ids remain");

    // Harness installation does not change explicitly configured skill links.
    std::fs::create_dir_all(e.dir.path().join("home/.claude")).unwrap();
    let v = e.ok(&["install"]);
    assert_eq!(v["skill"]["links"], json!([]));
    assert!(!repo.join(".claude/skills/trk").exists());
}

#[test]
fn the_same_home_is_used_in_subdirectories_and_linked_worktrees() {
    let e = Env::new();
    let id = e.create(&["Visible everywhere"]);
    let sub = e.repo().join("a/b");
    std::fs::create_dir_all(&sub).unwrap();
    // A worktree outside the project does not contain the ignored .trk/.
    let outside = e.dir.path().join("outside");
    assert!(
        StdCommand::new("git")
            .current_dir(e.repo())
            .args(["worktree", "add", "-q", "-b", "side"])
            .arg(&outside)
            .status()
            .unwrap()
            .success()
    );
    assert!(!outside.join(".trk").exists());
    for cwd in [&sub, &outside] {
        let out = e
            .cmd()
            .current_dir(cwd)
            .args(["--json", "list"])
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["data"][0]["id"], json!(id), "{}: {v:#}", cwd.display());
    }
    // Installing from a worktree or a subdirectory targets the same project.
    let out = e
        .cmd()
        .current_dir(&outside)
        .args(["--json", "install"])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["data"]["db_created"], false, "{v:#}");
    assert!(!outside.join(".trk").exists());
    for legacy in ["TRK_DIR", "--dir"] {
        let mut cmd = e.cmd();
        if legacy == "TRK_DIR" {
            cmd.env("TRK_DIR", &outside);
        } else {
            cmd.arg("--dir").arg(&outside);
        }
        let out = cmd.args(["--json", "close", &id]).output().unwrap();
        assert!(!out.status.success());
        let response: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(response["error"]["code"], "bad_args");
        assert!(
            response["error"]["hint"]
                .as_str()
                .unwrap()
                .contains("TRK_HOME")
        );
        assert_eq!(e.ok(&["show", &id])["state"], "open");
        assert!(!outside.join("trk.db").exists());
    }
}

#[test]
fn existing_unknown_and_partial_homes_are_not_adopted() {
    let e = Env::new();
    let other = e.dir.path().join("unrecognized");
    std::fs::create_dir(&other).unwrap();
    for name in ["private", "config.toml", "trk.db", "home-version"] {
        std::fs::write(other.join(name), name).unwrap();
        let out = e
            .cmd()
            .env("TRK_HOME", &other)
            .args(["install", "--json"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["error"]["code"], "config_invalid");
        assert_eq!(std::fs::read_to_string(other.join(name)).unwrap(), name);
        assert!(!other.join("install-source.json").exists());
        assert!(!other.join(".gitignore").exists());
    }
}

#[test]
fn two_checkouts_share_one_database_while_a_second_home_stays_independent() {
    let e = Env::new();
    let other = e.dir.path().join("other");
    assert!(
        StdCommand::new("git")
            .args(["init", "-q"])
            .arg(&other)
            .status()
            .unwrap()
            .success()
    );
    let old = other.join(".trk");
    std::fs::create_dir(&old).unwrap();
    std::fs::write(old.join("trk.db"), b"never open this").unwrap();
    std::fs::write(old.join("config.toml"), b"invalid = [").unwrap();
    let id = e.create(&["Shared"]);
    let mut cmd = e.cmd();
    cmd.current_dir(&other);
    assert_eq!(resume::success(cmd, &["show", &id])["title"], "Shared");
    let separate = e.dir.path().join("separate");
    let isolated = |args: &[&str]| {
        let mut cmd = e.cmd();
        cmd.current_dir(&other).env("TRK_HOME", &separate);
        resume::success(cmd, args)
    };
    assert_eq!(isolated(&["install"])["db_created"], true);
    assert_eq!(isolated(&["list"]), json!([]));
    let identity = isolated(&["whoami"]);
    assert_eq!(identity["home"], json!(separate.canonicalize().unwrap()));
    assert_eq!(
        identity["worktrees"],
        json!(separate.canonicalize().unwrap().join("worktrees"))
    );
    assert_eq!(
        isolated(&["upgrade"])["database"]["backup_directory"],
        json!(separate.canonicalize().unwrap().join("backups"))
    );
    assert_eq!(
        std::fs::read(old.join("trk.db")).unwrap(),
        b"never open this"
    );
    assert_eq!(
        std::fs::read(old.join("config.toml")).unwrap(),
        b"invalid = ["
    );
    assert!(!other.join(".agents").exists());
    assert_eq!(e.ok(&["list"])[0]["id"], id);
}
