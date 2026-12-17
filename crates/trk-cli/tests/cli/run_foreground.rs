use super::*;

fn harness(e: &Env, command: &str, args: &[&str]) {
    e.configure(|config| {
        config["harnesses"].as_table_mut().unwrap().insert(
            "foreground".into(),
            toml::Value::try_from(json!({
                "command": command, "args": args,
                "tool_policy": {"unrestricted": []}, "integrations": [], "briefing": "arg"
            }))
            .unwrap(),
        );
        config.insert(
            "compute".into(),
            toml::Value::try_from(json!({
                "default": "compute.test", "profiles": {"test": {"harness": "harnesses.foreground"}}
            }))
            .unwrap(),
        );
    });
}

fn shell(e: &Env, script: &str) {
    harness(
        e,
        "sh",
        &[
            "-ec",
            script,
            "foreground",
            "{{ trk_command }}",
            "{{ issue }}",
            e.repo().join("before-exit.json").to_str().unwrap(),
        ],
    );
}

#[test]
fn previews_leave_missing_harness_availability_unresolved() {
    let e = Env::new();
    harness(&e, "./missing-harness", &[]);
    for mode in ["--dry-run", "--print"] {
        let id = e.create(&["Preview without executable discovery"]);
        let preview = e.ok(&["run", &id, mode, "--full"]);
        assert_eq!(preview["availability"][0]["availability"], "unresolved");
    }
}

