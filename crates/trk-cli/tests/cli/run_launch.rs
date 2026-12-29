use super::*;

pub(super) fn tracker_bytes(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    fn visit(root: &Path, files: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(&path, files);
            } else {
                files.insert(path.clone(), std::fs::read(path).unwrap());
            }
        }
    }
    let mut files = std::collections::BTreeMap::new();
    visit(root, &mut files);
    files
}

#[test]
fn create_run_launches_the_new_issue_and_preserves_it_on_launch_failure() {
    let e = Env::new();
    e.configure(|config| {
        config.insert("launcher".into(), toml::Value::try_from(json!({
            "use": ["shell"],
            "profiles": {"shell": {
                "start": ["sh", "-c", "exec sh -c \"$1\"", "trk-launch", "{shell_command}"]
            }}
        })).unwrap());
        config["harnesses"].as_table_mut().unwrap().insert(
            "omp".into(),
            toml::Value::try_from(json!({
                "command": "sh", "args": ["-c", "printf '%s\\n' \"$TRK_ISSUE\" \"$TRK_RUN_ID\" > session-payload; printf '%s\\n' \"$1\"", "trk-harness", "{{ briefing }}"],
                "tool_policy": {"unrestricted": []}, "integrations": [], "briefing": "arg"
            })).unwrap(),
        );
        config.insert("compute".into(), toml::Value::try_from(json!({
            "default": "compute.test", "profiles": {"test": {"harness": "harnesses.omp"}}
        })).unwrap());
        config["types"]["bug"].as_table_mut().unwrap().insert(
            "fields".into(), toml::Value::try_from(["report"]).unwrap(),
        );
    });
    let older = e.create(&["Older urgent issue", "-p", "P0"]);
    let launched = e.ok(&[
        "create",
        "--repo",
        ".",
        "Review this change",
        "--id",
        "000abc",
        "--field",
        "report=Check the edge cases.",
        "--type",
        "bug",
        "-p",
        "P3",
        "--run",
    ]);
    let id = launched["issue"].as_str().unwrap();
    assert_eq!(id, "000abc");
    let worktree = e
        .trk_dir()
        .join("worktrees")
        .join(launched["repository"]["id"].as_str().unwrap())
        .join(id);
    assert_eq!(
        worktree.canonicalize().unwrap(),
        Path::new(launched["worktree"].as_str().unwrap())
            .canonicalize()
            .unwrap()
    );
    let branch = StdCommand::new("git")
        .current_dir(&worktree)
        .args(["branch", "--show-current"])
        .output()
        .unwrap();
    assert!(branch.status.success(), "{branch:?}");
    assert_eq!(String::from_utf8_lossy(&branch.stdout).trim(), "trk/000abc");
    let run_id = launched["run_id"].as_str().unwrap();
    assert_eq!(
        std::fs::read_to_string(worktree.join("session-payload")).unwrap(),
        format!("000abc\n{run_id}\n")
    );
    let issue = e.ok(&["show", id]);
    assert_eq!(issue["title"], "Review this change");
    assert_eq!(issue["state"], "open");
    assert!(issue["claim"].is_null());
    let history = e.ok(&["show", id, "--with", "claims"]);
    assert_eq!(history["runs"][0]["id"], run_id);
    assert_eq!(history["runs"][0]["issue_id"], "000abc");
    assert_eq!(history["runs"][0]["branch"], "trk/000abc");
    assert_eq!(history["claims"][0]["actor"], launched["actor"]);
    assert_eq!(history["claims"][0]["worktree"], launched["worktree"]);
    assert_eq!(history["claims"][0]["agent"], "implementer");
    let log = e.ok(&["log", id]);
    assert!(
        log.as_array().unwrap().iter().any(|event| {
            event["payload"]["launch_delivery"]["launcher_output"]
                .as_str()
                .is_some_and(|output| output.contains("Check the edge cases."))
        }),
        "{log:#}"
    );
    assert!(launched.get("launcher_output").is_none());
    assert_eq!(e.ok(&["show", &older])["state"], "open");

    e.cmd()
        .args([
            "--format",
            "pretty",
            "create",
            "--repo",
            ".",
            "Launch with a receipt",
            "--id",
            "04kq7",
            "--run",
        ])
        .assert()
        .success()
        .stdout("Created #04kq7 — Launch with a receipt (agent session started).\n");

    e.configure(|config| {
        config["launcher"]["profiles"]["shell"]
            .as_table_mut()
            .unwrap()
            .insert(
                "start".into(),
                toml::Value::try_from([
                    "sh",
                    "-c",
                    "printf started >> uncertain-start; echo unavailable >&2; exit 23",
                ])
                .unwrap(),
            );
    });
    let err = e.err(
        &["create", "--repo", ".", "Retry launch", "--run"],
        1,
        "internal",
    );
    let id = err["issue"].as_str().unwrap();
    let issue = e.ok(&["show", id]);
    assert_eq!(issue["title"], "Retry launch");
    assert_eq!(issue["state"], "claimed");
    assert!(issue["claim"]["run_id"].is_string());
    assert!(
        err["hint"]
            .as_str()
            .unwrap()
            .contains("ownership is uncertain")
    );
    assert!(err["message"].as_str().unwrap().contains("unavailable"));
    e.err(&["run", id], 5, "claimed_by_other");
    assert_eq!(
        std::fs::read_to_string(e.repo().join("uncertain-start")).unwrap(),
        "started"
    );
}

