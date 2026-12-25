use super::*;

fn seed_check_holder(
    e: &Env,
    pid: i64,
    host: Option<&str>,
    started: &str,
    process_group: Option<i64>,
) {
    let store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    store.conn().execute(
        "INSERT OR REPLACE INTO check_lock (id, pid, host, started_at, pgid) VALUES (1, ?1, ?2, ?3, ?4)",
        (pid, host, started, process_group),
    ).unwrap();
}

#[test]
fn check_recovers_a_recycled_pid_without_touching_the_unrelated_process() {
    let e = Env::new();
    let id = e.waiting(
        "recycled pid",
        "echo ran > \"$TRK_REPO/recovered\"; exit 75",
    );
    // This live test process cannot be the runner from the year 2000.
    seed_check_holder(
        &e,
        i64::from(std::process::id()),
        Some(&local_host()),
        "2000-01-01T00:00:00Z",
        None,
    );
    // Previews use the same identity rules without mutating the lock.
    e.ok(&["gc", "--dry-run"]);
    assert_ne!(e.ok(&["whoami"])["queue_running"], Value::Null);
    let recovered = e.ok(&["queue", "run", &id]);
    assert_eq!(recovered["busy"], false);
    assert_eq!(recovered["results"][0]["result"], "retry");
    assert_eq!(
        std::fs::read_to_string(e.repo().join("recovered")).unwrap(),
        "ran\n"
    );
    assert_eq!(e.ok(&["whoami"])["queue_running"], Value::Null);
}

#[test]
fn check_keeps_ambiguous_process_identity_and_live_groups_locked() {
    let e = Env::new();
    let id = e.waiting("protected", "touch \"$TRK_REPO/unsafe\"; exit 75");
    let pid = i64::from(std::process::id());
    let process_group = i64::from(rustix::process::getpgrp().as_raw_pid());
    for (started, group) in [
        ("invalid timestamp", None),
        ("9999-01-01T00:00:00Z", None),
        ("2000-01-01T00:00:00Z", Some(process_group)),
    ] {
        seed_check_holder(&e, pid, Some(&local_host()), started, group);
        assert_eq!(e.ok(&["queue", "run", &id])["busy"], true);
        e.err(&["queue", "unlock"], 4, "invalid_state");
        assert!(!e.repo().join("unsafe").exists());
    }
}

#[test]
fn check_unlock_is_human_only_audited_and_recovers_unknown_hosts() {
    let e = Env::new();
    let id = e.waiting(
        "manual recovery",
        "echo ran > \"$TRK_REPO/unlocked\"; exit 75",
    );
    let here = local_host();
    for host in [Some("previous-host.invalid"), None, Some(here.as_str())] {
        // A local absent PID is safe; remote/unknown PIDs cannot be probed.
        let pid = if host == Some(here.as_str()) {
            i64::from(i32::MAX)
        } else {
            i64::from(std::process::id())
        };
        seed_check_holder(&e, pid, host, "2000-01-01T00:00:00Z", None);
        let before = e.ok(&["log"]);
        let holder = e.ok(&["whoami"])["queue_running"].clone();
        e.err(
            &["queue", "unlock", "--as", "agent:omp:unlock"],
            5,
            "not_permitted",
        );
        assert_eq!(e.ok(&["whoami"])["queue_running"], holder);
        assert_eq!(e.ok(&["log"]), before);
        if host != Some(here.as_str()) {
            assert_eq!(e.ok(&["queue", "run", &id])["busy"], true);
            assert!(!e.repo().join("unlocked").exists());
        }
        let unlocked = e.ok(&["queue", "unlock"]);
        assert_eq!(unlocked["unlocked"], true);
        assert_eq!(unlocked["holder"], holder);
        assert_eq!(e.ok(&["whoami"])["queue_running"], Value::Null);
        let log = e.ok(&["log"]);
        let event = log.as_array().unwrap().last().unwrap();
        assert_eq!(event["actor"], "human:alice@example.com");
        assert_eq!(event["issue_id"], Value::Null);
        assert_eq!(event["payload"]["queue_unlock"], holder);
    }
    let before = e.ok(&["log"]);
    assert_eq!(e.ok(&["queue", "unlock"])["unlocked"], false);
    assert_eq!(e.ok(&["log"]), before);
    assert_eq!(
        e.ok(&["queue", "run", &id])["results"][0]["result"],
        "retry"
    );
    assert!(e.repo().join("unlocked").exists());
}

fn recovery_watcher(e: &Env) -> CheckRunner {
    let mut command = StdCommand::new(assert_cmd::cargo::cargo_bin("trk"));
    command
        .args(["queue", "run", "--all", "--no-gc", "--watch", "1s"])
        .stdout(std::fs::File::create(e.repo().join("watch-output")).unwrap())
        .stderr(std::fs::File::create(e.repo().join("watch-errors")).unwrap());
    CheckRunner::spawn_command(e, command)
}

