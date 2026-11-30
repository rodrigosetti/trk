use super::*;

fn assert_queue_surfaces(e: &Env, expected: &Value) {
    for args in [&["whoami"][..], &["queue", "list"][..], &["dashboard"][..]] {
        for actor in [Some("agent:omp:queue-reader"), None] {
            let mut command = e.cmd();
            if let Some(actor) = actor {
                command.env("TRK_ACTOR", actor);
            } else {
                command.env_remove("TRK_ACTOR");
            }
            let output = command.arg("--json").args(args).output().unwrap();
            let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert!(output.status.success(), "{args:?}: {envelope:#}");
            assert_eq!(envelope["ok"], true, "{args:?}: {envelope:#}");
            assert_eq!(envelope["schema_version"], 6);
            assert_eq!(&envelope["data"]["queue"], expected, "{args:?}");
            if args[0] == "whoami" {
                assert_eq!(envelope["data"]["queue_running"], Value::Null);
            } else {
                assert_eq!(envelope["data"]["queue_runner"], Value::Null);
            }
        }
    }
}

#[test]
fn queue_settings_round_trip_through_all_read_only_json_surfaces() {
    let e = Env::new();
    assert_queue_surfaces(
        &e,
        &json!({
            "enabled": false,
            "set_by": null,
            "set_at": null,
            "runner": null,
            "status": "stopped",
        }),
    );

    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    let setting = store
        .write("human:alice@example.com", false, |c| {
            c.set_queue_enabled(true)
        })
        .unwrap();
    assert!(setting.enabled);
    assert_eq!(setting.set_by.as_deref(), Some("human:alice@example.com"));
    setting
        .set_at
        .as_deref()
        .unwrap()
        .parse::<jiff::Timestamp>()
        .unwrap();
    assert_eq!(store.read(None, |c| c.queue_setting()).unwrap(), setting);
    drop(store);
    assert_queue_surfaces(
        &e,
        &json!({
            "enabled": true,
            "set_by": setting.set_by,
            "set_at": setting.set_at,
            "runner": null,
            "status": "down",
        }),
    );
}

#[test]
fn queue_setting_audit_records_attribution_and_renders_merge_intent() {
    let e = Env::new();
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    let enabled = store
        .write("human:alice@example.com", false, |c| {
            c.set_queue_enabled(true)
        })
        .unwrap();
    let disabled = store
        .write("human:alice@example.com", false, |c| {
            c.set_queue_enabled(false)
        })
        .unwrap();
    drop(store);
    let events = e.ok(&["log"]);
    let queue_events: Vec<_> = events
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["payload"].get("queue").is_some())
        .collect();
    assert_eq!(queue_events.len(), 2);
    for (event, setting, from, to) in [
        (queue_events[0], enabled, false, true),
        (queue_events[1], disabled, true, false),
    ] {
        assert_eq!(event["op"], "set");
        assert_eq!(event["issue_id"], Value::Null);
        assert_eq!(event["actor"], "human:alice@example.com");
        assert_eq!(event["at"], setting.set_at.unwrap());
        assert_eq!(event["payload"], json!({"queue": {"from": from, "to": to}}));
    }
    let pretty = e
        .cmd()
        .args(["--format", "pretty", "--no-color", "log"])
        .output()
        .unwrap();
    assert!(pretty.status.success());
    let pretty = String::from_utf8(pretty.stdout).unwrap();
    assert!(pretty.contains("enabled queue merges"), "{pretty}");
    assert!(pretty.contains("disabled queue merges"), "{pretty}");
}

#[test]
fn queue_list_includes_conditions_and_human_waits_without_running_them() {
    let e = Env::new();
    let id = e.waiting("Retry later", "exit 75");
    let human = e.create(&["Human decision"]);
    e.ok(&["claim", &human]);
    e.ok(&["wait", &human, "--reason", "choose a store"]);

    let queue = e.ok(&["queue"]);
    assert_eq!(queue, e.ok(&["queue", "list"]));
    assert_eq!(queue["queue_runner"], Value::Null);
    assert_eq!(queue["lock"], Value::Null);
    let issues = queue["issues"].as_array().unwrap();
    let waiting = &issues.iter().find(|i| i["id"] == id).unwrap()["waiting"];
    assert_eq!(waiting["condition"], "exit 75");
    assert_eq!(waiting["reason"], "testing");
    assert_eq!(waiting["next_run_at"], "2026-11-20T10:00:00Z");
    assert_eq!(waiting["last_exit"], Value::Null);
    assert!(waiting.get("check").is_none());
    let waiting = &issues.iter().find(|i| i["id"] == human).unwrap()["waiting"];
    assert_eq!(waiting["condition"], Value::Null);
    assert_eq!(waiting["reason"], "choose a store");

    let run = e.ok(&["queue", "run", &id, "--no-gc"]);
    assert_eq!(run["results"][0]["result"], "retry");
    assert_eq!(run["results"][0]["next_run_at"], "2026-11-20T10:05:00Z");
    let queue = e.ok(&["queue", "list"]);
    let issue = queue["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .unwrap();
    assert_eq!(issue["waiting"]["last_exit"], 75);
    assert_eq!(issue["waiting"]["last_run_at"], "2026-11-20T10:00:00Z");
    assert_eq!(e.ok(&["queue", "unlock"])["unlocked"], false);
    assert!(e.ok(&["whoami"]).get("check_running").is_none());
}

#[test]
fn removed_cli_spellings_are_rejected_without_changing_waiting_state() {
    let e = Env::new();
    let id = e.waiting("Pending", "exit 75");
    for args in [vec!["check", &id], vec!["wait", &id, "--check", "exit 0"]] {
        let out = e.cmd().args(&args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
    assert_eq!(e.ok(&["show", &id])["waiting"]["condition"], "exit 75");
}

#[test]
fn legacy_config_table_is_an_actionable_error() {
    let e = Env::new();
    let path = e.trk_dir().join("config.toml");
    let mut config = std::fs::read_to_string(&path).unwrap();
    config.push_str("\n[check]\ninterval = \"1m\"\n");
    std::fs::write(path, config).unwrap();
    let (_, envelope) = e.run(&["queue", "list"]);
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], "config_invalid");
    assert!(
        envelope["error"]["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("[queue]"))
    );
}
