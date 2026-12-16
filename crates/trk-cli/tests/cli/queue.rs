use super::*;
use std::time::{Duration, Instant};

const QUEUE_COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
const QUEUE_CLEANUP_TIMEOUT: Duration = Duration::from_secs(2);

/// File-backed capture cannot block on EOF held open by an escaped descendant.
/// Every command owns a process group, killed and reaped even during unwinding.
struct QueueCommand(std::process::Child);

impl Drop for QueueCommand {
    fn drop(&mut self) {
        // SAFETY: this group belongs to a test subprocess, never the test runner.
        unsafe { libc::kill(-(self.0.id() as libc::pid_t), libc::SIGKILL) };
        let _ = self.0.kill();
        let deadline = Instant::now() + Duration::from_secs(1);
        while matches!(self.0.try_wait(), Ok(None)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn queue_output(
    command: &mut StdCommand,
    timeout: Duration,
) -> std::io::Result<std::process::Output> {
    let stdout = tempfile::NamedTempFile::new()?;
    let stderr = tempfile::NamedTempFile::new()?;
    let mut child = QueueCommand(
        command
            .stdin(Stdio::null())
            .stdout(stdout.reopen()?)
            .stderr(stderr.reopen()?)
            .process_group(0)
            .spawn()?,
    );
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.0.try_wait()? {
            break Some(status);
        }
        if Instant::now() >= deadline {
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    // Kill before reading diagnostics, including descendants retaining capture
    // descriptors. No reader thread or wait_with_output can outlive the deadline.
    let pid = child.0.id();
    drop(child);
    let stdout = std::fs::read(stdout.path())?;
    let stderr = std::fs::read(stderr.path())?;
    match status {
        Some(status) => Ok(std::process::Output {
            status,
            stdout,
            stderr,
        }),
        None => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!(
                "{command:?} (pid {pid}) timed out after {timeout:?}; stdout={}; stderr={}",
                String::from_utf8_lossy(&stdout),
                String::from_utf8_lossy(&stderr),
            ),
        )),
    }
}

fn queue_ok(e: &Env, args: &[&str]) -> Value {
    let output = queue_output(e.std_cmd().arg("--json").args(args), QUEUE_COMMAND_TIMEOUT)
        .unwrap_or_else(|error| {
            panic!(
                "{error}; queue.log={}",
                std::fs::read_to_string(e.trk_dir().join("queue.log")).unwrap_or_default()
            )
        });
    assert!(
        output.status.success(),
        "{args:?}: {}; stdout={}; stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["ok"], true, "{args:?}: {envelope:#}");
    envelope["data"].clone()
}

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
            "supervisor": null,
            "last_failure": null,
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
            "supervisor": null,
            "last_failure": null,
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
    assert_eq!(waiting["kind"], "gated");
    assert_eq!(waiting["reason"], "testing");
    assert_eq!(waiting["next_run_at"], "2026-11-20T10:00:00Z");
    assert_eq!(waiting["result"], Value::Null);
    assert!(waiting.get("check").is_none());
    let waiting = &issues.iter().find(|i| i["id"] == human).unwrap()["waiting"];
    assert_eq!(waiting["kind"], "manual");
    assert!(waiting.get("condition").is_none());
    assert_eq!(waiting["pending_work"], "choose a store");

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
    assert_eq!(
        issue["waiting"]["result"]["evidence"]["observation"]["outcome"],
        "pending"
    );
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
    assert_eq!(e.ok(&["show", &id])["waiting"]["kind"], "gated");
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
        envelope["error"]["message"]
            .as_str()
            .unwrap()
            .contains("check")
    );
}

/// Detached runners have no Child handle. Discover registrations even when
/// start panics before returning its JSON, and stop descendants before the
/// temporary repository disappears.
struct DetachedQueue<'a> {
    env: &'a Env,
    pids: std::sync::Mutex<Vec<i64>>,
}

impl<'a> DetachedQueue<'a> {
    fn new(env: &'a Env) -> Self {
        Self {
            env,
            pids: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn start(&self, args: &[&str]) -> Value {
        let result = queue_ok(self.env, args);
        let mut pids = self.pids.lock().unwrap();
        if let Some(pid) = result["supervisor_pid"].as_i64() {
            pids.push(pid);
        }
        pids.push(result["pid"].as_i64().unwrap());
        result
    }
}

impl Drop for DetachedQueue<'_> {
    fn drop(&mut self) {
        // Stop intent before emergency signals so a supervisor cannot replace
        // a runner while the temporary project is being removed.
        if let Ok(output) = queue_output(
            self.env.std_cmd().args(["--json", "queue", "status"]),
            QUEUE_CLEANUP_TIMEOUT,
        ) && let Ok(envelope) = serde_json::from_slice::<Value>(&output.stdout)
            && let Some(pid) = envelope["data"]["supervisor"]["pid"].as_i64()
        {
            self.pids
                .get_mut()
                .unwrap_or_else(|error| error.into_inner())
                .push(pid);
        }
        let _ = queue_output(
            self.env.std_cmd().args(["--json", "queue", "stop"]),
            QUEUE_CLEANUP_TIMEOUT,
        );
        let mut pids = std::mem::take(
            self.pids
                .get_mut()
                .unwrap_or_else(|error| error.into_inner()),
        );
        if let Ok(store) = trk_core::Store::open_read_only(
            &self.env.trk_dir().join("trk.db"),
            trk_core::StoreOpts::default(),
        ) {
            // Raw registrations also cover a start killed before publishing JSON,
            // stale heartbeats, or a failed status command. Never probe via ps here.
            let _ = store.conn().busy_timeout(Duration::from_millis(100));
            if let Ok(mut statement) = store.conn().prepare(
                "SELECT pid FROM check_watch WHERE host = ?1
                 UNION SELECT json_extract(supervisor, '$.pid') FROM queue_supervisor
                 WHERE json_extract(supervisor, '$.host') = ?1",
            ) && let Ok(rows) = statement.query_map([local_host()], |row| row.get::<_, i64>(0))
            {
                pids.extend(rows.flatten());
            }
        }
        pids.sort_unstable();
        pids.dedup();
        // Freeze every known parent before enumerating descendants; a supervisor
        // must not replace a runner while cleanup discovers its process group.
        for &pid in &pids {
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGSTOP) };
        }
        if let Ok(output) = queue_output(
            StdCommand::new("ps").args(["-ax", "-o", "pid=,ppid=,pgid="]),
            QUEUE_CLEANUP_TIMEOUT,
        ) {
            let processes: Vec<_> = String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| {
                    let mut columns = line.split_whitespace();
                    Some((
                        columns.next()?.parse::<i64>().ok()?,
                        columns.next()?.parse::<i64>().ok()?,
                        columns.next()?.parse::<i64>().ok()?,
                    ))
                })
                .collect();
            let mut index = 0;
            while index < pids.len() {
                let parent = pids[index];
                for &(pid, ppid, group) in &processes {
                    if ppid == parent && !pids.contains(&pid) {
                        unsafe {
                            libc::kill(pid as libc::pid_t, libc::SIGSTOP);
                            libc::kill(-(group as libc::pid_t), libc::SIGKILL);
                        }
                        pids.push(pid);
                    }
                }
                index += 1;
            }
        }
        for pid in pids {
            unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
        }
    }
}

fn queue_enabled(e: &Env, enabled: bool) {
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            c.set_queue_enabled(enabled)
        })
        .unwrap();
}

fn queue_state(e: &Env, expected: &str) -> Value {
    let mut state = Value::Null;
    check_wait_until("the expected queue lifecycle state", || {
        state = e.ok(&["queue", "status"]);
        state["status"] == expected
            && (expected != "restarting" || state["last_failure"]["next_retry_at"].is_string())
    });
    state
}

fn manual_queue(e: &Env) -> CheckRunner {
    let mut command = StdCommand::new(assert_cmd::cargo::cargo_bin("trk"));
    command
        .args(["queue", "run", "--all", "--no-gc", "--watch", "1h"])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    CheckRunner::spawn_command(e, command)
}

#[test]
fn dashboard_revival_preserves_intent_and_requires_explicit_opt_in() {
    let e = Env::new();
    let _cleanup = DetachedQueue::new(&e);
    let stopped = e.ok(&["dashboard", "--revive-queue"])["queue"].clone();
    assert_eq!(stopped["enabled"], false);
    assert_eq!(stopped["runner"], Value::Null);
    assert_eq!(stopped["supervisor"], Value::Null);

    queue_enabled(&e, true);
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    let stale = (jiff::Timestamp::now() - jiff::SignedDuration::from_hours(1)).to_string();
    store
        .write("human:alice@example.com", false, |c| {
            c.set_queue_supervisor(Some(&trk_core::queue::QueueSupervisor {
                pid: 42,
                host: "remote.invalid".to_owned(),
                started_at: stale.clone(),
                heartbeat_at: stale.clone(),
            }))
        })
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO check_watch (pid, host, started_at, heartbeat_at) VALUES (42, 'remote.invalid', ?1, ?1)",
            [&stale],
        )
        .unwrap();
    drop(store);
    let down = e.ok(&["dashboard"])["queue"].clone();
    assert_eq!(down["status"], "down");
    let id = e.waiting("recover after reboot", "touch \"$TRK_REPO/revived\"");
    let revived = e.ok(&["dashboard", "--revive-queue"])["queue"].clone();
    assert_eq!(revived["enabled"], true);
    assert!(revived["supervisor"]["pid"].is_i64());
    assert!(revived["runner"]["pid"].is_i64());
    assert_eq!(revived["set_by"], down["set_by"]);
    assert_eq!(revived["set_at"], down["set_at"]);
    check_wait_until("the revived runner to execute a waiting condition", || {
        e.ok(&["show", &id])["state"] == "open"
    });
    assert!(e.repo().join("revived").is_file());

    let again = e.ok(&["dashboard", "--revive-queue"])["queue"].clone();
    assert_eq!(again["supervisor"]["pid"], revived["supervisor"]["pid"]);
    assert_eq!(again["runner"]["pid"], revived["runner"]["pid"]);
    e.ok(&["queue", "stop"]);
    let stopped = e.ok(&["dashboard", "--revive-queue"])["queue"].clone();
    assert_eq!(stopped["enabled"], false);
    assert_eq!(stopped["runner"], Value::Null);
    assert_eq!(stopped["supervisor"], Value::Null);
}