#[test]
fn create_run_respects_blockers_and_rejects_dry_run_without_creating() {
    let e = Env::new();
    let blocker = e.create(&["Blocker"]);
    let err = e.err(
        &[
            "create",
            "--repo",
            ".",
            "Blocked",
            "--blocked-by",
            &blocker,
            "--run",
        ],
        5,
        "blocked",
    );
    let id = err["issue"].as_str().unwrap();
    let issue = e.ok(&["show", id]);
    assert_eq!(issue["title"], "Blocked");
    assert_eq!(issue["state"], "open");
    assert_eq!(issue["deps"]["blocked_by"][0]["id"], blocker);
    assert!(!e.trk_dir().join("worktrees").exists());

    e.cmd()
        .args([
            "create",
            "--repo",
            ".",
            "Must not persist",
            "--run",
            "--dry-run",
        ])
        .assert()
        .code(2);
    assert!(
        e.ok(&["list"])
            .as_array()
            .unwrap()
            .iter()
            .all(|issue| issue["title"] != "Must not persist")
    );
}

#[test]
fn run_without_id_selects_ready_work_by_priority_and_age() {
    let e = Env::new();
    e.create(&["Older normal issue", "-p", "P2"]);
    let blocker = e.create(&["Blocker", "-p", "P3"]);
    e.create(&["Blocked urgent issue", "-p", "P0", "--blocked-by", &blocker]);
    let claimed = e.create(&["Claimed urgent issue", "-p", "P0"]);
    e.ok(&["claim", &claimed]);
    let closed = e.create(&["Closed urgent issue", "-p", "P0"]);
    e.ok(&["close", &closed]);
    let waiting = e.create(&["Waiting urgent issue", "-p", "P0"]);
    e.ok(&["claim", &waiting]);
    e.ok(&["wait", &waiting, "--reason", "Needs a decision"]);
    let older = e.at(
        "2026-11-20T11:00:00Z",
        &[
            "create",
            "--repo",
            ".",
            "Older high-priority issue",
            "-p",
            "P1",
        ],
    );
    let newer = e.at(
        "2026-11-20T12:00:00Z",
        &[
            "create",
            "--repo",
            ".",
            "Newer high-priority issue",
            "-p",
            "P1",
        ],
    );
    let id = older["id"].as_str().unwrap();

    let preview = e.ok(&["run", "--harness", "harnesses.omp", "--dry-run", "--full"]);
    assert_eq!(preview["issue"]["id"], older["id"]);
    assert_eq!(e.ok(&["show", id])["state"], "open");
    assert!(!Path::new(preview["workspace"]["worktree"].as_str().unwrap()).exists());
    let launched = e.ok(&["run", "--harness", "harnesses.omp", "--print", "--full"]);
    assert_eq!(launched["issue"]["id"], older["id"]);
    assert_eq!(e.ok(&["show", id])["state"], "claimed");
    assert!(Path::new(launched["workspace"]["worktree"].as_str().unwrap()).exists());
    assert_eq!(
        e.ok(&["run", "--harness", "harnesses.omp", "--dry-run", "--full"])["issue"]["id"],
        newer["id"]
    );
}

