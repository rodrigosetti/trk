use super::*;
use std::process::{Child, Output};
use std::time::{Duration, Instant};

/// Reap every subprocess even if a timing or JSON assertion panics.
struct Process {
    child: Option<Child>,
}

impl Process {
    fn spawn(mut command: StdCommand) -> Self {
        Self {
            child: Some(command.spawn().unwrap()),
        }
    }

    fn id(&self) -> u32 {
        self.child.as_ref().unwrap().id()
    }

    fn assert_waiting(&mut self) {
        assert!(
            self.child.as_mut().unwrap().try_wait().unwrap().is_none(),
            "long poll returned before the dashboard changed or its timeout elapsed"
        );
    }

    fn finish(&mut self, timeout: Duration) -> Output {
        let deadline = Instant::now() + timeout;
        loop {
            if self.child.as_mut().unwrap().try_wait().unwrap().is_some() {
                return self.child.take().unwrap().wait_with_output().unwrap();
            }
            assert!(
                Instant::now() < deadline,
                "subprocess did not exit promptly"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn signal(&self, signal: i32) {
        assert_eq!(unsafe { libc::kill(self.id() as libc::pid_t, signal) }, 0);
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn command(e: &Env, args: &[&str]) -> StdCommand {
    let mut command = StdCommand::new(assert_cmd::cargo::cargo_bin("trk"));
    command
        .current_dir(e.repo())
        .env("HOME", e.dir.path().join("home"))
        .env("TRK_USER_DIR", e.user_dir())
        .env("TRK_HOME", e.trk_dir())
        .env("TRK_ACTOR", "human:alice@example.com")
        // These tests observe generated_at advancing, rather than Env's fixed clock.
        .env_remove("TRK_NOW")
        .env_remove("TRK_FORMAT")
        .env_remove("TRK_DIR")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn data(output: Output) -> Value {
    assert!(
        output.status.success(),
        "dashboard failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["ok"], true, "{envelope:#}");
    assert_eq!(envelope["schema_version"], 12);
    envelope["data"].clone()
}

fn snapshot(e: &Env) -> Value {
    data(Process::spawn(command(e, &["--json", "dashboard"])).finish(Duration::from_secs(2)))
}

fn token(snapshot: &Value) -> &str {
    let token = snapshot["etag"]
        .as_str()
        .expect("dashboard etag is a string");
    assert!(!token.is_empty(), "dashboard etag must not be empty");
    token
}

fn waiter(e: &Env, etag: &str, timeout: &str) -> Process {
    Process::spawn(command(
        e,
        &[
            "--json",
            "dashboard",
            "--wait-change",
            etag,
            "--timeout",
            timeout,
        ],
    ))
}

fn store(e: &Env) -> trk_core::Store {
    trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap()
}

/// A live local pid with a persisted watcher row, but no background DB writer.
fn registered_runner(e: &Env, store: &trk_core::Store) -> Process {
    let mut command = StdCommand::new("sleep");
    command
        .arg("60")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let runner = Process::spawn(command);
    store
        .read(None, |c| {
            c.check_watch_register(i64::from(runner.id()), Some(&local_host()))
        })
        .unwrap();
    assert_eq!(snapshot(e)["queue_runner"]["pid"], runner.id());
    runner
}

#[test]
fn stale_and_empty_tokens_return_the_current_snapshot_without_waiting() {
    let e = Env::new();
    let first = snapshot(&e);
    // A real, previously valid token becomes stale after a separate CLI write.
    let id = e.create(&["visible before polling"]);
    for (etag, timeout) in [(token(&first), "3s"), ("", "6m")] {
        let current = data(waiter(&e, etag, timeout).finish(Duration::from_secs(2)));
        assert_ne!(token(&current), token(&first));
        assert!(
            current["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|issue| issue["id"] == id),
            "{current:#}"
        );
    }
}

#[test]
fn another_cli_process_wakes_a_matching_waiter() {
    let e = Env::new();
    let first = snapshot(&e);
    let mut poll = waiter(&e, token(&first), "30s");
    std::thread::sleep(Duration::from_millis(350));
    poll.assert_waiting();

    // This must complete while the reader is waiting: no held write transaction.
    let mut writer = Process::spawn(command(
        &e,
        &["--json", "create", "--repo", ".", "wake the dashboard"],
    ));
    let id = data(writer.finish(Duration::from_secs(2)))["id"].clone();
    let changed = data(poll.finish(Duration::from_secs(3)));
    assert_ne!(token(&changed), token(&first));
    assert!(
        changed["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue["id"] == id),
        "{changed:#}"
    );
}

#[test]
fn runner_death_wakes_a_matching_waiter_without_a_database_write() {
    let e = Env::new();
    let store = store(&e);
    let mut runner = registered_runner(&e, &store);
    let first = snapshot(&e);
    let version = || {
        store
            .conn()
            .query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    let mut poll = waiter(&e, token(&first), "30s");
    std::thread::sleep(Duration::from_millis(350));
    poll.assert_waiting();
    runner.signal(libc::SIGKILL);
    assert!(!runner.finish(Duration::from_secs(1)).status.success());

    let changed = data(poll.finish(Duration::from_secs(3)));
    assert_eq!(
        version(),
        before,
        "liveness must change without a DB commit"
    );
    assert_ne!(token(&changed), token(&first));
    assert!(changed["queue_runner"].is_null(), "{changed:#}");
    let registrations: i64 = store
        .conn()
        .query_row("SELECT count(*) FROM check_watch", [], |row| row.get(0))
        .unwrap();
    assert_eq!(registrations, 1, "the dead runner's row must still exist");
}

#[test]
fn heartbeat_and_generated_at_changes_do_not_finish_a_matching_poll_early() {
    let e = Env::new();
    let store = store(&e);
    let runner = registered_runner(&e, &store);
    let first = snapshot(&e);
    let started = Instant::now();
    let mut poll = waiter(&e, token(&first), "3s");
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(450));
        poll.assert_waiting();
        // Commits on another connection wake data_version without changing etag.
        store
            .read(None, |c| {
                c.check_watch_heartbeat(i64::from(runner.id()), Some(&local_host()))
            })
            .unwrap();
    }
    let current = data(poll.finish(Duration::from_secs(3)));
    assert!(started.elapsed() >= Duration::from_millis(2750));
    assert_eq!(token(&current), token(&first));
    assert_eq!(current["queue_runner"]["pid"], runner.id());
    assert_ne!(
        current["queue_runner"]["heartbeat_at"],
        first["queue_runner"]["heartbeat_at"]
    );
    let timestamp = |value: &Value| {
        value["generated_at"]
            .as_str()
            .unwrap()
            .parse::<jiff::Timestamp>()
            .unwrap()
    };
    assert!(timestamp(&current) > timestamp(&first));
}

#[test]
fn zero_timeout_returns_a_matching_snapshot_immediately() {
    let e = Env::new();
    let first = snapshot(&e);
    let current = data(waiter(&e, token(&first), "0s").finish(Duration::from_secs(2)));
    assert_eq!(token(&current), token(&first));
}

fn assert_bad_args(output: Output) {
    assert_eq!(output.status.code(), Some(2));
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "expected a JSON bad_args envelope ({error}): stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], "bad_args");
}

#[test]
fn wait_change_requires_literal_json_even_when_json_is_selected_otherwise() {
    let e = Env::new();
    for args in [
        vec!["dashboard", "--wait-change", "", "--timeout", "0s"],
        vec![
            "--format",
            "json",
            "dashboard",
            "--wait-change",
            "",
            "--timeout",
            "0s",
        ],
    ] {
        assert_bad_args(Process::spawn(command(&e, &args)).finish(Duration::from_secs(2)));
    }
    let mut via_environment = command(&e, &["dashboard", "--wait-change", "", "--timeout", "0s"]);
    via_environment.env("TRK_FORMAT", "json");
    assert_bad_args(Process::spawn(via_environment).finish(Duration::from_secs(2)));
}

#[test]
fn timeout_requires_wait_change_and_a_valid_duration() {
    let e = Env::new();
    for args in [
        vec!["--json", "dashboard", "--timeout", "0s"],
        vec![
            "--json",
            "dashboard",
            "--wait-change",
            "",
            "--timeout",
            "nonsense",
        ],
        vec![
            "--json",
            "dashboard",
            "--wait-change",
            "",
            "--timeout",
            "1fortnight",
        ],
    ] {
        assert_bad_args(Process::spawn(command(&e, &args)).finish(Duration::from_secs(2)));
    }
}

#[test]
fn signals_terminate_matching_polls_promptly() {
    let e = Env::new();
    // The liveness probe marks snapshot entry, after the SIGPIPE handler is
    // installed. A fixed sleep can send SIGPIPE during process startup, when
    // Rust still ignores it, especially with concurrent CLI tests.
    let config_path = e.trk_dir().join("config.toml");
    let mut config = std::fs::read_to_string(&config_path).unwrap();
    config.push_str(
        r#"
[launcher.profiles.signal_probe]
start = ["true"]
exists = ["sh", "-c", ": > \"$TRK_SIGNAL_READY\""]
"#,
    );
    std::fs::write(config_path, config).unwrap();
    let id = e.create(&["signal probe"]);
    store(&e)
        .write("agent:omp:signal-probe", false, |c| {
            c.claim(
                &id,
                trk_core::ops::ClaimOpts {
                    terminal: Some("signal-probe".into()),
                    launcher: Some("signal_probe".into()),
                    host: Some(local_host()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let ready = e.repo().join("signal-ready");
    let mut initial = command(&e, &["--json", "dashboard"]);
    initial.env("TRK_SIGNAL_READY", &ready);
    let first = data(Process::spawn(initial).finish(Duration::from_secs(2)));
    for signal in [libc::SIGTERM, libc::SIGPIPE] {
        // Exercise the default long-poll timeout, not a short explicit timeout.
        std::fs::remove_file(&ready).unwrap();
        let mut cmd = command(&e, &["--json", "dashboard", "--wait-change", token(&first)]);
        cmd.env("TRK_SIGNAL_READY", &ready);
        let mut poll = Process::spawn(cmd);
        check_wait_until("the long-poll snapshot liveness probe", || ready.exists());
        poll.assert_waiting();
        poll.signal(signal);
        assert!(
            !poll.finish(Duration::from_secs(2)).status.success(),
            "signal {signal} must not be reported as a successful snapshot"
        );
    }
}

#[test]
fn polling_opens_read_only_even_while_another_connection_holds_the_writer_lock() {
    let e = Env::new();
    let first = snapshot(&e);
    let store = store(&e);
    // Store owns rollback on panic, so a failed assertion cannot leak the lock.
    store.conn().execute_batch("BEGIN IMMEDIATE").unwrap();
    let current = data(waiter(&e, "", "3s").finish(Duration::from_secs(2)));
    assert_eq!(token(&current), token(&first));
    store.conn().execute_batch("ROLLBACK").unwrap();
}

#[test]
fn polling_preserves_read_only_access_with_clean_files_or_existing_wal() {
    use std::os::unix::fs::PermissionsExt;

    for existing_wal in [false, true] {
        let e = Env::new();
        let database = e.trk_dir().join("trk.db");
        let keeper = existing_wal.then(|| {
            let conn = rusqlite::Connection::open(&database).unwrap();
            conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
            conn.pragma_update(None, "user_version", trk_core::store::schema_version())
                .unwrap();
            conn
        });
        let first = snapshot(&e);
        let original_permissions = std::fs::metadata(&database).unwrap().permissions();
        std::fs::set_permissions(&database, std::fs::Permissions::from_mode(0o444)).unwrap();
        let current = data(waiter(&e, "", "0s").finish(Duration::from_secs(2)));
        assert_eq!(
            token(&current),
            token(&first),
            "existing_wal={existing_wal}"
        );
        std::fs::set_permissions(&database, original_permissions).unwrap();
        drop(keeper);
    }
}

#[test]
fn a_closed_stdout_pipe_abandons_a_matching_poll_promptly() {
    let e = Env::new();
    let first = snapshot(&e);
    let mut poll = waiter(&e, token(&first), "30s");
    std::thread::sleep(Duration::from_millis(350));
    poll.assert_waiting();
    // No signal is delivered: dropping the consumer must be noticed even while
    // there is no changed snapshot for the producer to write.
    drop(poll.child.as_mut().unwrap().stdout.take().unwrap());
    assert!(!poll.finish(Duration::from_secs(2)).status.success());
}

#[test]
fn heartbeat_expiry_wakes_a_waiter_while_the_runner_process_is_still_alive() {
    let e = Env::new();
    let store = store(&e);
    let mut runner = registered_runner(&e, &store);
    let heartbeat = (jiff::Timestamp::now() - jiff::SignedDuration::from_secs(28)).to_string();
    store
        .conn()
        .execute("UPDATE check_watch SET heartbeat_at = ?1", [&heartbeat])
        .unwrap();
    let first = snapshot(&e);
    assert_eq!(first["queue_runner"]["pid"], runner.id());
    let version = || {
        store
            .conn()
            .query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    let mut poll = waiter(&e, token(&first), "30s");
    std::thread::sleep(Duration::from_millis(350));
    poll.assert_waiting();
    let changed = data(poll.finish(Duration::from_secs(4)));
    assert_ne!(token(&changed), token(&first));
    assert!(changed["queue_runner"].is_null(), "{changed:#}");
    assert_eq!(version(), before, "expiry must not require a DB write");
    runner.assert_waiting();
}