#[test]
fn dashboard_concurrent_revivals_share_one_supervisor_and_runner() {
    let e = Env::new();
    let _cleanup = DetachedQueue::new(&e);
    queue_enabled(&e, true);
    let barrier = std::sync::Barrier::new(6);
    let results = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..6)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    queue_ok(&e, &["dashboard", "--revive-queue"])["queue"].clone()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });
    let first = &results[0];
    assert!(first["runner"]["pid"].is_i64());
    assert!(first["supervisor"]["pid"].is_i64());
    for result in &results {
        assert_eq!(result["runner"]["pid"], first["runner"]["pid"]);
        assert_eq!(result["supervisor"]["pid"], first["supervisor"]["pid"]);
    }
    let store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    let count: i64 = store
        .conn()
        .query_row("SELECT count(*) FROM check_watch", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1);
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                barrier.wait();
                queue_ok(&e, &["dashboard", "--revive-queue"]);
            });
        }
        barrier.wait();
        queue_ok(&e, &["queue", "stop"]);
    });
    let stopped = e.ok(&["queue", "status"]);
    assert_eq!(stopped["enabled"], false);
    assert_eq!(stopped["runner"], Value::Null);
    assert_eq!(stopped["supervisor"], Value::Null);
}

#[test]
fn dashboard_revival_rejects_nonhumans_and_invalid_options_without_starting() {
    let e = Env::new();
    let _cleanup = DetachedQueue::new(&e);
    e.set_config(
        "email = \"alice@example.com\"",
        "# no configured human identity",
    );
    for enabled in [false, true] {
        queue_enabled(&e, enabled);
        for actor in [Some("agent:omp:queue-controller"), None] {
            let mut command = e.cmd();
            if let Some(actor) = actor {
                command.env("TRK_ACTOR", actor);
            } else {
                command.env_remove("TRK_ACTOR");
            }
            let output = command
                .args(["--json", "dashboard", "--revive-queue"])
                .output()
                .unwrap();
            assert!(!output.status.success(), "{actor:?}: {output:?}");
            let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(envelope["ok"], false);
            assert_eq!(
                envelope["error"]["code"],
                if actor.is_some() {
                    "not_permitted"
                } else {
                    "bad_args"
                }
            );
            assert_eq!(e.ok(&["queue", "status"])["enabled"], enabled);
            assert_eq!(e.ok(&["queue", "status"])["supervisor"], Value::Null);
        }
    }
    let (_, envelope) = e.run(&[
        "dashboard",
        "--revive-queue",
        "--wait-change",
        "",
        "--timeout",
        "invalid",
    ]);
    assert_eq!(envelope["ok"], false);
    assert_eq!(e.ok(&["queue", "status"])["status"], "down");
    let revived = e.ok(&[
        "dashboard",
        "--revive-queue",
        "--wait-change",
        "",
        "--timeout",
        "0s",
    ]);
    assert!(revived["queue"]["supervisor"]["pid"].is_i64());
}

#[test]
fn dashboard_revival_leaves_local_and_remote_live_processes_alone() {
    let e = Env::new();
    let _cleanup = DetachedQueue::new(&e);
    let mut manual = manual_queue(&e);
    queue_state(&e, "unmanaged");
    queue_enabled(&e, true);
    let revived = e.ok(&["dashboard", "--revive-queue"])["queue"].clone();
    assert_eq!(revived["runner"]["pid"], manual.child.id());
    assert_eq!(revived["supervisor"], Value::Null);
    assert_eq!(revived["runner"]["pause_seconds"], 3600);
    e.ok(&["queue", "stop"]);
    manual.wait();

    queue_enabled(&e, true);
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    let now = jiff::Timestamp::now().to_string();
    let remote = trk_core::queue::QueueSupervisor {
        pid: 42,
        host: "remote.invalid".to_owned(),
        started_at: now.clone(),
        heartbeat_at: now.clone(),
    };
    store
        .write("human:alice@example.com", false, |c| {
            c.set_queue_supervisor(Some(&remote))
        })
        .unwrap();
    let revived = e.ok(&["dashboard", "--revive-queue"])["queue"].clone();
    assert_eq!(
        revived["supervisor"],
        serde_json::to_value(&remote).unwrap()
    );
    assert_eq!(revived["runner"], Value::Null);
    store
        .write("human:alice@example.com", false, |c| {
            c.set_queue_supervisor(None)
        })
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO check_watch (pid, host, started_at, heartbeat_at) VALUES (42, 'remote.invalid', ?1, ?1)",
            [&now],
        )
        .unwrap();
    let revived = e.ok(&["dashboard", "--revive-queue"])["queue"].clone();
    assert_eq!(revived["runner"]["host"], "remote.invalid");
    assert_eq!(revived["runner"]["pid"], 42);
    assert_eq!(revived["supervisor"], Value::Null);
}

#[test]
fn lifecycle_detached_start_registers_session_null_stdin_and_append_log() {
    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    let log = e.trk_dir().join("queue.log");
    std::fs::write(&log, "existing log\n").unwrap();
    let log = log.canonicalize().unwrap();
    let excludes = e.repo().join(".git/info/exclude");
    let before = std::fs::read(&excludes).unwrap_or_default();
    let started = cleanup.start(&["queue", "start", "--pause", "1s", "--no-gc"]);
    let pid = started["pid"].as_i64().unwrap();
    let supervisor = started["supervisor_pid"].as_i64().unwrap();
    assert_ne!(supervisor, pid);
    assert_eq!(started["host"], local_host());
    assert_eq!(started["enabled"], true);
    assert_eq!(started["adopted"], false);
    assert_eq!(started["log_path"], log.to_str().unwrap());
    // setsid makes the runner both a session leader and process-group leader.
    assert_eq!(
        unsafe { libc::getsid(pid as libc::pid_t) },
        pid as libc::pid_t
    );
    assert_eq!(
        unsafe { libc::getpgid(pid as libc::pid_t) },
        pid as libc::pid_t
    );
    let state = queue_state(&e, "running");
    assert_eq!(state["runner"]["pid"], pid);
    assert_eq!(state["supervisor"]["pid"], supervisor);
    assert_eq!(state["supervisor"]["host"], local_host());
    assert_eq!(state["runner"]["host"], local_host());
    assert_eq!(state["runner"]["pause_seconds"], 1);
    assert_eq!(state["set_by"], "human:alice@example.com");
    assert_eq!(state["log_path"], started["log_path"]);
    assert_eq!(state["last_failure"], Value::Null);
    for field in ["started_at", "heartbeat_at"] {
        state["runner"][field]
            .as_str()
            .unwrap()
            .parse::<jiff::Timestamp>()
            .unwrap();
    }
    let descriptors = StdCommand::new("lsof")
        .args(["-a", "-p", &pid.to_string(), "-d", "0,1,2", "-Ffn"])
        .output()
        .unwrap();
    assert!(descriptors.status.success());
    let descriptors = String::from_utf8(descriptors.stdout).unwrap();
    assert!(descriptors.contains("f0\nn/dev/null"), "{descriptors}");
    assert_eq!(
        descriptors
            .matches(&format!("n{}\n", log.display()))
            .count(),
        2,
        "{descriptors}"
    );
    assert!(
        std::fs::read_to_string(&log)
            .unwrap()
            .starts_with("existing log\n")
    );
    assert_eq!(std::fs::read(excludes).unwrap_or_default(), before);
    assert_eq!(e.ok(&["queue", "stop"])["stopped"], true);
    let stopped = queue_state(&e, "stopped");
    assert_eq!(stopped["runner"], Value::Null);
    assert_eq!(stopped["supervisor"], Value::Null);
    assert_eq!(stopped["last_failure"], Value::Null);
    check_wait_until("the stopped supervisor to exit", || {
        !check_group_alive(supervisor)
    });
}