#[test]
fn foreground_discovers_commands_using_workspace_cwd_and_compiled_path() {
    use std::os::unix::fs::PermissionsExt;

    for (command, path) in [
        ("./bin/cwd-proof", "/usr/bin:/bin"),
        ("cwd-proof", "blocked:directory:bin:/usr/bin:/bin"),
        ("cwd-proof", ":/usr/bin:/bin"),
        ("cwd-proof", "~/bin:/usr/bin:/bin"),
    ] {
        let e = Env::new();
        let root = e.repo();
        let caller = root.join("caller");
        std::fs::create_dir(&caller).unwrap();
        for dir in ["bin", "blocked", "directory/cwd-proof", "~/bin"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join("blocked/cwd-proof"), "not executable").unwrap();
        for name in ["bin/cwd-proof", "cwd-proof", "~/bin/cwd-proof"] {
            let file = root.join(name);
            std::fs::write(&file, "#!/bin/sh\npwd > observed-cwd\n").unwrap();
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        harness(&e, command, &[]);
        e.configure(|config| {
            config["workflows"].as_table_mut().unwrap().insert(
                "advice".into(),
                toml::Value::try_from(json!({"workspace": "project_root", "deliverable": "notes"}))
                    .unwrap(),
            );
            config["routes"]["research"]["workflow"] = "workflows.advice".into();
        });
        let id = e.create(&["Resolve from the workspace", "--type", "research"]);
        let mut launch = e.cmd();
        launch
            .current_dir(&caller)
            .env("TRK_HOME", e.trk_dir())
            .env("PATH", path);
        let result = resume::success(launch, &["run", &id, "--foreground"]);
        assert_eq!(result["exit_code"], 0, "{command} {path}: {result}");
        assert_eq!(
            std::fs::read_to_string(root.join("observed-cwd"))
                .unwrap()
                .trim(),
            std::fs::canonicalize(&root).unwrap().to_str().unwrap(),
        );
    }
}

#[test]
fn foreground_exit_releases_unfinished_claim_with_status() {
    for (command, args, code) in [
        ("sh", vec!["-c", "exit 0"], 0),
        ("sh", vec!["-c", "exit 23"], 23),
    ] {
        let e = Env::new();
        harness(&e, command, &args);
        let id = e.create(&["Unfinished foreground session"]);
        let result = e.ok(&[
            "run",
            &id,
            "--harness",
            "harnesses.foreground",
            "--foreground",
        ]);
        assert_eq!(result["exit_code"], code);
        let issue = e.ok(&["show", &id]);
        assert_eq!(issue["state"], "open");
        assert!(issue["claim"].is_null());
        assert_eq!(issue["derived"]["ready"], true);
        let notes = issue["notes"].as_array().unwrap();
        assert_eq!(notes[0]["actor"], result["actor"]);
        assert_eq!(e.ok(&["ready"])[0]["id"], id);
        let history = e.ok(&["show", &id, "--with", "claims"]);
        assert_eq!(history["runs"][0]["id"], result["run_id"]);
        assert_eq!(history["claims"][0]["run_id"], result["run_id"]);
        assert_eq!(history["runs"][0]["outcome"], "session_ended");
    }
}

#[test]
fn foreground_exit_preserves_ended_and_replacement_sessions() {
    for (action, state) in [
        ("close \"$2\"", "closed"),
        ("wait \"$2\" --reason 'needs review'", "waiting"),
        ("release \"$2\" --message 'handed back'", "open"),
        (
            "release \"$2\" --message 'handed back' >/dev/null; env -u TRK_RUN_ID -u TRK_AUTHORITY_GENERATION \"$1\" --json --as human:replacement@example.com claim \"$2\"",
            "claimed",
        ),
    ] {
        let e = Env::new();
        shell(
            &e,
            &format!("\"$1\" --json {action} >/dev/null; \"$1\" --json show \"$2\" > \"$3\""),
        );
        let id = e.create(&["Agent ends its foreground work"]);
        let result = e.ok(&[
            "run",
            &id,
            "--harness",
            "harnesses.foreground",
            "--foreground",
        ]);
        assert_eq!(result["exit_code"], 0, "{action}");
        let before: Value =
            serde_json::from_slice(&std::fs::read(e.repo().join("before-exit.json")).unwrap())
                .unwrap();
        let issue = e.ok(&["show", &id]);
        assert_eq!(issue["state"], state);
        assert_eq!(issue, before["data"]);
        if state == "claimed" {
            assert_eq!(issue["claim"]["actor"], "human:replacement@example.com");
        }
    }
}

#[test]
fn missing_foreground_harness_is_rejected_before_claiming() {
    let e = Env::new();
    harness(&e, "sh", &[]);
    let id = e.create(&["Cannot start the foreground shell", "--type", "research"]);
    let output = e
        .cmd()
        .env("PATH", e.dir.path().join("no-executables"))
        .args([
            "--json",
            "run",
            &id,
            "--harness",
            "harnesses.foreground",
            "--foreground",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let issue = e.ok(&["show", &id]);
    assert_eq!(issue["state"], "open");
    assert_eq!(issue["derived"]["ready"], true);
    assert!(issue["claim"].is_null());
    assert_eq!(
        issue["notes"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
}

#[test]
fn foreground_interrupt_releases_claim_after_harness_stops() {
    for signal in ["-INT", "-TERM", "-HUP"] {
        let e = Env::new();
        shell(&e, "echo ready > \"$3\"; exec sleep 30");
        let id = e.create(&["Interrupted foreground session"]);
        let mut command = StdCommand::new(assert_cmd::cargo::cargo_bin("trk"));
        command
            .args([
                "--json",
                "run",
                &id,
                "--harness",
                "harnesses.foreground",
                "--foreground",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut runner = CheckRunner::spawn_command(&e, command);
        check_wait_until("foreground harness readiness", || {
            e.repo().join("before-exit.json").exists()
        });
        runner.signal(signal);
        assert!(runner.wait().success());
        let issue = e.ok(&["show", &id]);
        assert_eq!(issue["state"], "open");
        assert!(issue["claim"].is_null());
        assert_eq!(issue["derived"]["ready"], true);
        let note = issue["notes"][0]["body"].as_str().unwrap();
        assert!(note.starts_with("session exited (signal:"), "{note}");
    }
}

#[test]
fn foreground_child_receives_new_run_identity_without_parent_generation() {
    let e = Env::new();
    let captured = e.repo().join("run-identity");
    harness(
        &e,
        "sh",
        &[
            "-c",
            "printf '%s\\n%s\\n' \"$TRK_RUN_ID\" \"${TRK_AUTHORITY_GENERATION-unset}\" > \"$1\"",
            "capture",
            captured.to_str().unwrap(),
        ],
    );
    let id = e.create(&["Capture managed launch identity"]);
    let output = e
        .cmd()
        .env("TRK_RUN_ID", "invoking-run")
        .env("TRK_AUTHORITY_GENERATION", "77")
        .args([
            "--json",
            "run",
            &id,
            "--harness",
            "harnesses.foreground",
            "--foreground",
        ])
        .output()
        .unwrap();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{result}");
    assert_eq!(result["data"]["exit_code"], 0);
    let run_id = result["data"]["run_id"].as_str().unwrap();
    assert_eq!(
        std::fs::read_to_string(captured).unwrap(),
        format!("{run_id}\nunset\n")
    );
    let history = e.ok(&["show", &id, "--with", "claims"]);
    assert_eq!(history["runs"][0]["id"], run_id);
    assert_eq!(history["runs"][0]["outcome"], "session_ended");
}
