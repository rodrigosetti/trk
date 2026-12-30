use super::*;

#[test]
fn check_failed_group_cleanup_leaves_no_log() {
    let e = Env::new();
    let id = e.waiting(
        "cleanup failure",
        "echo $$ > \"$TRK_REPO/check-shell\"; echo captured-output; \
         while [ ! -f \"$TRK_REPO/check-release\" ]; do sleep 0.02; done",
    );
    let mut runner = CheckRunner::spawn(&e);
    let pgid = runner.ready();
    let offline = e.repo().join("offline-trk");
    std::fs::rename(e.trk_dir(), &offline).unwrap();
    std::fs::write(e.trk_dir(), "not a directory").unwrap();
    std::fs::write(e.repo().join("check-release"), "").unwrap();
    assert!(!runner.wait().success());
    std::fs::remove_file(e.trk_dir()).unwrap();
    std::fs::rename(offline, e.trk_dir()).unwrap();
    assert!(!check_group_alive(pgid));
    assert_eq!(e.ok(&["show", &id])["state"], "waiting");
}

#[test]
fn replayed_gate_uses_original_observation_time_for_dashboard_estimates() {
    let e = Env::new();
    let id = e.waiting("saved observation", "exit 1");
    // An older runner saved the result but stopped before disposition. Its
    // snapshot has precise timestamps but no monotonic duration measurement.
    let mut store = trk_core::Store::open(
        &e.trk_dir().join("trk.db"),
        trk_core::StoreOpts {
            now: Some("2026-11-20T10:00:02.1172Z".parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    let observation = trk_core::gate::GateObservation::from_bytes(
        &trk_core::gate::DisplaySchema::default(),
        br#"{"protocol":"gate-v1","outcome":"pending","summary":"still waiting","facts":{}}"#,
    )
    .unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            let wait = c.accepted_wait(&id)?.unwrap();
            c.record_gate_result(
                &id,
                &wait.wait_id,
                "attempt-saved",
                "2026-11-20T10:00:00.7834Z",
                trk_core::waits::GateEvidence::Observation { observation },
            )
        })
        .unwrap()
        .unwrap();
    drop(store);

    let pass = e.at("2026-11-20T10:05:00Z", &["queue", "run", &id, "--no-gc"]);
    assert_eq!(pass["results"][0]["result"], "retry");
    assert_eq!(pass["results"][0]["duration_ms"], 1333);
    assert_eq!(
        e.ok(&["dashboard"])["condition_runs"][0]["duration_ms"],
        1333
    );
    assert_eq!(
        e.ok(&["show", &id])["waiting"]["estimated_duration_ms"],
        1333
    );
}

#[test]
fn dashboard_records_external_gate_runs_across_restarts() {
    let e = Env::new();
    let retry = e.waiting("pending", "exit 75");
    let passed = e.waiting("complete", "exit 0");
    for count in [2, 3] {
        let mut command = StdCommand::new(assert_cmd::cargo::cargo_bin("trk"));
        command
            .args(["queue", "run", "--all", "--watch", "1h", "--no-gc"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut watcher = CheckRunner::spawn_command(&e, command);
        check_wait_until("external gate runs in the dashboard snapshot", || {
            e.ok(&["dashboard"])["condition_runs"]
                .as_array()
                .unwrap()
                .len()
                == count
        });
        watcher.signal("-TERM");
        watcher.wait();
        let snapshot = e.ok(&["dashboard"]);
        let runs = snapshot["condition_runs"].as_array().unwrap();
        assert_eq!(runs.len(), count);
        let pending = runs.iter().find(|r| r["issue_id"] == retry).unwrap();
        assert_eq!(pending["result"], "retry");
        assert_eq!(pending["exit"], 75);
        assert!(pending["duration_ms"].is_u64());
        let complete = runs.iter().find(|r| r["issue_id"] == passed).unwrap();
        assert_eq!(complete["result"], "passed");
        let shown = e.ok(&["show", &passed]);
        assert_eq!(shown["state"], "open");
        assert_eq!(
            shown["gate_result"]["evidence"]["observation"]["outcome"],
            "satisfied"
        );
        assert_eq!(
            shown["gate_result"]["disposition"]["disposition"],
            "pass_reopened"
        );
    }
}