#[test]
fn lifecycle_idle_heartbeats_write_twice_per_five_seconds_excluding_startup() {
    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    let store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    store
        .conn()
        .execute_batch(
            "CREATE TABLE heartbeat_writes (source TEXT, at TEXT);
             CREATE TRIGGER supervisor_heartbeat AFTER UPDATE OF supervisor ON queue_supervisor
             WHEN NEW.supervisor IS NOT NULL BEGIN
               INSERT INTO heartbeat_writes VALUES
                 ('supervisor', json_extract(NEW.supervisor, '$.heartbeat_at'));
             END;
             CREATE TRIGGER watcher_registration AFTER INSERT ON check_watch BEGIN
               INSERT INTO heartbeat_writes VALUES ('runner', NEW.heartbeat_at);
             END;
             CREATE TRIGGER watcher_heartbeat AFTER UPDATE OF heartbeat_at ON check_watch BEGIN
               INSERT INTO heartbeat_writes VALUES ('runner', NEW.heartbeat_at);
             END;",
        )
        .unwrap();
    let writes = |source: &str| -> Vec<jiff::Timestamp> {
        store
            .conn()
            .prepare("SELECT at FROM heartbeat_writes WHERE source = ?1 ORDER BY rowid")
            .unwrap()
            .query_map([source], |row| row.get::<_, String>(0))
            .unwrap()
            .map(|row| row.unwrap().parse().unwrap())
            .collect()
    };
    cleanup.start(&["queue", "start", "--pause", "1h", "--no-gc"]);
    let initial = queue_state(&e, "running");
    for source in ["supervisor", "runner"] {
        assert_eq!(writes(source).len(), 1, "{source} registers immediately");
    }
    std::thread::sleep(std::time::Duration::from_secs(2));
    let between = e.ok(&["queue", "status"]);
    assert_eq!(between["status"], "running");
    for source in ["supervisor", "runner"] {
        assert_eq!(between[source]["pid"], initial[source]["pid"]);
        assert_eq!(
            between[source]["heartbeat_at"],
            initial[source]["heartbeat_at"]
        );
        assert_eq!(
            writes(source).len(),
            1,
            "{source} must not write each second"
        );
    }
    check_wait_until("one periodic heartbeat from each process", || {
        writes("supervisor").len() >= 2 && writes("runner").len() >= 2
    });
    let mut per_minute = 0.0;
    for source in ["supervisor", "runner"] {
        let beats = writes(source);
        assert_eq!(beats.len(), 2, "only one periodic {source} write");
        let seconds = beats[1].duration_since(beats[0]).as_secs_f64();
        assert!((5.0..8.0).contains(&seconds), "{source}: {seconds}s");
        per_minute += 60.0 / seconds;
    }
    eprintln!("periodic heartbeat writes/minute, excluding startup: {per_minute:.1}");
    assert_eq!(e.ok(&["queue", "status"])["status"], "running");
}

#[test]
fn lifecycle_status_keeps_heartbeats_live_until_the_thirty_second_expiry() {
    let e = Env::new();
    queue_enabled(&e, true);
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    let pid = i64::from(std::process::id());
    let host = local_host();
    let started_at = jiff::Timestamp::now().to_string();
    store
        .write("human:alice@example.com", false, |c| {
            c.check_watch_register(pid, Some(&host))
        })
        .unwrap();
    for (age, live) in [(6, true), (29, true), (31, false)] {
        let heartbeat = (jiff::Timestamp::now() - jiff::SignedDuration::from_secs(age)).to_string();
        store
            .write("human:alice@example.com", false, |c| {
                c.set_queue_supervisor(Some(&trk_core::queue::QueueSupervisor {
                    pid,
                    host: host.clone(),
                    started_at: started_at.clone(),
                    heartbeat_at: heartbeat.clone(),
                }))
            })
            .unwrap();
        store
            .conn()
            .execute("UPDATE check_watch SET heartbeat_at = ?1", [&heartbeat])
            .unwrap();
        let state = e.ok(&["queue", "status"]);
        assert_eq!(state["status"], if live { "running" } else { "down" });
        for source in ["supervisor", "runner"] {
            assert_eq!(state[source].is_object(), live, "{source} at age {age}");
        }
    }
}

#[test]
fn lifecycle_start_is_idempotent_and_adopts_a_manual_watcher() {
    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    let first = cleanup.start(&["queue", "start", "--no-gc"]);
    let second = cleanup.start(&["queue", "start", "--no-gc"]);
    assert_eq!(second["pid"], first["pid"]);
    assert_eq!(second["adopted"], true);
    assert_eq!(queue_state(&e, "running")["runner"]["pause_seconds"], 30);
    e.ok(&["queue", "stop"]);
    queue_state(&e, "stopped");

    let mut manual = manual_queue(&e);
    let unmanaged = queue_state(&e, "unmanaged");
    assert_eq!(unmanaged["runner"]["pid"], manual.child.id());
    let adopted = cleanup.start(&["queue", "start", "--pause", "1s", "--no-gc"]);
    assert_eq!(adopted["pid"], manual.child.id());
    assert_eq!(adopted["adopted"], true);
    assert_eq!(adopted["supervisor_pid"], Value::Null);
    assert_eq!(queue_state(&e, "running")["supervisor"], Value::Null);
    assert_eq!(queue_state(&e, "running")["runner"]["pause_seconds"], 3600);
    e.ok(&["queue", "stop"]);
    manual.wait();
    queue_state(&e, "stopped");
}

#[test]
fn lifecycle_concurrent_starts_register_exactly_one_runner() {
    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    let barrier = std::sync::Barrier::new(6);
    let results = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..6)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    cleanup.start(&["queue", "start", "--pause", "1s", "--no-gc"])
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });
    let pid = results[0]["pid"].as_i64().unwrap();
    assert!(results.iter().all(|result| result["pid"] == pid));
    assert_eq!(
        results
            .iter()
            .filter(|result| result["adopted"] == false)
            .count(),
        1
    );
    let store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    let count: i64 = store
        .conn()
        .query_row("SELECT count(*) FROM check_watch", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1);
    queue_ok(&e, &["queue", "stop"]);
}

#[test]
fn lifecycle_command_timeout_kills_group_and_retains_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let started = Instant::now();
    let error = queue_output(
        StdCommand::new("sh").args([
            "-c",
            "echo $$ > \"$1\"; echo startup-output; echo startup-error >&2; \
             trap '' TERM; sleep 30 & wait",
            "sh",
            pid_file.to_str().unwrap(),
        ]),
        Duration::from_millis(200),
    )
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    let message = error.to_string();
    assert!(message.contains("startup-output"), "{message}");
    assert!(message.contains("startup-error"), "{message}");
    let pid: i64 = std::fs::read_to_string(pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(message.contains(&format!("pid {pid}")), "{message}");
    assert!(!check_group_alive(pid));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn lifecycle_command_capture_does_not_wait_for_descendant_eof() {
    let started = Instant::now();
    let output = queue_output(
        StdCommand::new("sh").args(["-c", "sleep 30 & echo captured; echo failed >&2; exit 7"]),
        Duration::from_secs(1),
    )
    .unwrap();
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(output.stdout, b"captured\n");
    assert_eq!(output.stderr, b"failed\n");
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn lifecycle_supervisor_retains_lock_until_exit() {
    use rustix::fs::{FlockOperation, flock};

    let e = Env::new();
    let _cleanup = DetachedQueue::new(&e);
    queue_ok(&e, &["queue", "start", "--pause", "1s", "--no-gc"]);
    let lock = std::fs::File::open(e.trk_dir().join("queue-supervisor.lock")).unwrap();
    assert_eq!(
        flock(&lock, FlockOperation::NonBlockingLockExclusive),
        Err(rustix::io::Errno::WOULDBLOCK)
    );
    let (code, envelope) = e.run(&["queue", "supervise"]);
    assert_ne!(code, 0, "{envelope:#}");
    assert_eq!(envelope["ok"], false);
    queue_ok(&e, &["queue", "stop"]);
    check_wait_until("supervisor lock release", || {
        flock(&lock, FlockOperation::NonBlockingLockExclusive).is_ok()
    });
}

#[test]
fn lifecycle_blocked_concurrent_starts_and_cleanup_are_bounded() {
    use std::os::fd::AsRawFd;

    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    // Intentionally discard the start response: cleanup must discover both
    // registrations even if a start never returned JSON to its caller.
    queue_ok(&e, &["queue", "start", "--pause", "1s", "--no-gc"]);
    let state = queue_ok(&e, &["queue", "status"]);
    let pid = state["runner"]["pid"].as_i64().unwrap();
    let supervisor = state["supervisor"]["pid"].as_i64().unwrap();
    let lock = std::fs::File::options()
        .write(true)
        .open(e.trk_dir().join("queue-control.lock"))
        .unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    let barrier = std::sync::Barrier::new(6);
    let started = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                barrier.wait();
                let error = queue_output(
                    e.std_cmd().args(["--json", "queue", "start", "--no-gc"]),
                    Duration::from_millis(200),
                )
                .unwrap_err();
                assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
            });
        }
    });
    assert!(started.elapsed() < Duration::from_secs(2));
    let started = Instant::now();
    // The stop command also blocks behind this lock. Unwinding must reach the
    // emergency kill path, not wait forever or panic a second time in Drop.
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _cleanup = cleanup;
        panic!("exercise queue cleanup during unwinding");
    }));
    assert!(unwound.is_err());
    assert!(started.elapsed() < Duration::from_secs(5));
    check_wait_until("the emergency queue cleanup", || {
        !check_group_alive(pid) && !check_group_alive(supervisor)
    });
    drop(lock);
}