#[test]
fn broken_prompt_is_rejected_before_claiming_or_preparing() {
    let e = Env::new();
    let id = e.create(&["Retry after fixing the briefing"]);
    e.configure(|config| {
        config["agents"].as_table_mut().unwrap().insert(
            "broken".into(),
            toml::Value::try_from(json!({
                "instructions": ["prompts.broken"], "tools": {"mode": "unrestricted"}
            }))
            .unwrap(),
        );
        config["prompts"].as_table_mut().unwrap().insert(
            "broken".into(),
            toml::Value::try_from(json!({
                "source": "inline", "text": "{% if %}"
            }))
            .unwrap(),
        );
        config["routes"]["change"]
            .as_table_mut()
            .unwrap()
            .insert("agent".into(), toml::Value::String("agents.broken".into()));
    });

    let error = e.err(
        &["run", &id, "--harness", "harnesses.omp", "--foreground"],
        4,
        "config_invalid",
    );
    assert!(
        error["message"].as_str().unwrap().contains("broken"),
        "{error:#}"
    );
    let issue = e.ok(&["show", &id]);
    assert_eq!(issue["state"], "open");
    assert!(issue["claim"].is_null());
    assert_eq!(issue["derived"]["ready"], true);
    assert_eq!(
        issue["notes"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
    assert_eq!(
        e.ok(&["show", &id, "--with", "claims"])["claims"]
            .as_array()
            .unwrap()
            .as_slice(),
        [] as [serde_json::Value; 0]
    );
    assert!(!e.trk_dir().join("sessions").exists());
    assert_eq!(e.ok(&["ready"])[0]["id"], id);

    e.configure(|config| {
        config["prompts"]["broken"].as_table_mut().unwrap().insert(
            "text".into(),
            toml::Value::String("Repaired instructions".into()),
        );
    });
    assert_eq!(
        e.ok(&["run", "--harness", "harnesses.omp", "--print", "--full"])["issue"]["id"],
        id
    );
}

#[test]
fn agent_preview_and_run_dry_run() {
    let e = Env::new();
    e.configure(|config| {
        config["types"]["change"]
            .as_table_mut()
            .unwrap()
            .insert("fields".into(), toml::Value::try_from(["report"]).unwrap());
    });
    let id = e.create(&["Fix", "--field", "report=The thing is broken."]);
    e.ok(&["note", &id, "The waiting check exited with 1"]);
    let bytes = tracker_bytes(&e.trk_dir());
    let spec = e.ok(&[
        "run",
        &id,
        "--harness",
        "harnesses.omp",
        "--dry-run",
        "--full",
    ]);
    let preview = e.ok(&["agent", "preview", "std.agents.implementer", "--issue", &id]);
    assert_eq!(
        preview["agent"]["reference"]["identity"],
        spec["agent"]["reference"]["identity"]
    );
    assert_eq!(preview["workspace"]["kind"], "issue_worktree");
    assert_eq!(
        preview["workspace"]["worktree"],
        spec["workspace"]["worktree"]
    );
    assert_eq!(tracker_bytes(&e.trk_dir()), bytes);
    assert!(spec.get("run_id").is_none());
    assert!(
        spec["execution"]["environment_keys"]
            .as_array()
            .unwrap()
            .contains(&json!("TRK_RUN_ID"))
    );
    assert_eq!(
        spec["agent"]["reference"]["identity"]["name"],
        "implementer"
    );
    assert_eq!(spec["workspace"]["kind"], "issue_worktree");
    assert_eq!(spec["execution"]["argv"][0], "omp");
    assert!(
        spec["workspace"]["worktree"]
            .as_str()
            .unwrap()
            .ends_with(&format!(
                "worktrees/{}/{id}",
                spec["issue"]["repository"]["id"].as_str().unwrap()
            ))
    );
    let briefing = spec["briefing"].as_str().unwrap();
    assert!(briefing.contains("The thing is broken."), "{briefing}");
    // A returning issue explains itself through its notes.
    assert!(
        briefing.contains("The waiting check exited with 1"),
        "{briefing}"
    );
    assert!(
        spec["identity"]["actor"]
            .as_str()
            .unwrap()
            .starts_with("agent:omp:")
    );
    // Nothing was claimed or created.
    assert_eq!(e.ok(&["show", &id])["claim"], Value::Null);
    assert!(!Path::new(spec["workspace"]["worktree"].as_str().unwrap()).exists());
    // The issue type selects its agent; --agent overrides that routing.
    e.ok(&["edit", &id, "--type", "bug"]);
    assert_eq!(
        e.ok(&[
            "run",
            &id,
            "--harness",
            "harnesses.omp",
            "--dry-run",
            "--full"
        ])["agent"]["reference"]["identity"]["name"],
        "implementer"
    );
    assert_eq!(
        e.ok(&[
            "run",
            "--full",
            &id,
            "--harness",
            "harnesses.omp",
            "--agent",
            "std.agents.researcher",
            "--dry-run"
        ])["agent"]["reference"]["identity"]["name"],
        "researcher"
    );
    // --print claims, creates the issue worktree and branch, and writes the files.
    let spec = e.ok(&[
        "run",
        &id,
        "--harness",
        "harnesses.omp",
        "--print",
        "--full",
    ]);
    let wt = PathBuf::from(spec["workspace"]["worktree"].as_str().unwrap());
    let session = PathBuf::from(spec["identity"]["session_dir"].as_str().unwrap());
    assert!(session.join("instructions.md").is_file());
    assert!(!wt.join(".agents/skills/trk").exists());
    let branch = StdCommand::new("git")
        .current_dir(&wt)
        .args(["branch", "--show-current"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&branch.stdout).trim(),
        format!("trk/{id}")
    );
    let v = e.ok(&["show", &id]);
    assert_eq!(v["claim"]["agent"], "implementer");
    assert_eq!(v["state"], "claimed");
    assert_eq!(v["claim"]["run_id"], spec["run_id"]);
    assert!(spec["run_id"].as_str().is_some());
    assert!(
        spec["execution"]["environment_keys"]
            .as_array()
            .unwrap()
            .contains(&json!("TRK_RUN_ID"))
    );
    let history = e.ok(&["show", &id, "--with", "claims"]);
    assert_eq!(history["runs"][0]["id"], spec["run_id"]);
    assert_eq!(history["runs"][0]["branch"], format!("trk/{id}"));
    assert!(history["runs"][0]["launch_intent"].as_str().is_some());
    assert_eq!(e.ok(&["sessions"])[0]["issue"], json!(id));
    e.err(
        &["run", &id, "--harness", "harnesses.omp", "--dry-run"],
        5,
        "claimed_by_other",
    );
    // An issue that is not open cannot be run.
    let done = e.create(&["Done", "--field", "report=Already completed"]);
    e.ok(&["close", &done]);
    e.err(&["run", &done, "--dry-run"], 4, "invalid_state");
}

#[test]
fn run_appends_literal_one_time_note_to_compiled_briefing() {
    let e = Env::new();
    let id = e.create(&["Briefing note"]);
    let note = "First line {{ issue.id }}\nSecond line {% include \"missing.j2\" %}";
    let preview = e.ok(&[
        "run",
        &id,
        note,
        "--harness",
        "harnesses.omp",
        "--dry-run",
        "--full",
    ]);
    let expected = format!("\n\n## One-time prompt note\n\n{note}");
    assert!(preview["briefing"].as_str().unwrap().contains(&expected));
    let printed = e.ok(&[
        "run",
        &id,
        note,
        "--harness",
        "harnesses.omp",
        "--print",
        "--full",
    ]);
    assert!(printed["briefing"].as_str().unwrap().contains(&expected));
    assert_eq!(e.ok(&["show", &id])["notes"].as_array().unwrap().len(), 0);
}

#[test]
fn run_refuses_harnesses_without_the_agents_tool_policy_before_claiming() {
    let e = Env::new();
    e.configure(|config| {
        config["agents"].as_table_mut().unwrap().insert(
            "restricted".into(),
            toml::Value::try_from(json!({
                "instructions": [], "tools": {"mode": "none"}
            }))
            .unwrap(),
        );
        config["routes"]["change"].as_table_mut().unwrap().insert(
            "agent".into(),
            toml::Value::String("agents.restricted".into()),
        );
        config.insert("compute".into(), toml::Value::try_from(json!({
            "default": "compute.test", "profiles": {"test": {"harness": "harnesses.enforcing"}},
            "by_difficulty": {"small": "compute.test", "standard": "compute.test", "hard": "compute.test"}
        })).unwrap());
        for (name, policy) in [
            ("unsupported", json!({"unrestricted": []})),
            ("enforcing", json!({"unrestricted": [], "none": ["--no-tools"]})),
        ] {
            config["harnesses"].as_table_mut().unwrap().insert(
                name.into(),
                toml::Value::try_from(json!({
                    "command": "sh", "args": ["{tool_policy_args}"], "tool_policy": policy,
                    "integrations": [], "briefing": "arg"
                }))
                .unwrap(),
            );
        }
    });
    let id = e.create(&["Enforce tool policy"]);
    for mode in ["--dry-run", "--print", "--foreground"] {
        for explicit in [false, true] {
            e.configure(|config| {
                config["compute"]["profiles"]["test"]["harness"] = if explicit {
                    "harnesses.enforcing"
                } else {
                    "harnesses.unsupported"
                }
                .into();
            });
            let mut args = vec!["run", &id, mode];
            if explicit {
                args.extend(["--harness", "harnesses.unsupported"]);
            }
            let error = e.err(&args, 4, "config_invalid");
            assert!(
                error["message"]
                    .as_str()
                    .unwrap()
                    .contains("cannot enforce tool mode None"),
                "{error:#}"
            );
            if !explicit {
                e.configure(|config| {
                    config["compute"]["profiles"]["test"]["harness"] = "harnesses.enforcing".into();
                });
            }
            let issue = e.ok(&["show", &id]);
            assert_eq!(issue["state"], "open");
            assert!(issue["claim"].is_null());
            assert!(!e.trk_dir().join("worktrees").join(&id).exists());
        }
    }
    let spec = e.ok(&[
        "run",
        &id,
        "--harness",
        "harnesses.enforcing",
        "--print",
        "--full",
    ]);
    assert_eq!(spec["execution"]["argv"], json!(["sh", "--no-tools"]));
    assert_eq!(e.ok(&["show", &id])["state"], "claimed");
}

#[test]
fn codex_print_prepares_every_integration_without_disclosing_secrets() {
    use std::os::unix::fs::PermissionsExt;
    let e = Env::new();

    let capture = e.repo().join("codex-argv");
    let harness = e.repo().join("codex-fixture");
    std::fs::write(
        &harness,
        format!(
            "#!/bin/sh\nprintf '%s\\0' \"$@\" > {}\n",
            trk_agent::harness::sh_quote(capture.to_str().unwrap()),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&harness, std::fs::Permissions::from_mode(0o755)).unwrap();
    let token = "secret ' \" \\ \n ${env:DO_NOT_EXPAND} {{ issue }}";
    let expected = json!({
        "command": "/path with spaces/quote\"and\\slash",
        "args": ["--label", "quotes ' \" \\ \n {{ issue }}", ""],
        "env": {"TOKEN": token, "key.with.dots": "literal {{ issue }}"}
    });
    e.configure(|config| {
        let mut server = expected.clone();
        server["transport"] = json!("stdio");
        config["agents"].as_table_mut().unwrap().insert("extra".into(), toml::Value::try_from(json!({
            "instructions": [], "tools": {"mode": "unrestricted"},
            "integrations": {
                "extra-search": server,
                "empty": {"transport": "stdio", "command": "empty-server", "args": [], "env": {}}
            }
        })).unwrap());
        config.insert("compute".into(), toml::Value::try_from(json!({
            "default": "compute.codex", "profiles": {"codex": {"extends": "std.compute.normal_codex"}}
        })).unwrap());
        config["harnesses"].as_table_mut().unwrap().insert("codex".into(), toml::Value::try_from(json!({
            "extends": "std.harnesses.codex", "command": harness
        })).unwrap());
    });
    let id = e.create(&["Codex integrations"]);
    let spec = e.ok(&[
        "run",
        &id,
        "--agent",
        "agents.extra",
        "--harness",
        "harnesses.codex",
        "--print",
        "--full",
    ]);
    assert!(!capture.exists());
    assert!(
        !serde_json::to_string(&spec)
            .unwrap()
            .contains("DO_NOT_EXPAND")
    );
    let session = Path::new(spec["identity"]["session_dir"].as_str().unwrap());
    let servers: Value =
        serde_json::from_slice(&std::fs::read(session.join("mcp.json")).unwrap()).unwrap();
    assert_eq!(servers["mcpServers"]["extra-search"], expected);
    assert_eq!(servers["mcpServers"]["empty"]["command"], "empty-server");
    e.ok(&[
        "--as",
        spec["identity"]["actor"].as_str().unwrap(),
        "release",
        &id,
    ]);
    e.ok(&[
        "run",
        &id,
        "--agent",
        "agents.extra",
        "--harness",
        "harnesses.codex",
        "--foreground",
    ]);
    let captured = std::fs::read(capture).unwrap();
    let argv: Vec<_> = captured
        .split(|byte| *byte == 0)
        .filter(|argument| !argument.is_empty())
        .map(|argument| std::str::from_utf8(argument).unwrap())
        .collect();
    let mut delivered = json!({});
    for pair in argv.windows(2).filter(|pair| pair[0] == "-c") {
        let option: toml::Value = toml::from_str(pair[1]).unwrap();
        if let Some(integrations) = option.get("mcp_servers") {
            for (name, fields) in integrations.as_table().unwrap() {
                if delivered.get(name).is_none() {
                    delivered[name] = json!({});
                }
                for (field, value) in fields.as_table().unwrap() {
                    delivered[name][field] = serde_json::to_value(value).unwrap();
                }
            }
        }
    }
    assert_eq!(delivered, servers["mcpServers"]);
}

#[test]
fn types_without_worktrees_run_and_check_in_the_project_root() {
    let e = Env::new();
    let root = std::fs::canonicalize(e.repo()).unwrap();
    let linked = e.dir.path().join("linked");
    assert!(
        StdCommand::new("git")
            .current_dir(&root)
            .args(["worktree", "add", "-q", "-b", "side"])
            .arg(&linked)
            .status()
            .unwrap()
            .success()
    );
    e.set_config("base = \"main\"", "base = \"side\"");
    e.configure(|config| {
        config["harnesses"].as_table_mut().unwrap().insert("cwd-proof".into(), toml::Value::try_from(json!({
            "command": "sh", "args": ["-c", "pwd > observed-cwd"],
            "tool_policy": {"unrestricted": []}, "integrations": [], "briefing": "arg",
            "files": {".omp/mcp.json": "{{ mcp_servers | tojson }}"}
        })).unwrap());
        config.insert("compute".into(), toml::Value::try_from(json!({
            "default": "compute.test", "profiles": {"test": {"harness": "harnesses.cwd-proof"}}
        })).unwrap());
        config["workflows"].as_table_mut().unwrap().insert("advice".into(), toml::Value::try_from(json!({
            "workspace": "project_root", "deliverable": "notes"
        })).unwrap());
        config["types"].as_table_mut().unwrap().insert("advice".into(), toml::Value::try_from(json!({"fields": []})).unwrap());
        for name in ["research", "advice"] {
            config["routes"].as_table_mut().unwrap().insert(name.into(), toml::Value::try_from(json!({
                "type": format!("types.{name}"), "agent": "std.agents.researcher", "workflow": "workflows.advice"
            })).unwrap());
        }
    });
    for issue_type in ["research", "advice"] {
        let id = e.create(&["Read the current checkout", "--type", issue_type]);
        let preview = e.ok(&["run", &id, "--harness", "harnesses.cwd-proof", "--dry-run"]);
        assert_eq!(preview["workspace"]["kind"], "project_root");
        assert!(preview["workspace"]["worktree"].is_null());
        assert_eq!(preview["workspace"]["cwd"], json!(root));
        assert!(e.ok(&["show", &id])["claim"].is_null());

        // Launch from a linked checkout: a read-only type still sees the primary.
        let out = e
            .cmd()
            .current_dir(&linked)
            .args([
                "--json",
                "run",
                &id,
                "--harness",
                "harnesses.cwd-proof",
                "--foreground",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let launched: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(launched["data"]["exit_code"], 0);
        assert_eq!(
            std::fs::read_to_string(root.join("observed-cwd"))
                .unwrap()
                .trim(),
            root.to_str().unwrap()
        );
        let issue = e.ok(&["show", &id]);
        assert_eq!(issue["state"], "open");
        assert!(issue["claim"].is_null());
        assert!(!e.trk_dir().join("worktrees").join(&id).exists());
        let branch = StdCommand::new("git")
            .current_dir(&root)
            .args(["show-ref", "--verify", "--quiet"])
            .arg(format!("refs/heads/trk/{id}"))
            .status()
            .unwrap();
        assert_eq!(branch.code(), Some(1));
        let exclude = std::fs::read_to_string(root.join(".git/info/exclude")).unwrap();
        assert!(exclude.contains("/.omp/mcp.json"));

        let spec = e.ok(&[
            "run",
            &id,
            "--harness",
            "harnesses.cwd-proof",
            "--print",
            "--full",
        ]);
        let claim = e.ok(&["show", &id])["claim"].clone();
        assert!(claim["worktree"].is_null());
        let actor = spec["identity"]["actor"].as_str().unwrap();
        e.ok(&[
            "--as",
            actor,
            "close",
            &id,
            "-m",
            "Verified project-root execution",
        ]);
        assert_eq!(e.ok(&["show", &id])["state"], "closed");
    }
}

#[test]
fn launcher_configuration_errors_name_the_invalid_setting() {
    for setting in ["missing", "empty", "negative-delay"] {
        let e = Env::new();
        let id = e.create(&["Invalid launcher"]);
        let path = e.trk_dir().join("config.toml");
        let original = std::fs::read_to_string(&path).unwrap();
        e.configure(|config| match setting {
            "missing" => {
                config["launcher"]
                    .as_table_mut()
                    .unwrap()
                    .insert("use".into(), toml::Value::try_from(["missing"]).unwrap());
            }
            "empty" => {
                config["launcher"]
                    .as_table_mut()
                    .unwrap()
                    .insert("use".into(), toml::Value::try_from(["empty"]).unwrap());
                config["launcher"]["profiles"]
                    .as_table_mut()
                    .unwrap()
                    .insert("empty".into(), toml::Value::Table(toml::Table::new()));
            }
            _ => {
                config["launcher"]
                    .as_table_mut()
                    .unwrap()
                    .insert("send_delay".into(), toml::Value::Integer(-1));
            }
        });
        let (_, response) = e.run(&["run", &id]);
        assert_eq!(response["error"]["code"], "config_invalid", "{response}");
        assert!(
            response["error"]["message"]
                .as_str()
                .unwrap()
                .contains("launcher"),
            "{response}"
        );
        std::fs::write(path, original).unwrap();
        assert_eq!(e.ok(&["show", &id])["state"], "open");
    }
}

#[test]
fn printed_launches_do_not_record_an_owned_terminal_or_require_a_launcher() {
    let e = Env::new();
    e.configure(|config| {
        config["launcher"]
            .as_table_mut()
            .unwrap()
            .insert("use".into(), toml::Value::Array(vec![]));
    });
    let id = e.create(&["Print without a terminal"]);
    e.ok(&["run", &id, "--harness", "harnesses.omp", "--print"]);
    let issue = e.ok(&["show", &id]);
    assert!(issue["claim"]["terminal"].is_null(), "{issue}");
    assert!(issue["claim"]["launcher"].is_null(), "{issue}");
    let runs = e.ok(&["sessions"]);
    assert_eq!(runs[0]["issue"], id);
    assert!(runs[0]["session_alive"].is_null(), "{runs}");
    assert_eq!(
        e.ok(&["reap"]).as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
}

#[test]
fn run_preview_does_not_expire_claims_or_modify_tracker_bytes() {
    let e = Env::new();
    let occupied = e.create(&["An expired claim"]);
    e.ok(&["--as", "agent:omp:existing", "claim", &occupied]);
    let id = e.create(&["Preview ready work"]);
    let before = tracker_bytes(&e.trk_dir());
    let output = e
        .cmd()
        .env("TRK_NOW", "2026-11-21T10:00:00Z")
        .args([
            "--json",
            "run",
            &id,
            "--harness",
            "harnesses.omp",
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(tracker_bytes(&e.trk_dir()), before);
}

#[test]
fn managed_run_authority_rejects_stale_identity_but_allows_new_launches() {
    let e = Env::new();
    let id = e.create(&["Managed run authority"]);
    let spec = e.ok(&[
        "run",
        &id,
        "--harness",
        "harnesses.omp",
        "--print",
        "--full",
    ]);
    let actor = spec["identity"]["actor"].as_str().unwrap();
    let run_id = spec["run_id"].as_str().unwrap();
    let claim = e.ok(&["show", &id])["claim"].clone();
    let generation = claim["authority_generation"].as_i64().unwrap();
    let stale = e
        .cmd()
        .env("TRK_ACTOR", actor)
        .env("TRK_RUN_ID", run_id)
        .env("TRK_AUTHORITY_GENERATION", (generation + 1).to_string())
        .args(["--json", "release", &id])
        .output()
        .unwrap();
    assert!(!stale.status.success());
    assert_eq!(e.ok(&["show", &id])["claim"], claim);

    let other = e.create(&["A separate managed run"]);
    let output = e
        .cmd()
        .env("TRK_ACTOR", actor)
        .env("TRK_RUN_ID", run_id)
        .env("TRK_AUTHORITY_GENERATION", generation.to_string())
        .args([
            "--json",
            "run",
            &other,
            "--harness",
            "harnesses.omp",
            "--print",
        ])
        .output()
        .unwrap();
    let launched: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{launched}");
    assert_ne!(launched["data"]["run_id"], spec["run_id"]);
    assert_eq!(e.ok(&["show", &id])["claim"], claim);

    let wrong_run = e
        .cmd()
        .env("TRK_ACTOR", actor)
        .env("TRK_RUN_ID", launched["data"]["run_id"].as_str().unwrap())
        .args(["--json", "release", &id])
        .output()
        .unwrap();
    assert!(!wrong_run.status.success());
    assert_eq!(e.ok(&["show", &id])["claim"], claim);
    let released = e
        .cmd()
        .env("TRK_ACTOR", actor)
        .env("TRK_RUN_ID", run_id)
        .args(["--json", "release", &id])
        .output()
        .unwrap();
    assert!(
        released.status.success(),
        "{}",
        String::from_utf8_lossy(&released.stdout)
    );
}