fn stop_recovery_watcher(e: &Env, watcher: &CheckRunner) {
    let store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    // An idle snapshot can race the next pass. Freeze only between passes:
    // otherwise cleanup from the active pass could delete the seeded lock.
    recovery_wait_until(e, "an idle period between queue passes", 10, || {
        store.conn().execute_batch("BEGIN IMMEDIATE").unwrap();
        let active: bool = store
            .conn()
            .query_row("SELECT EXISTS(SELECT 1 FROM check_lock)", [], |row| {
                row.get(0)
            })
            .unwrap();
        if active {
            store.conn().execute_batch("ROLLBACK").unwrap();
        }
        !active
    });
    // Keep the writer lock until all watcher threads are stopped so none
    // can be frozen holding it.
    watcher.signal("-STOP");
    check_wait_until("the recovery watcher to stop", || {
        use rustix::process::{Pid, Signal, WaitOptions, waitpid};
        let child = Pid::from_child(&watcher.child);
        let options = WaitOptions::NOHANG | WaitOptions::UNTRACED;
        let Some((_, status)) = waitpid(Some(child), options).unwrap() else {
            return false;
        };
        assert_eq!(
            status.stopping_signal(),
            Some(Signal::STOP.as_raw()),
            "watcher exited before stopping: {status:?}"
        );
        true
    });
    // Signal delivery alone is not a barrier: release only after the stop.
    store.conn().execute_batch("ROLLBACK").unwrap();
}