#[test]
fn lifecycle_stop_interrupts_condition_without_publishing_partial_outcome() {
    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    let id = e.waiting(
        "interrupt detached condition",
        "echo $$ > \"$TRK_REPO/check-shell\"; \
         while :; do sleep 0.02; done; touch \"$TRK_REPO/must-not-complete\"",
    );
    let before = e.ok(&["show", &id]);
    cleanup.start(&["queue", "start", "--pause", "1s", "--no-gc"]);
    let mut pgid = None;
    check_wait_until("the detached condition to start", || {
        pgid = std::fs::read_to_string(e.repo().join("check-shell"))
            .ok()
            .and_then(|value| value.trim().parse::<i64>().ok());
        pgid.is_some()
    });
    let working = queue_state(&e, "working");
    assert_eq!(working["runner"]["current_issue_id"], id);
    let stopped = e.ok(&["queue", "stop"]);
    assert_eq!(stopped["enabled"], false);
    assert_eq!(stopped["stopped"], true);
    queue_state(&e, "stopped");
    check_wait_until("the interrupted condition group to die", || {
        !check_group_alive(pgid.unwrap())
    });
    let after = e.ok(&["show", &id]);
    assert_eq!(after["state"], "waiting");
    for field in [
        "last_exit",
        "last_run_at",
        "last_duration_ms",
        "next_run_at",
    ] {
        assert_eq!(after["waiting"][field], before["waiting"][field], "{field}");
    }
    assert!(!e.repo().join("must-not-complete").exists());
    assert_eq!(e.ok(&["queue", "list"])["lock"], Value::Null);
    assert_eq!(e.ok(&["queue", "stop"])["stopped"], true);
}

