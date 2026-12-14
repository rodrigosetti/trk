use super::*;

fn live_data(e: &Env, args: &[&str]) -> Value {
    let output = e
        .std_cmd()
        .env_remove("TRK_NOW")
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{args:?}: {envelope}");
    envelope["data"].clone()
}

#[test]
fn idle_harness_renews_without_cli_traffic_and_dead_sessions_expire() {
    for crash in [false, true] {
        let e = Env::new();
        e.set_config("agent_lease = \"30m\"", "agent_lease = \"2s\"");
        let target = e.create(&["Existing collaborator issue"]);
        let created_path = e.repo().join("created.json");
        let ready = e.repo().join("harness-ready");
        let done = e.repo().join("harness-done");
        let shell_path = e.repo().join("supervised-command");
        let config_path = e.trk_dir().join("config.toml");
        let mut config: toml::Value =
            toml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
        let idle = toml::Value::try_from(json!({
            "command": "sh",
            "tool_policy": {"unrestricted": []},
            "args": ["-ec", "trk create --repo . 'New related issue' --json > \"$4\"; trk edit \"$3\" --title 'Updated by session' --json >/dev/null; echo ready > \"$1\"; while [ ! -f \"$2\" ]; do sleep 0.05; done", "idle", ready, done, target, created_path]
        })).unwrap();
        config["harnesses"]
            .as_table_mut()
            .unwrap()
            .insert("idle".into(), idle);
        config["compute"] = toml::Value::try_from(json!({
            "default": "compute.idle",
            "profiles": {"idle": {"harness": "harnesses.idle"}}
        }))
        .unwrap();
        config["launcher"]["use"] = toml::Value::try_from(["controlled"]).unwrap();
        config["launcher"]["profiles"]
            .as_table_mut()
            .unwrap()
            .insert(
                "controlled".into(),
                toml::Value::try_from(json!({
                    "start": ["sh", "-c", "printf '%s' \"$1\" > \"$2\"", "capture",
                              "{shell_command}", shell_path]
                }))
                .unwrap(),
            );
        config["workflows"]["fixture"] = toml::Value::try_from(json!({
            "workspace": "project_root", "deliverable": "notes"
        }))
        .unwrap();
        config["bindings"]["landing"]
            .as_table_mut()
            .unwrap()
            .remove("workflows.fixture");
        std::fs::write(config_path, toml::to_string(&config).unwrap()).unwrap();
        let id = e.create(&["Idle session lease"]);
        let spec = live_data(&e, &["run", &id, "--harness", "harnesses.idle", "--full"]);
        let session = Path::new(spec["plan"]["identity"]["session_dir"].as_str().unwrap());
        let mcp: Value =
            serde_json::from_slice(&std::fs::read(session.join("mcp.json")).unwrap()).unwrap();
        assert_eq!(mcp, json!({"mcpServers": {}}));
        let shell_command = std::fs::read_to_string(shell_path).unwrap();
        let original: jiff::Timestamp = live_data(&e, &["show", &id])["claim"]["lease_until"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let mut command = StdCommand::new("sh");
        command
            .args([
                "-c",
                "unset TRK_NOW; exec sh -c \"$1\"",
                "supervised",
                &shell_command,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut runner = CheckRunner::spawn_command(&e, command);
        check_wait_until("idle harness startup", || ready.exists());
        let until = original + jiff::SignedDuration::from_millis(150);
        let created: Value =
            serde_json::from_slice(&std::fs::read(&created_path).unwrap()).unwrap();
        assert_eq!(created["data"]["created_by"], spec["actor"]);
        assert!(
            !Path::new(spec["plan"]["workspace"]["cwd"].as_str().unwrap())
                .join(".agents/skills/trk")
                .exists()
        );
        assert!(
            e.dir
                .path()
                .join("home/.agents/skills/trk/SKILL.md")
                .is_file()
        );
        while jiff::Timestamp::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // No CLI traffic occurred during the original lease. A real process
        // renewed it, rather than a read extending the lease as a side effect.
        let working = live_data(&e, &["show", &id]);
        assert_eq!(working["state"], "claimed");
        assert_eq!(working["claim"]["actor"], spec["actor"]);
        let renewed: jiff::Timestamp = working["claim"]["lease_until"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!(renewed > original);
        let log = live_data(&e, &["log", &target]);
        let edit = log
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["op"] == "set")
            .unwrap();
        assert_eq!(edit["actor"], spec["actor"]);
        if crash {
            assert!(check_signal(-i64::from(runner.child.id()), "-KILL"));
            assert!(!runner.wait().success());
            let latest: jiff::Timestamp = live_data(&e, &["show", &id])["claim"]["lease_until"]
                .as_str()
                .unwrap()
                .parse()
                .unwrap();
            let after = (latest + jiff::SignedDuration::from_secs(1)).to_string();
            // Lease expiry is swept by the next write, not read-only observation.
            let replacement = "agent:omp:replacement";
            let reclaimed = e.at(&after, &["claim", &id, "--as", replacement]);
            assert_eq!(reclaimed["claim"]["actor"], replacement);
            e.at(&after, &["release", &id, "--as", replacement]);
        } else {
            std::fs::write(&done, "done").unwrap();
            assert!(runner.wait().success());
        }
        let recovered = live_data(&e, &["show", &id]);
        assert_eq!(recovered["state"], "open");
        assert!(recovered["claim"].is_null());
        assert_eq!(recovered["derived"]["ready"], true);
    }
}