fn recovery_wait_until(
    e: &Env,
    description: &str,
    timeout_secs: u64,
    mut ready: impl FnMut() -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    while !ready() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {description}\nwatch stdout:\n{}\nwatch stderr:\n{}",
            std::fs::read_to_string(e.repo().join("watch-output")).unwrap(),
            std::fs::read_to_string(e.repo().join("watch-errors")).unwrap(),
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn watcher_recovers_its_own_abandoned_lock_after_the_group_is_gone() {
    for pgid in [None, Some(i64::from(i32::MAX))] {
        let e = Env::new();
        let mut watcher = recovery_watcher(&e);
        super::check_watch::snapshot(&e, watcher.child.id(), false);
        stop_recovery_watcher(&e, &watcher);
        let id = e.waiting(
            "self recovery",
            "printf 'executed\\n' >> \"$TRK_REPO/executions\"; touch \"$TRK_REPO/recovered\"",
        );
        let wait_id = e.ok(&["show", &id])["waiting"]["wait_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let store =
            trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default())
                .unwrap();
        assert!(
            store
                .read(None, |c| c.events(&id))
                .unwrap()
                .iter()
                .all(|event| event.payload.get("gate_attempt").is_none())
        );
        seed_check_holder(
            &e,
            i64::from(watcher.child.id()),
            Some(&local_host()),
            "9999-01-01T00:00:00Z",
            pgid,
        );
        watcher.signal("-CONT");
        recovery_wait_until(
            &e,
            "the never-executed gate to run after lock recovery",
            10,
            || e.ok(&["show", &id])["state"] == "open",
        );
        assert!(e.repo().join("recovered").exists());
        assert_eq!(
            std::fs::read_to_string(e.repo().join("executions")).unwrap(),
            "executed\n"
        );
        let shown = e.ok(&["show", &id]);
        assert_eq!(shown["gate_result"]["wait_id"], wait_id);
        assert_eq!(shown["gate_result"]["evidence"]["kind"], "observation");
        assert_eq!(
            shown["gate_result"]["evidence"]["observation"]["outcome"],
            "satisfied"
        );
        assert_eq!(
            shown["gate_result"]["disposition"]["disposition"],
            "pass_reopened"
        );
        watcher.signal("-TERM");
        assert!(!watcher.wait().success());
        assert_eq!(e.ok(&["whoami"])["queue_running"], Value::Null);
    }
}

#[test]
fn watcher_exits_instead_of_bypassing_its_own_live_check_group() {
    let e = Env::new();
    let mut watcher = recovery_watcher(&e);
    super::check_watch::snapshot(&e, watcher.child.id(), false);
    stop_recovery_watcher(&e, &watcher);
    e.waiting("protected self lock", "touch \"$TRK_REPO/unsafe\"");
    // The watcher has its own process group, which remains live while it runs.
    let pid = i64::from(watcher.child.id());
    seed_check_holder(
        &e,
        pid,
        Some(&local_host()),
        "9999-01-01T00:00:00Z",
        Some(pid),
    );
    watcher.signal("-CONT");
    assert!(!watcher.wait().success());
    assert!(!e.repo().join("unsafe").exists());
    assert_eq!(e.ok(&["whoami"])["queue_running"]["pid"], pid);
}

fn watcher_release_contention(permanent: bool) {
    let e = Env::new();
    let id = e.waiting(
        "release contention",
        "printf 'executed\\n' >> \"$TRK_REPO/executions\"; \
         echo $$ > \"$TRK_REPO/check-shell\"; \
         while [ ! -f \"$TRK_REPO/release-check\" ]; do sleep 0.02; done; exit 75",
    );
    let wait_id = e.ok(&["show", &id])["waiting"]["wait_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut watcher = recovery_watcher(&e);
    watcher.ready();
    let store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    let attempt = store
        .read(None, |c| c.events(&id))
        .unwrap()
        .into_iter()
        .find(|event| event.payload["gate_attempt"]["wait_id"] == wait_id)
        .unwrap()
        .payload["gate_attempt"]["attempt_id"]
        .as_str()
        .unwrap()
        .to_owned();
    store.conn().execute_batch("BEGIN IMMEDIATE").unwrap();
    std::fs::write(e.repo().join("release-check"), "").unwrap();
    // Keep the writer until both normal finish and a cleanup attempt have hit
    // the real SQLite busy timeout, rather than relying on a timed sleep.
    let retries = || {
        std::fs::read_to_string(e.repo().join("watch-errors"))
            .unwrap()
            .matches("retrying queue cleanup")
            .count()
    };
    recovery_wait_until(&e, "a failed queue cleanup attempt", 40, || retries() > 0);
    let persisted: bool = store
        .conn()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM gate_result WHERE attempt_id = ?1)",
            [&attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        !persisted,
        "the writer lock must prevent result persistence"
    );
    if permanent {
        // SQLite budgets requested sleeps, not wall time. On loaded macOS
        // runners the overshoot accumulates across every blocked write. Bound
        // two phases separately, allowing twice the sleep budget for each.
        let busy_ms: u64 = store
            .conn()
            .pragma_query_value(None, "busy_timeout", |row| row.get(0))
            .unwrap();
        let phase_secs = (2 * 4 * busy_ms).div_ceil(1000);
        // Two remaining execution attempts and two coordinator attempts,
        // plus both 100/200 ms backoff sequences, lead to the last retry.
        recovery_wait_until(
            &e,
            "both queue cleanup retry sequences",
            phase_secs + 1,
            || retries() >= 4,
        );
        // Final coordinator attempt, in-flight heartbeat join, watcher
        // unregister and fatal error recording can each block once more.
        let mut status = None;
        recovery_wait_until(
            &e,
            "the watcher to exit after bounded cleanup retries",
            phase_secs,
            || {
                status = watcher.child.try_wait().unwrap();
                status.is_some()
            },
        );
        assert!(!status.unwrap().success());
        assert_eq!(retries(), 4, "cleanup retries must stay bounded");
        let output = std::fs::read_to_string(e.repo().join("watch-output")).unwrap();
        assert!(
            output.contains("could not release waiting queue ownership"),
            "fatal cleanup must preserve the ownership-retention error:\n{output}"
        );
        store.conn().execute_batch("ROLLBACK").unwrap();
        let retained = e.ok(&["whoami"]);
        assert_eq!(retained["queue_running"]["pid"], watcher.child.id());
        assert_eq!(retained["queue_executions"][0]["attempt_id"], attempt);
        // Recover the dead owner, but never replay an attempt with uncertain side effects.
        assert_eq!(
            e.ok(&["queue", "run", &id])["results"][0]["result"],
            "failed"
        );
    } else {
        store.conn().execute_batch("ROLLBACK").unwrap();
        recovery_wait_until(
            &e,
            "the watcher to record the interrupted attempt",
            10,
            || e.ok(&["show", &id])["state"] == "open",
        );
        assert!(watcher.child.try_wait().unwrap().is_none());
        watcher.signal("-TERM");
        assert!(!watcher.wait().success());
    }
    let shown = e.ok(&["show", &id]);
    assert_eq!(shown["state"], "open");
    let result = &shown["gate_result"];
    assert_eq!(result["wait_id"], wait_id);
    assert_eq!(result["attempt_id"], attempt);
    assert_eq!(result["evidence"]["kind"], "runner_error");
    assert_eq!(result["evidence"]["error"]["kind"], "execution");
    assert_eq!(result["evidence"]["error"]["code"], "interrupted_attempt");
    assert_eq!(result["disposition"]["disposition"], "failed");
    assert_eq!(
        std::fs::read_to_string(e.repo().join("executions")).unwrap(),
        "executed\n"
    );
    let recovered = e.ok(&["whoami"]);
    assert_eq!(recovered["queue_running"], Value::Null);
    assert_eq!(recovered["queue_executions"], json!([]));
}

#[test]
fn watcher_recovers_an_interrupted_gate_after_database_contention_during_release() {
    watcher_release_contention(false);
}

#[test]
fn watcher_exits_after_persistent_database_contention_during_release() {
    watcher_release_contention(true);
}