#[test]
fn lifecycle_status_distinguishes_stopped_down_and_all_actor_reads() {
    let e = Env::new();
    assert_eq!(e.ok(&["queue", "status"])["status"], "stopped");
    queue_enabled(&e, true);
    let down = queue_state(&e, "down");
    assert_eq!(down["runner"], Value::Null);
    assert_eq!(down["enabled"], true);
    for actor in [Some("agent:omp:reader"), None] {
        let mut command = e.cmd();
        if let Some(actor) = actor {
            command.env("TRK_ACTOR", actor);
        } else {
            command.env_remove("TRK_ACTOR");
        }
        let output = command
            .args(["--json", "queue", "status"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(envelope["data"], down);
    }
    e.ok(&["queue", "stop"]);
    assert_eq!(queue_state(&e, "stopped")["enabled"], false);
}

#[test]
fn lifecycle_flag_off_finishes_current_condition_then_exits_at_boundary() {
    for manual in [false, true] {
        let e = Env::new();
        let cleanup = DetachedQueue::new(&e);
        let id = e.waiting(
            "finish before disabling",
            "echo $$ > \"$TRK_REPO/check-shell\"; \
             while [ ! -f \"$TRK_REPO/release\" ]; do sleep 0.02; done; exit 75",
        );
        queue_enabled(&e, true);
        let mut watcher = manual.then(|| manual_queue(&e));
        if !manual {
            cleanup.start(&["queue", "start", "--pause", "1h", "--no-gc"]);
        }
        queue_state(&e, "working");
        e.waiting("must remain queued", "touch \"$TRK_REPO/must-not-run\"");
        queue_enabled(&e, false);
        assert_eq!(queue_state(&e, "working")["enabled"], false);
        std::fs::write(e.repo().join("release"), "").unwrap();
        queue_state(&e, "stopped");
        if let Some(watcher) = watcher.as_mut() {
            assert!(watcher.wait().success());
        }
        assert_eq!(
            e.ok(&["show", &id])["waiting"]["result"]["evidence"]["observation"]["outcome"],
            "pending"
        );
        assert!(!e.repo().join("must-not-run").exists());
    }
}

#[test]
fn lifecycle_unmanaged_manual_watcher_only_obeys_flag_after_observing_enabled() {
    let e = Env::new();
    let mut watcher = manual_queue(&e);
    let initial = queue_state(&e, "unmanaged");
    // Observe a later heartbeat: initially-disabled watches remain usable.
    check_wait_until("the unmanaged watcher to remain alive", || {
        queue_state(&e, "unmanaged")["runner"]["heartbeat_at"] != initial["runner"]["heartbeat_at"]
    });
    queue_enabled(&e, true);
    let enabled = queue_state(&e, "running");
    check_wait_until("the watcher to observe enabled intent", || {
        queue_state(&e, "running")["runner"]["heartbeat_at"] != enabled["runner"]["heartbeat_at"]
    });
    queue_enabled(&e, false);
    assert!(watcher.wait().success());
    queue_state(&e, "stopped");
}

#[test]
fn lifecycle_remote_stop_clears_intent_without_signalling_remote_pid() {
    let e = Env::new();
    let mut innocent = CheckRunner::spawn_command(&e, {
        let mut command = StdCommand::new("sleep");
        command.arg("60");
        command
    });
    queue_enabled(&e, true);
    let store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    let now = jiff::Timestamp::now().to_string();
    store
        .conn()
        .execute(
            "INSERT INTO check_watch (pid, host, started_at, heartbeat_at) VALUES (?1, ?2, ?3, ?3)",
            (innocent.child.id(), "remote.invalid", &now),
        )
        .unwrap();
    let remote = queue_state(&e, "running");
    assert_eq!(remote["runner"]["host"], "remote.invalid");
    let stopped = e.ok(&["queue", "stop"]);
    assert_eq!(stopped["enabled"], false);
    assert_eq!(stopped["stopped"], false);
    assert!(stopped["remote"].as_array().is_some_and(|rows| {
        rows.iter()
            .any(|row| row["host"] == "remote.invalid" && row["pid"] == innocent.child.id())
    }));
    assert!(innocent.child.try_wait().unwrap().is_none());
    assert_eq!(queue_state(&e, "unmanaged")["runner"], remote["runner"]);
}

#[test]
fn lifecycle_start_and_stop_require_human_without_mutating_intent() {
    let e = Env::new();
    let _cleanup = DetachedQueue::new(&e);
    for args in [
        &["start"][..],
        &["stop"],
        &["supervise"],
        &["run", "--watch", "1s"],
    ] {
        let output = e
            .cmd()
            .env("TRK_ACTOR", "agent:omp:queue-controller")
            .args(["--json", "queue"])
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(envelope["error"]["code"], "not_permitted");
        assert_eq!(e.ok(&["queue", "status"])["enabled"], false);
        assert_eq!(e.ok(&["queue", "status"])["runner"], Value::Null);
    }
}

#[test]
fn lifecycle_log_tails_requested_lines_and_follows_appends() {
    let e = Env::new();
    let log = e.trk_dir().join("queue.log");
    let contents: String = (0..25).map(|line| format!("line-{line}\n")).collect();
    std::fs::write(&log, contents).unwrap();
    for (args, first) in [
        (vec!["queue", "log"], 5),
        (vec!["queue", "log", "-n", "2"], 23),
        (vec!["queue", "log", "--lines", "0"], 25),
    ] {
        let output = e.cmd().args(args).output().unwrap();
        assert!(output.status.success());
        let expected: String = (first..25).map(|line| format!("line-{line}\n")).collect();
        assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
    }
    let output_path = e.repo().join("follow-output");
    let mut command = StdCommand::new(assert_cmd::cargo::cargo_bin("trk"));
    command
        .args(["queue", "log", "--follow", "--lines", "1"])
        .stdout(std::fs::File::create(&output_path).unwrap())
        .stderr(Stdio::null());
    let mut follower = CheckRunner::spawn_command(&e, command);
    check_wait_until("the log follower to print its initial tail", || {
        std::fs::read_to_string(&output_path).is_ok_and(|s| s == "line-24\n")
    });
    let mut file = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
    writeln!(file, "appended-after-follow").unwrap();
    check_wait_until("the log follower to print appended bytes", || {
        std::fs::read_to_string(&output_path).is_ok_and(|s| s == "line-24\nappended-after-follow\n")
    });
    assert!(follower.child.try_wait().unwrap().is_none());
}

#[test]
fn lifecycle_log_is_bounded_at_start_and_pass_boundaries_without_replacing_inode() {
    use std::os::unix::fs::MetadataExt;

    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    let log = e.trk_dir().join("queue.log");
    std::fs::write(&log, vec![b'x'; 1024 * 1024 + 1]).unwrap();
    let inode = std::fs::metadata(&log).unwrap().ino();
    cleanup.start(&["queue", "start", "--pause", "1s", "--no-gc"]);
    queue_state(&e, "running");
    check_wait_until("startup to bound the existing log", || {
        std::fs::metadata(&log).unwrap().len() <= 1024 * 1024
    });
    let mut file = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
    file.write_all(&vec![b'y'; 1024 * 1024 + 1]).unwrap();
    check_wait_until("the next watch boundary to bound the log", || {
        std::fs::metadata(&log).unwrap().len() <= 1024 * 1024
    });
    assert_eq!(std::fs::metadata(&log).unwrap().ino(), inode);
    writeln!(file, "same-open-file-after-truncate").unwrap();
    assert!(
        std::fs::read_to_string(&log)
            .unwrap()
            .contains("same-open-file-after-truncate")
    );
    e.ok(&["queue", "stop"]);
}

#[test]
fn lifecycle_detached_restart_preserves_pid_registration_and_open_log() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    let binary = e.dir.path().join("detached-trk");
    let next = e.dir.path().join("next-trk");
    let replacement = e.dir.path().join("replacement");
    let cargo = assert_cmd::cargo::cargo_bin("trk");
    std::fs::copy(&cargo, &binary).unwrap();
    std::fs::copy(&cargo, &next).unwrap();
    let output = StdCommand::new(&binary)
        .current_dir(e.repo())
        .env("HOME", e.dir.path().join("home"))
        .env("TRK_USER_DIR", e.user_dir())
        .env("TRK_HOME", e.trk_dir())
        .env("TRK_ACTOR", "human:alice@example.com")
        .env("TRK_NOW", "2026-11-20T10:00:00Z")
        .env_remove("TRK_FORMAT")
        .env_remove("TRK_DIR")
        .args(["--json", "queue", "start", "--pause", "1h", "--no-gc"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["ok"], true);
    let pid = envelope["data"]["pid"].as_i64().unwrap();
    cleanup.pids.lock().unwrap().push(pid);
    cleanup
        .pids
        .lock()
        .unwrap()
        .push(envelope["data"]["supervisor_pid"].as_i64().unwrap());
    let before = queue_state(&e, "running");
    let log = e.trk_dir().join("queue.log");
    let inode = std::fs::metadata(&log).unwrap().ino();
    std::fs::write(
        &replacement,
        format!(
            "#!/bin/sh\n\
             set -eu\n\
             echo detached-restart-stdout\n\
             echo detached-restart-stderr >&2\n\
             if read -r input; then exit 99; fi\n\
             echo $$ > detached-restart-pid\n\
             mv '{next}' '{binary}'\n\
             exec '{binary}' \"$@\"\n",
            next = next.display(),
            binary = binary.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&replacement, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::rename(&replacement, &binary).unwrap();
    check_wait_until("the detached idle watcher to exec its replacement", || {
        std::fs::read_to_string(e.trk_dir().join("detached-restart-pid"))
            .is_ok_and(|text| text.trim() == pid.to_string())
    });
    let mut after = Value::Null;
    check_wait_until(
        "the restarted watcher to register its preserved identity",
        || {
            after = e.ok(&["queue", "status"]);
            after["runner"]["pid"] == pid
                && after["runner"]["heartbeat_at"] != before["runner"]["heartbeat_at"]
        },
    );
    assert_eq!(
        after["runner"]["started_at"],
        before["runner"]["started_at"]
    );
    assert_eq!(after["runner"]["pause_seconds"], 3600);
    assert_eq!(after["enabled"], true);
    assert_eq!(std::fs::metadata(&log).unwrap().ino(), inode);
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("detached-restart-stdout"), "{text}");
    assert!(text.contains("detached-restart-stderr"), "{text}");
    assert_eq!(e.ok(&["queue", "stop"])["stopped"], true);
    queue_state(&e, "stopped");
}

#[test]
fn lifecycle_status_retains_fatal_runner_failure() {
    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    e.waiting(
        "fatal pass bookkeeping",
        "while [ ! -f \"$TRK_REPO/release\" ]; do sleep 0.02; done; exit 75",
    );
    cleanup.start(&["queue", "start", "--no-gc"]);
    queue_state(&e, "working");
    let store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    // Simulate an invalid persisted cadence while a condition owns the pass.
    // Finishing the pass must surface and retain this fatal bookkeeping error.
    store
        .conn()
        .execute("UPDATE check_watch SET pause_seconds = NULL", [])
        .unwrap();
    std::fs::write(e.repo().join("release"), "").unwrap();
    let mut state = Value::Null;
    check_wait_until("the runner failure to be retained", || {
        state = e.ok(&["queue", "status"]);
        state["status"] == "restarting"
            && state["last_failure"]["consecutive_failures"] == 1
            && state["last_failure"]["message"].is_string()
    });
    assert!(
        state["last_failure"]["exit"]
            .as_i64()
            .is_some_and(|exit| exit != 0)
    );
    assert_eq!(state["last_failure"]["signal"], Value::Null);
    assert!(
        state["last_failure"]["message"]
            .as_str()
            .unwrap()
            .contains("pause_seconds")
    );
    state["last_failure"]["at"]
        .as_str()
        .unwrap()
        .parse::<jiff::Timestamp>()
        .unwrap();
    e.ok(&["queue", "stop"]);
}

#[test]
fn lifecycle_disable_racing_child_exit_does_not_restart_or_record_failure() {
    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    let started = cleanup.start(&["queue", "start", "--no-gc"]);
    let pid = started["pid"].as_i64().unwrap();
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            // Acquire the SQLite writer before suspending the runner. Otherwise
            // SIGSTOP can freeze a heartbeat holding the lock we need to disable it.
            assert!(check_signal(pid, "-STOP"));
            c.set_queue_enabled(false)
        })
        .unwrap();
    assert!(check_signal(pid, "-KILL"));
    check_wait_until("the disabled supervisor to exit after its child", || {
        !check_group_alive(started["supervisor_pid"].as_i64().unwrap())
    });
    let stopped = queue_state(&e, "stopped");
    assert_eq!(stopped["runner"], Value::Null);
    assert_eq!(stopped["supervisor"], Value::Null);
    assert_eq!(stopped["last_failure"], Value::Null);
}

#[test]
fn lifecycle_supervisor_bounds_unresponsive_child_shutdown() {
    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    let started = cleanup.start(&["queue", "start", "--no-gc"]);
    let pid = started["pid"].as_i64().unwrap();
    let supervisor = started["supervisor_pid"].as_i64().unwrap();
    assert!(check_signal(pid, "-STOP"));
    let stopped_at = std::time::Instant::now();
    assert!(check_signal(supervisor, "-TERM"));
    check_wait_until(
        "the supervisor to kill and reap its unresponsive child",
        || !check_group_alive(supervisor),
    );
    assert!(!check_group_alive(pid));
    assert!(stopped_at.elapsed() < std::time::Duration::from_secs(9));
    let down = queue_state(&e, "down");
    assert_eq!(down["runner"], Value::Null);
    assert_eq!(down["supervisor"], Value::Null);
    assert_eq!(down["last_failure"], Value::Null);
}

#[test]
fn lifecycle_crashed_child_restarts_and_retains_durable_failure() {
    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    let started = cleanup.start(&["queue", "start", "--no-gc"]);
    let pid = started["pid"].as_i64().unwrap();
    let killed_at = std::time::Instant::now();
    assert!(check_signal(pid, "-KILL"));
    let restarting = queue_state(&e, "restarting");
    assert!(
        killed_at.elapsed() < std::time::Duration::from_secs(2),
        "the supervisor must notice child exit within one poll plus scheduling headroom"
    );
    assert_eq!(restarting["runner"], Value::Null);
    assert_eq!(restarting["supervisor"]["pid"], started["supervisor_pid"]);
    let failure = &restarting["last_failure"];
    assert_eq!(failure["signal"], libc::SIGKILL);
    assert_eq!(failure["exit"], Value::Null);
    assert_eq!(failure["consecutive_failures"], 1);
    assert!(!failure["message"].as_str().unwrap().is_empty());
    let at = failure["at"]
        .as_str()
        .unwrap()
        .parse::<jiff::Timestamp>()
        .unwrap();
    let retry = failure["next_retry_at"]
        .as_str()
        .unwrap()
        .parse::<jiff::Timestamp>()
        .unwrap();
    assert_eq!(retry.as_second() - at.as_second(), 10);
    let dashboard = e.ok(&["dashboard"]);
    assert_eq!(dashboard["queue"]["status"], "restarting");
    assert_eq!(dashboard["queue"]["last_failure"], *failure);
    assert_eq!(
        dashboard["queue"]["supervisor"]["pid"],
        started["supervisor_pid"]
    );
    let adopted = e.ok(&["queue", "start", "--no-gc"]);
    assert_eq!(adopted["adopted"], true);
    assert_eq!(adopted["pid"], Value::Null);
    assert_eq!(adopted["supervisor_pid"], started["supervisor_pid"]);
    assert_eq!(e.ok(&["queue", "status"])["last_failure"], *failure);
    let pretty = e
        .cmd()
        .args(["--format", "pretty", "queue", "status"])
        .output()
        .unwrap();
    assert!(pretty.status.success());
    let text = String::from_utf8(pretty.stdout).unwrap();
    assert!(text.contains("supervisor pid:"), "{text}");
    assert!(text.contains("restarting in "), "{text}");
    assert!(text.contains("after 1 failures"), "{text}");
    // The shared helper's ten-second deadline is too tight for production backoff.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let replacement = loop {
        let state = e.ok(&["queue", "status"]);
        if state["status"] == "running" && state["runner"]["pid"] != pid {
            break state;
        }
        assert!(std::time::Instant::now() < deadline, "{state}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert!(killed_at.elapsed() >= std::time::Duration::from_secs(10));
    assert_eq!(replacement["supervisor"]["pid"], started["supervisor_pid"]);
    assert_eq!(replacement["last_failure"]["at"], failure["at"]);
    assert_eq!(replacement["last_failure"]["consecutive_failures"], 1);
    assert_eq!(replacement["last_failure"]["next_retry_at"], Value::Null);
    e.ok(&["queue", "stop"]);
    let stopped = queue_state(&e, "stopped");
    assert_eq!(stopped["last_failure"], replacement["last_failure"]);
}

#[test]
fn lifecycle_stop_or_disable_during_backoff_cancels_retry_without_failure() {
    for stop in [true, false] {
        let e = Env::new();
        let cleanup = DetachedQueue::new(&e);
        let started = cleanup.start(&["queue", "start", "--no-gc"]);
        assert!(check_signal(started["pid"].as_i64().unwrap(), "-KILL"));
        let restarting = queue_state(&e, "restarting");
        if stop {
            e.ok(&["queue", "stop"]);
        } else {
            queue_enabled(&e, false);
        }
        let supervisor = started["supervisor_pid"].as_i64().unwrap();
        check_wait_until("the disabled supervisor to exit", || {
            !check_group_alive(supervisor)
        });
        let stopped = queue_state(&e, "stopped");
        assert_eq!(stopped["supervisor"], Value::Null);
        assert_eq!(stopped["runner"], Value::Null);
        let mut failure = restarting["last_failure"].clone();
        failure["next_retry_at"] = Value::Null;
        assert_eq!(stopped["last_failure"], failure);
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(queue_state(&e, "stopped")["last_failure"], failure);
    }
}

#[test]
fn lifecycle_missing_installation_ends_supervisor() {
    for missing in ["root", "dir", "db"] {
        let e = Env::new();
        let cleanup = DetachedQueue::new(&e);
        let started = cleanup.start(&["queue", "start", "--no-gc"]);
        let path = match missing {
            "root" => e.repo(),
            "dir" => e.trk_dir(),
            "db" => e.trk_dir().join("trk.db"),
            _ => unreachable!(),
        };
        let saved = e.dir.path().join("removed-project-state");
        std::fs::rename(&path, &saved).unwrap();
        check_wait_until("the supervisor with missing project to exit", || {
            !check_group_alive(started["supervisor_pid"].as_i64().unwrap())
        });
        check_wait_until("the runner with missing project to exit", || {
            !check_group_alive(started["pid"].as_i64().unwrap())
        });
        assert!(!path.exists(), "{missing} must not be recreated");
        std::fs::rename(saved, path).unwrap();
    }
}

/// Drive an isolated controlling terminal, never the test runner's/user's tty.
pub(super) struct DashboardTerminal {
    master: Option<std::fs::File>,
    child: std::process::Child,
    output: DashboardOutput,
}

impl DashboardTerminal {
    fn new(e: &Env) -> Self {
        Self::with_size(e, 140, 40)
    }

    fn with_size(e: &Env, width: u16, height: u16) -> Self {
        Self::with_actor(e, width, height, "human:alice@example.com")
    }

    fn with_actor(e: &Env, width: u16, height: u16, actor: &str) -> Self {
        let mut command = e.std_cmd();
        command.env("TRK_ACTOR", actor);
        Self::with_command(command, width, height)
    }

    pub(super) fn with_command(mut command: StdCommand, width: u16, height: u16) -> Self {
        use std::os::fd::AsRawFd;

        let (master, slave) = pty::pair();
        let size = libc::winsize {
            ws_row: height,
            ws_col: width,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: both descriptors are live and size is initialized.
        unsafe {
            assert_eq!(libc::ioctl(slave.as_raw_fd(), libc::TIOCSWINSZ, &size), 0);
            assert_eq!(
                libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK),
                0
            );
        }
        command
            .env("TERM", "xterm-256color")
            .args(["dashboard", "--terminal"])
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave);
        // SAFETY: only async-signal-safe libc calls run between fork and exec.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY as libc::c_ulong, 0) == -1
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Self {
            master: Some(master),
            child: command.spawn().unwrap(),
            output: DashboardOutput::new(width, height),
        }
    }

    fn resize(&mut self, width: u16, height: u16) {
        use std::os::fd::AsRawFd;
        let size = libc::winsize {
            ws_row: height,
            ws_col: width,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: the PTY master is live, and size points to an initialized winsize.
        unsafe {
            assert_eq!(
                libc::ioctl(
                    self.master.as_ref().unwrap().as_raw_fd(),
                    libc::TIOCSWINSZ,
                    &size
                ),
                0
            );
            assert_eq!(
                libc::kill(self.child.id() as libc::pid_t, libc::SIGWINCH),
                0
            );
        }
        self.output.parser.set_size(height, width);
        self.output.clear();
    }

    pub(super) fn send(&mut self, keys: &[u8]) {
        self.output.clear();
        self.master.as_mut().unwrap().write_all(keys).unwrap();
    }

    fn expect(&mut self, text: &str) {
        self.wait_for(text, false);
    }

    pub(super) fn expect_frame(&mut self, text: &str) {
        self.wait_for(text, true);
    }

    fn wait_for(&mut self, text: &str, frame: bool) {
        use std::io::Read;

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut buffer = [0; 8192];
        loop {
            match self.master.as_mut().unwrap().read(&mut buffer) {
                Ok(n) => {
                    let queries = self.output.process(&buffer[..n]);
                    // Behave like a terminal when ratatui queries the cursor on resume.
                    for _ in 0..queries {
                        self.master
                            .as_mut()
                            .unwrap()
                            .write_all(b"\x1b[1;1R")
                            .unwrap();
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                other => panic!(
                    "reading dashboard: {other:?}; {:?}",
                    String::from_utf8_lossy(&self.output.bytes)
                ),
            }
            let found = if frame {
                self.output.contains_frame(text)
            } else {
                self.output.contains(text.as_bytes())
            };
            if found {
                return;
            }
            assert!(
                self.child.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline,
                "missing {text:?} in terminal: {:?}",
                String::from_utf8_lossy(&self.output.bytes)
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

/// Screen state survives reads and input; raw output is scoped to the latest input.
struct DashboardOutput {
    parser: vt100::Parser,
    bytes: Vec<u8>,
    query_prefix: usize,
    fresh_frame: bool,
}

impl DashboardOutput {
    fn new(width: u16, height: u16) -> Self {
        Self {
            parser: vt100::Parser::new(height, width, 0),
            bytes: Vec::new(),
            query_prefix: 0,
            fresh_frame: false,
        }
    }

    fn clear(&mut self) {
        self.bytes.clear();
        self.fresh_frame = false;
    }

    /// Consume each PTY byte once, retaining partial UTF-8, CSI and cursor queries.
    fn process(&mut self, bytes: &[u8]) -> usize {
        self.parser.process(bytes);
        let previous_len = self.bytes.len();
        self.bytes.extend_from_slice(bytes);
        // Ratatui emits cursor visibility after rendering the frame.
        const CURSOR_PREFIX: &[u8] = b"\x1b[?25";
        self.fresh_frame |= self.bytes[previous_len.saturating_sub(CURSOR_PREFIX.len())..]
            .windows(CURSOR_PREFIX.len() + 1)
            .any(|window| {
                window.starts_with(CURSOR_PREFIX)
                    && matches!(window[CURSOR_PREFIX.len()], b'l' | b'h')
            });

        let mut queries = 0;
        const QUERY: &[u8] = b"\x1b[6n";
        for &byte in bytes {
            self.query_prefix = if byte == QUERY[self.query_prefix] {
                self.query_prefix + 1
            } else {
                usize::from(byte == QUERY[0])
            };
            if self.query_prefix == QUERY.len() {
                queries += 1;
                self.query_prefix = 0;
            }
        }
        queries
    }

    fn contains(&self, text: &[u8]) -> bool {
        text.is_empty() || self.bytes.windows(text.len()).any(|window| window == text)
    }

    fn contains_frame(&self, text: &str) -> bool {
        self.fresh_frame && self.parser.screen().contents().contains(text)
    }
}

#[test]
fn dashboard_parser_preserves_split_utf8_sequences_and_frame_boundaries() {
    let frame = "\x1b[?1049h\x1b[2J\x1b[Hcafé 界 e\u{301}\x1b[?25l".as_bytes();
    for split in 0..=frame.len() {
        let mut output = DashboardOutput::new(40, 10);
        assert_eq!(output.process(&frame[..split]), 0);
        if split < frame.len() {
            assert!(!output.contains_frame("café 界 e\u{301}"));
        }
        assert_eq!(output.process(&frame[split..]), 0);
        assert!(output.contains_frame("café 界 e\u{301}"), "split {split}");
    }

    let mut output = DashboardOutput::new(40, 10);
    for byte in frame {
        output.process(std::slice::from_ref(byte));
    }
    assert!(output.contains_frame("café 界 e\u{301}"));
    output.clear();
    // A hidden cursor from the previous frame is not a fresh-frame signal.
    assert!(!output.contains_frame(""));
    output.process(b"\x1b[Hnew\x1b[K");
    assert!(!output.contains_frame("new"));
    output.process(b"\x1b[?25");
    assert!(!output.contains_frame("new"));
    output.process(b"l");
    assert!(output.contains_frame("new"));
    assert!(!output.contains_frame("café"));
}

#[test]
fn dashboard_parser_redraws_resizes_and_restores_the_main_screen() {
    let mut output = DashboardOutput::new(20, 4);
    output.process(b"main\x1b[?1049h\x1b[Hstale\x1b[4;1Hbottom\x1b[?25l");
    assert!(output.contains_frame("bottom"));
    output.parser.set_size(2, 8);
    output.clear();
    output.process(b"\x1b[2J\x1b[Hsmall\x1b[?25l");
    assert!(output.contains_frame("small"));
    assert!(!output.contains_frame("stale"));
    assert!(!output.contains_frame("bottom"));
    output.parser.set_size(4, 20);
    output.clear();
    output.process(b"\x1b[4;1Hexpanded\x1b[?25l");
    assert!(output.contains_frame("small"));
    assert!(output.contains_frame("expanded"));
    output.clear();
    output.process(b"\x1b[?1049l\x1b[?25l");
    assert!(output.contains_frame("main"));
    assert!(!output.contains_frame("expanded"));
}

#[test]
fn dashboard_parser_answers_split_queries_once_across_waits_and_input() {
    for split in 0..=4 {
        let mut output = DashboardOutput::new(40, 10);
        let query = b"\x1b[6n";
        let mut replies = output.process(&query[..split]);
        // Input resets diagnostics/frame synchronization, not pending queries.
        output.clear();
        replies += output.process(&query[split..]);
        assert_eq!(replies, 1, "split {split}");
        assert_eq!(output.process(b""), 0);
        assert_eq!(output.process(b"next read"), 0);
        assert_eq!(output.process(b"\x1b[6n\x1b[6n"), 2);
    }
}

impl Drop for DashboardTerminal {
    fn drop(&mut self) {
        // Closing the last slave can drain pending output even after SIGKILL on
        // macOS. Hang up the master before waiting, rather than retaining the
        // unread terminal until after the child has exited.
        drop(self.master.take());
        check_signal(-i64::from(self.child.id()), "-KILL");
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn dashboard_repository_and_mention_navigation_in_a_pty() {
    use trk_core::ops::NewIssue;
    use trk_core::provenance::ImportMapping;
    use trk_core::repository::Checkout;

    let e = Env::new();
    let checkout = |name: &str| {
        let path = e.dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        assert!(
            StdCommand::new("git")
                .current_dir(&path)
                .args(["init", "-q"])
                .status()
                .unwrap()
                .success()
        );
        Checkout::discover(&path).unwrap()
    };
    let left = checkout("left/api");
    let right = checkout("right/api");
    let mut store = trk_core::Store::open(&e.trk_dir().join("trk.db"), Default::default()).unwrap();
    let mapping = |old: &str, new: &str| ImportMapping {
        entity_kind: "issue".into(),
        old_key: old.into(),
        destination_key: new.into(),
        original: None,
    };
    let url = "https://example.org/old:old-x#00002";
    store
        .write("human:alice@example.com", false, |c| {
            for (id, title, repository, description) in [
                (
                    "00001",
                    "Starting point",
                    Some(left.clone()),
                    "Inspect #00002 before deciding.",
                ),
                ("00002", "Independent notes", None, "Personal reference"),
                (
                    "00003",
                    "Other checkout",
                    Some(right.clone()),
                    "Historical target",
                ),
                ("00004", "Closed target", None, "Retained text"),
            ] {
                c.create(NewIssue {
                    id: Some(id.into()),
                    title: title.into(),
                    repository,
                    description: description.into(),
                    ..Default::default()
                })?;
            }
            c.close("00004", "done", None, false)?;
            c.dep_add("00003", "00001")?;
            c.note(
                "00001",
                "#00004 ../api:old-abc ../unknown:old-abc #99999",
                None,
            )?;
            c.link_add("00001", url, None)?;
            c.record_import(
                "origin",
                "one",
                &[
                    mapping("old-abc", "00001"),
                    ImportMapping::source_path("../api", "destination"),
                ],
            )?;
            c.record_import("destination", "two", &[mapping("old-abc", "00003")])
        })
        .unwrap();
    let before = e.ok(&["show", "00001", "00002", "00003", "00004", "--with", "all"]);
    let mut terminal = DashboardTerminal::with_size(&e, 200, 54);
    terminal.expect_frame("All repositories");
    terminal.expect_frame("left/api");
    terminal.expect_frame("right/api");
    terminal.send(b"Bj\r");
    terminal.expect_frame("Issues · 1 of 3");
    let screen = terminal.output.parser.screen().contents();
    assert!(
        screen.lines().next().unwrap().contains("No repository"),
        "{screen}"
    );
    terminal.send(b"Bj\r");
    terminal.expect_frame(&left.primary_root);
    terminal.send(b"c");
    terminal.expect_frame("› No repository");
    terminal.expect_frame("Create in this checkout");
    terminal.expect_frame(&format!("Create in {}", right.primary_root));
    terminal.send(b"\x1b");
    terminal.expect_frame("B repo");
    terminal.send(b"G\r");
    terminal.expect_frame("Inspect #00002");
    terminal.expect_frame(&right.primary_root);
    terminal.expect_frame(url);
    for (keys, expected) in [
        ("", "Personal reference"),
        ("j", "Retained text"),
        ("jj", "Historical target"),
    ] {
        terminal.send(b"#");
        terminal.expect_frame("Follow mention");
        terminal.send(format!("{keys}\r").as_bytes());
        terminal.expect_frame(expected);
        terminal.send(b"\x1b");
        terminal.expect_frame("Inspect #00002");
    }
    terminal.send(b"#jjj\r");
    terminal.expect_frame("ambiguous 'old-abc'");
    terminal.send(b"#jjjj\r");
    terminal.expect_frame("No issue matches #99999");
    terminal.expect_frame("../unknown:old-abc #99999");
    assert_eq!(
        before,
        e.ok(&["show", "00001", "00002", "00003", "00004", "--with", "all"])
    );
    e.ok(&["edit", "00003", "--title", "Updated remote blocker"]);
    terminal.expect_frame("Updated remote blocker");
}

#[test]
fn dashboard_header_renders_plain_counts_in_a_pty() {
    let e = Env::new();
    let mut terminal = DashboardTerminal::new(&e);
    let counts = "attention=0, wip=0, waiting=0, blocked=0";
    terminal.expect_frame(counts);
    assert!(
        terminal
            .output
            .parser
            .screen()
            .contents()
            .lines()
            .next()
            .unwrap()
            .trim_end()
            .ends_with(counts)
    );
}

#[test]
fn dashboard_closing_issue_details_returns_to_list() {
    let e = Env::new();
    let first = e.create(&["First navigation issue"]);
    let second = e.create(&["Second navigation issue"]);
    let mut terminal = DashboardTerminal::new(&e);
    terminal.expect_frame("First navigation issue");
    terminal.send(format!("/{first}\r").as_bytes());
    terminal.expect_frame("⏎ details");
    terminal.send(b"\x1b");
    terminal.expect_frame("Second navigation issue");
    terminal.send(b"\r");
    terminal.expect_frame("⏎ list");
    terminal.send(b"x");
    terminal.expect_frame("abandoned");
    terminal.send(b"d");
    terminal.expect_frame("READY");
    let frame = terminal.output.parser.screen().contents();
    assert!(!frame.contains("⏎ list"), "{frame}");
    assert_eq!(e.ok(&["show", &first])["state"], "closed");
    assert!(terminal.output.parser.screen().contents().contains(&second));
}

#[test]
fn dashboard_dismissing_issue_details_preserves_selection() {
    let e = Env::new();
    let first = e.create(&["First navigation issue"]);
    e.create(&["Second navigation issue"]);
    let mut terminal = DashboardTerminal::new(&e);
    terminal.expect_frame("Second navigation issue");
    terminal.send(format!("/{first}\r").as_bytes());
    terminal.expect_frame("⏎ details");
    // Clear the filter while preserving the selected issue.
    terminal.send(b"\x1b");
    terminal.expect_frame("Second navigation issue");
    for close in [b"\r".as_slice(), b"\x1b".as_slice()] {
        terminal.send(b"\r");
        terminal.expect_frame("⏎ list");
        terminal.send(close);
        terminal.expect_frame("⏎ details");
        let frame = terminal.output.parser.screen().contents();
        assert!(frame.contains("First navigation issue"), "{frame}");
        assert!(frame.contains("Second navigation issue"), "{frame}");
        assert!(!frame.contains("⏎ list"), "{frame}");
        terminal.send(b"\r");
        terminal.expect_frame("First navigation issue");
        terminal.expect_frame("⏎ list");
        terminal.send(b"\x1b");
        terminal.expect_frame("⏎ details");
    }
}

#[test]
fn dashboard_queue_keys_are_scoped_to_automation_waiting_checks() {
    let e = Env::new();
    let _cleanup = DetachedQueue::new(&e);
    let mut terminal = DashboardTerminal::new(&e);
    terminal.expect_frame("queue: stopped");

    // Main-window queue shortcuts are inert, including the log action.
    terminal.send(b"SXL");
    terminal.expect_frame("queue: stopped");
    assert_eq!(e.ok(&["queue", "status"])["enabled"], false);

    terminal.send(b"?");
    terminal.expect_frame("w Automation");
    let help = terminal.output.parser.screen().contents();
    assert!(!help.contains("start the queue in the background"));
    assert!(!help.contains("stop the queue (confirm)"));
    assert!(!help.contains("queue log: follow"));
    terminal.send(b"?");
    terminal.expect_frame("queue: stopped");

    terminal.send(b"w\t\t");
    terminal.expect_frame("S start queue");
    terminal.send(b"S");
    terminal.expect_frame("queue started");
    assert_eq!(queue_state(&e, "running")["enabled"], true);

    terminal.send(b"X");
    terminal.expect_frame("Disable the queue and stop its local runner?");
    terminal.send(b"y");
    terminal.expect_frame("queue: stopped");
    assert_eq!(queue_state(&e, "stopped")["enabled"], false);

    std::fs::write(e.trk_dir().join("queue.log"), "dashboard-log-tail\n").unwrap();
    terminal.send(b"L");
    terminal.expect("dashboard-log-tail");
    let mut log = std::fs::OpenOptions::new()
        .append(true)
        .open(e.trk_dir().join("queue.log"))
        .unwrap();
    writeln!(log, "dashboard-log-followed").unwrap();
    terminal.expect("dashboard-log-followed");
    terminal.send(b"\x03");
    terminal.expect("Press Enter to return to the dashboard");
    terminal.send(b"\n");
    terminal.expect_frame("queue: stopped");
    terminal.send(b"w");
    terminal.expect_frame("queue: stopped");
    terminal.send(b"SXL");
    terminal.expect_frame("queue: stopped");
    assert_eq!(e.ok(&["queue", "status"])["enabled"], false);
    terminal.send(b"q");
    terminal.expect("\x1b[?1049l");
}

#[test]
fn dashboard_automation_narrow_navigation_preview_and_worker_controls_are_separate() {
    let e = Env::new();
    let _cleanup = DetachedQueue::new(&e);
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(e.trk_dir().join("config.toml"))
        .unwrap();
    writeln!(config, "\n[workers.a]\nquery = 'type=bug'\nslots = 1\n[workers.b]\nquery = 'type=change'\nslots = 1").unwrap();
    drop(config);
    let id = e.create(&["Preview candidate", "--type", "bug"]);
    let original = e.ok(&["worker", "status", "a"]);
    let mut terminal = DashboardTerminal::with_size(&e, 44, 18);
    terminal.expect_frame("w Automation");
    terminal.send(b"w");
    terminal.expect_frame("Automation");
    terminal.send(b"G");
    terminal.expect_frame("");
    terminal.send(b"g");
    terminal.expect_frame("");
    terminal.send(b"p");
    terminal.expect_frame("read-only preview for a");
    assert_eq!(e.ok(&["worker", "status", "a"]), original);
    assert_eq!(e.ok(&["show", &id])["state"], "open");
    assert_eq!(e.ok(&["queue", "status"])["enabled"], false);

    terminal.resize(140, 40);
    terminal.expect_frame("Selected IDs/results:");
    terminal.expect(&id);
    // Preview entered details. Shift-Tab returns to the worker list; select b,
    // whose empty query result ensures enabling it cannot launch the candidate.
    terminal.send(b"\x1b[Zj");
    terminal.expect_frame("");
    terminal.send(b"s");
    terminal.expect_frame("Start automatic admissions for worker b?");
    terminal.send(b"n");
    terminal.expect_frame("");
    assert_eq!(e.ok(&["worker", "status", "b"])["enabled"], false);
    terminal.send(b"s");
    terminal.expect_frame("Start automatic admissions for worker b?");
    terminal.send(b"y");
    terminal.expect_frame("worker b started");
    let enabled = e.ok(&["worker", "status", "b"]);
    assert_eq!(enabled["enabled"], true);
    assert_eq!(enabled["set_by"], "human:alice@example.com");
    assert_eq!(e.ok(&["worker", "status", "a"])["enabled"], false);
    assert_eq!(e.ok(&["queue", "status"])["enabled"], false);

    terminal.send(b"x");
    terminal.expect_frame("Pause new starts for worker b?");
    terminal.send(b"y");
    terminal.expect_frame("paused new starts");
    assert_eq!(e.ok(&["worker", "status", "b"])["enabled"], false);
    assert_eq!(e.ok(&["show", &id])["state"], "open");
    terminal.send(b"\t\t");
    terminal.expect_frame("");
    terminal.send(b"\x1b");
    terminal.expect_frame("Preview candidate");
    terminal.send(b"q");
    terminal.expect("\x1b[?1049l");
    let mut status = None;
    check_wait_until("the Automation dashboard to quit", || {
        status = terminal.child.try_wait().unwrap();
        status.is_some()
    });
    assert!(status.unwrap().success());
}

#[test]
fn dashboard_automation_waiting_ownership_down_services_and_action_errors() {
    let e = Env::new();
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(e.trk_dir().join("config.toml"))
        .unwrap();
    writeln!(config, "\n[workers.a]\nquery = 'type=bug'\nslots = 1\n[workers.b]\nquery = 'type=change'\nslots = 1").unwrap();
    drop(config);
    e.gate_route();
    let id = e.create(&["Owned waiting landing", "--type", "bug"]);
    let gate = e.gate(&id, "exit 75");
    let mut plan = e.ok(&["run", &id, "--dry-run", "--full"]);
    let actor = "agent:omp:automation-pty";
    let mut store = trk_core::Store::open(&e.trk_dir().join("trk.db"), Default::default()).unwrap();
    store
        .write(actor, false, |c| {
            let attempt = c
                .reserve_worker(
                    "a",
                    1,
                    &id,
                    trk_core::ops::ClaimOpts {
                        terminal: Some("automation-pty".into()),
                        host: Some(local_host()),
                        launcher: Some("gate-fixture".into()),
                        ..Default::default()
                    },
                )?
                .unwrap();
            let claim = c.active_claim(&id)?.unwrap();
            plan["run_id"] = json!(claim.run_id);
            plan["identity"]["run_id"] = json!(claim.run_id);
            plan["identity"]["launcher"] = json!(claim.launcher);
            plan["identity"]["terminal"] = json!(claim.terminal);
            c.event(
                Some(&id),
                "set",
                json!({"claim": claim.id, "launch_plan": plan}),
            )?;
            c.worker_phase(&attempt.id, "launching")?;
            c.worker_phase(&attempt.id, "started")?;
            Ok(())
        })
        .unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            c.set_worker_enabled("a", false)?;
            c.set_worker_enabled("b", true)?;
            Ok(())
        })
        .unwrap();
    drop(store);
    let gate_wait = e.wait_named(&id, &gate, &["--reason", "land the change"]);
    let gate = gate_wait["waiting"]["gate"].as_str().unwrap();
    let manual = e.create(&["Manual approval", "--type", "bug", "--priority", "P0"]);
    e.ok(&["claim", &manual]);
    e.ok(&["wait", &manual, "--reason", "Choose a rollout date"]);
    let snapshot = e.ok(&["dashboard"]);
    assert_eq!(snapshot["workers"][0]["occupied"], 1);
    assert_eq!(snapshot["workers"][0]["selection"]["decision"], "full");
    assert_eq!(snapshot["workers"][1]["status"], "down");
    assert_eq!(snapshot["queue"]["enabled"], false);
    let output = e
        .cmd()
        .env("TRK_ACTOR", actor)
        .args(["--json", "worker", "start", "a"])
        .output()
        .unwrap();
    let error: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(error["error"]["code"], "not_permitted");
    let message = error["error"]["message"].as_str().unwrap();
    let mut terminal = DashboardTerminal::with_actor(&e, 100, 34, actor);
    terminal.expect_frame("Owned waiting landing");
    terminal.expect_frame("Manual approval");
    terminal.send(b"\r");
    terminal.expect_frame("Choose a rollout date");
    terminal.send(b"\x1bj\r");
    terminal.expect_frame(gate);
    terminal.send(b"\x1b");
    terminal.send(b"w");
    terminal.expect_frame("Workers");
    terminal.expect_frame("Waiting checks");
    terminal.expect_frame("full");
    terminal.expect_frame("paused");
    terminal.expect_frame("service down");
    terminal.send(b"s");
    terminal.expect_frame("Start automatic admissions for worker a?");
    terminal.send(b"y");
    terminal.expect_frame(message);
    assert_eq!(e.ok(&["worker", "status", "a"])["enabled"], false);
    terminal.send(b"\r");
    terminal.expect_frame("waiting-to-land");
    terminal.send(b"\r");
    terminal.expect_frame("Owned waiting landing");
    assert_eq!(e.ok(&["show", &id])["state"], "waiting");
    terminal.send(b"q");
    terminal.expect("\x1b[?1049l");
}

#[test]
fn dashboard_terminal_drop_reaps_pending_output() {
    const CHILD: &str = "TRK_TEST_PENDING_PTY_OUTPUT";
    if std::env::var_os(CHILD).is_some() {
        use std::os::fd::AsRawFd;

        let mut command = StdCommand::new("sh");
        command.args(["-c", "exec /usr/bin/head -c 1048576 /dev/zero"]);
        let terminal = DashboardTerminal::with_command(command, 80, 24);
        check_wait_until("the PTY writer to queue output", || {
            let mut queued = 0;
            // Darwin exposes the pending slave output queue through the master;
            // other platforms expose unread master input.
            let request = if cfg!(target_os = "macos") {
                libc::TIOCOUTQ
            } else {
                libc::FIONREAD
            };
            // SAFETY: the descriptor is live and queued is writable.
            assert_eq!(
                unsafe {
                    libc::ioctl(
                        terminal.master.as_ref().unwrap().as_raw_fd(),
                        request,
                        &mut queued,
                    )
                },
                0
            );
            queued > 0
        });
        drop(terminal);
        return;
    }

    // Isolate the teardown so a regression fails promptly instead of hanging
    // the entire test binary. Killing this process also closes its PTY master.
    struct Runner(std::process::Child);
    impl Drop for Runner {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut runner = Runner(
        StdCommand::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "queue::dashboard_terminal_drop_reaps_pending_output",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(status) = runner.0.try_wait().unwrap() {
            assert!(status.success(), "pending-output teardown failed: {status}");
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "terminal teardown blocked while output remained queued"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
