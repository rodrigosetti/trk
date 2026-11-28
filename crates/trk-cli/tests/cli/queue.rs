use super::*;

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
