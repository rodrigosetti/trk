use super::*;

fn spawn(e: &Env) -> CheckRunner {
    let mut command = StdCommand::new(assert_cmd::cargo::cargo_bin("trk"));
    command
        .args(["--json", "queue", "run", "--all", "--watch", "1h"])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    CheckRunner::spawn_command(e, command)
}

pub(super) fn snapshot(e: &Env, pid: u32, busy: bool) -> Value {
    let mut watcher = Value::Null;
    let mut queue = Value::Null;
    check_wait_until("the expected watcher dashboard state", || {
        let dashboard = e.ok(&["dashboard"]);
        watcher = dashboard["queue_runner"].clone();
        queue = dashboard["queue"].clone();
        watcher["pid"] == pid && watcher["busy"] == busy
    });
    assert_eq!(queue["enabled"], false);
    assert_eq!(queue["runner"], watcher);
    assert_eq!(queue["status"], if busy { "working" } else { "unmanaged" });
    assert_eq!(watcher["host"], local_host());
    for field in ["started_at", "heartbeat_at"] {
        watcher[field]
            .as_str()
            .unwrap()
            .parse::<jiff::Timestamp>()
            .unwrap();
    }
    watcher
}

fn rows(e: &Env) -> Vec<(i64, String, String, String)> {
    let store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    let mut statement = store
        .conn()
        .prepare(
            "SELECT pid, host, started_at, heartbeat_at FROM check_watch ORDER BY started_at, pid",
        )
        .unwrap();
    statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

#[test]
fn idle_watcher_is_visible_refreshes_heartbeat_and_cleans_up_on_signal() {
    let e = Env::new();
    let mut runner = spawn(&e);
    let first = snapshot(&e, runner.child.id(), false);
    // Env fixes TRK_NOW; watch liveness must instead use physical wall time.
    let started = first["started_at"]
        .as_str()
        .unwrap()
        .parse::<jiff::Timestamp>()
        .unwrap();
    assert!((jiff::Timestamp::now().as_second() - started.as_second()).abs() < 30);
    let mut refreshed = Value::Null;
    check_wait_until("an idle heartbeat refresh within two intervals", || {
        refreshed = snapshot(&e, runner.child.id(), false);
        refreshed["heartbeat_at"] != first["heartbeat_at"]
    });
    assert_eq!(refreshed["started_at"], first["started_at"]);
    assert!(
        refreshed["heartbeat_at"]
            .as_str()
            .unwrap()
            .parse::<jiff::Timestamp>()
            .unwrap()
            > first["heartbeat_at"]
                .as_str()
                .unwrap()
                .parse::<jiff::Timestamp>()
                .unwrap()
    );
    runner.signal("-TERM");
    assert!(!runner.wait().success());
    assert!(
        rows(&e).is_empty(),
        "clean shutdown must delete the registration"
    );
    assert_eq!(e.ok(&["dashboard"])["queue_runner"], Value::Null);
    assert_eq!(e.ok(&["dashboard"])["queue"]["status"], "stopped");
}

#[test]
fn killed_watcher_is_filtered_despite_fresh_heartbeat() {
    let e = Env::new();
    let mut runner = spawn(&e);
    snapshot(&e, runner.child.id(), false);
    assert_eq!(rows(&e).len(), 1);
    runner.signal("-KILL");
    assert!(!runner.wait().success());
    // No expiry sleep: the heartbeat is still fresh, but the local pid is dead.
    assert_eq!(e.ok(&["dashboard"])["queue_runner"], Value::Null);
}

#[test]
fn two_watchers_coexist_and_releasing_one_preserves_the_other() {
    let e = Env::new();
    let mut first = spawn(&e);
    snapshot(&e, first.child.id(), false);
    let mut second = spawn(&e);
    check_wait_until("both independent watcher registrations", || {
        rows(&e).len() == 2
    });
    let registered = rows(&e);
    for runner in [&first, &second] {
        assert!(
            registered
                .iter()
                .any(|row| row.0 == i64::from(runner.child.id()))
        );
    }
    first.signal("-INT");
    assert!(!first.wait().success());
    snapshot(&e, second.child.id(), false);
    assert_eq!(rows(&e).len(), 1);
    second.signal("-TERM");
    assert!(!second.wait().success());
    assert_eq!(rows(&e).len(), 0);
}

#[test]
fn one_shot_lock_holder_publishes_current_check_without_registering_a_watcher() {
    let e = Env::new();
    let id = e.waiting(
        "one shot",
        "echo $$ > \"$TRK_REPO/check-shell\"; \
        while [ ! -f \"$TRK_REPO/release\" ]; do sleep 0.02; done; exit 75",
    );
    let mut runner = CheckRunner::spawn(&e);
    let pgid = runner.ready();
    assert_check_busy(&e, runner.child.id(), pgid);
    let current = snapshot(&e, runner.child.id(), true);
    assert_eq!(current["running"][0]["issue_id"], id);
    assert!(current["pause_seconds"].is_null());
    assert!(current["next_pass_at"].is_null());
    let shown = e.ok(&["show", &id]);
    assert!(shown["waiting"]["schedule"]["timeout_ms"].as_u64().unwrap() > 0);
    assert_eq!(
        current["running"][0]["wait_id"],
        shown["waiting"]["wait_id"]
    );
    assert_eq!(shown["waiting"]["phase"], "running");
    assert_eq!(
        shown["waiting"]["started_at"],
        current["running"][0]["started_at"]
    );
    assert_eq!(rows(&e).len(), 0);
    std::fs::write(e.repo().join("release"), "").unwrap();
    assert!(runner.wait().success());
    assert!(e.ok(&["dashboard"])["queue_runner"].is_null());
}

#[test]
fn watcher_reports_busy_and_refreshes_heartbeat_during_a_long_check() {
    let e = Env::new();
    let id = e.waiting(
        "long watch check",
        "echo $$ > \"$TRK_REPO/check-shell\"; \
        while [ ! -f \"$TRK_REPO/release\" ]; do sleep 0.02; done; exit 75",
    );
    let mut runner = spawn(&e);
    runner.ready();
    let first = snapshot(&e, runner.child.id(), true);
    assert_eq!(first["running"][0]["issue_id"], id);
    assert_eq!(first["pause_seconds"], 3600);
    assert!(first["last_pass_started_at"].is_string());
    assert!(first["running"][0]["started_at"].is_string());
    assert!(first["next_pass_at"].is_null());
    check_wait_until("a heartbeat while the check owns the queue lock", || {
        snapshot(&e, runner.child.id(), true)["heartbeat_at"] != first["heartbeat_at"]
    });
    std::fs::write(e.repo().join("release"), "").unwrap();
    let idle = snapshot(&e, runner.child.id(), false);
    assert_eq!(idle["started_at"], first["started_at"]);
    assert_eq!(idle["running"], serde_json::json!([]));
    let mut scheduled = Value::Null;
    check_wait_until("the watcher to publish its next pass", || {
        scheduled = snapshot(&e, runner.child.id(), false);
        scheduled["next_pass_at"].is_string()
    });
    let finished: jiff::Timestamp = scheduled["last_pass_finished_at"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let next: jiff::Timestamp = scheduled["next_pass_at"].as_str().unwrap().parse().unwrap();
    assert_eq!(next - finished, jiff::SignedDuration::from_secs(3600));
    runner.signal("-INT");
    assert!(!runner.wait().success());
}
