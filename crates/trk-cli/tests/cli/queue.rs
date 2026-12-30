use super::*;
use rustix::process::{Pid, Signal, getpgid, getsid, kill_process_group};
use std::io::Read as _;
use std::time::{Duration, Instant};

const QUEUE_COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
const QUEUE_CLEANUP_TIMEOUT: Duration = Duration::from_secs(2);

/// File-backed capture cannot block on EOF held open by an escaped descendant.
/// Every command owns a process group, killed and reaped even during unwinding.
struct QueueCommand(std::process::Child);

impl Drop for QueueCommand {
    fn drop(&mut self) {
        let _ = kill_process_group(Pid::from_child(&self.0), Signal::KILL);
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
    let _cleanup = DetachedQueue::new(&e);
    // Another queue owner holds the migration-era runner fence. Cold
    // tracking reads may start the server, but it must wait for ownership.
    let fence = std::fs::File::create(e.trk_dir().join("queue-runner.lock")).unwrap();
    fence.try_lock().unwrap();
    let scheduler = e.ok(&["queue", "locks"])["scheduler"].take();
    assert_eq!(scheduler["global"]["used"], 0);
    assert_eq!(scheduler["operations"], json!([]));
    assert_eq!(scheduler["checks"], json!([]));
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
            "scheduler": scheduler,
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
    assert_eq!(
        store
            .read(None, |c: &trk_core::Ctx<'_>| c.queue_setting())
            .unwrap(),
        setting
    );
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
            "scheduler": scheduler,
        }),
    );
    assert_eq!(e.ok(&["server", "status"])["running"], true);
    drop(fence);
    assert_eq!(
        queue_state(&e, "running")["set_by"],
        "human:alice@example.com"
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

/// The local server outlives queue stop, even during test unwinding.
pub(super) struct DetachedQueue<'a> {
    env: &'a Env,
}

impl<'a> DetachedQueue<'a> {
    pub(super) fn new(env: &'a Env) -> Self {
        Self { env }
    }

    fn start(&self, args: &[&str]) -> Value {
        queue_ok(self.env, args)
    }
}

impl Drop for DetachedQueue<'_> {
    fn drop(&mut self) {
        // Use the instance-checked shutdown command, never signal PIDs
        // obtained from possibly stale or remote queue observations.
        let _ = queue_output(
            self.env
                .std_cmd()
                .args(["--json", "queue", "stop", "--force"]),
            QUEUE_CLEANUP_TIMEOUT,
        );
        let _ = queue_output(
            self.env.std_cmd().args(["--json", "server", "stop"]),
            QUEUE_CLEANUP_TIMEOUT,
        );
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
fn dashboard_snapshot_resumes_enabled_queue_past_stale_owners() {
    let e = Env::new();
    let _cleanup = DetachedQueue::new(&e);
    let stopped = e.ok(&["dashboard", "--revive-queue"])["queue"].clone();
    assert_eq!(stopped["enabled"], false);
    assert_eq!(stopped["runner"], Value::Null);
    assert_eq!(stopped["supervisor"], Value::Null);

    let id = e.waiting("recover after reboot", "touch \"$TRK_REPO/revived\"");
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
    let down = e.ok(&["queue", "status"]);
    assert_eq!(down["status"], "down");
    e.ok(&["dashboard"]);
    let revived = queue_state(&e, "running");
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
    e.ok(&["server", "start"]);
    let revived = e.ok(&["dashboard"])["queue"].clone();
    assert_eq!(revived["runner"]["pid"], manual.child.id());
    assert_eq!(revived["supervisor"], Value::Null);
    assert_eq!(revived["runner"]["pause_seconds"], 3600);
    e.ok(&["queue", "stop"]);
    manual.wait();

    e.ok(&["server", "stop"]);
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
    e.ok(&["server", "start"]);
    let revived = e.ok(&["dashboard"])["queue"].clone();
    assert_eq!(
        revived["supervisor"],
        serde_json::to_value(&remote).unwrap()
    );
    assert_eq!(revived["runner"], Value::Null);
    e.ok(&["server", "stop"]);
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
    e.ok(&["server", "start"]);
    let revived = e.ok(&["dashboard"])["queue"].clone();
    assert_eq!(revived["runner"]["host"], "remote.invalid");
    assert_eq!(revived["runner"]["pid"], 42);
    assert_eq!(revived["supervisor"], Value::Null);
}

#[test]
fn lifecycle_start_uses_local_server_and_keeps_its_log_separate() {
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
    assert_eq!(supervisor, pid);
    assert_eq!(e.ok(&["server", "status"])["running"], true);
    assert_eq!(started["host"], local_host());
    assert_eq!(started["enabled"], true);
    assert_eq!(started["adopted"], false);
    assert_eq!(started["log_path"], log.to_str().unwrap());
    // A demand-started server has no terminal dependency.
    let leader = Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
    assert_eq!(getsid(Some(leader)).unwrap(), leader);
    assert_eq!(getpgid(Some(leader)).unwrap(), leader);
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
    assert!(!descriptors.contains(&format!("n{}\n", log.display())));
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
    assert_eq!(e.ok(&["server", "status"])["running"], true);
    e.ok(&["server", "stop"]);
    e.ok(&["server", "start"]);
    assert_eq!(e.ok(&["queue", "status"])["status"], "stopped");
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
    check_wait_until("one periodic heartbeat for each identity", || {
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
fn lifecycle_server_retains_legacy_fence_until_exit() {
    use rustix::fs::{FlockOperation, flock};

    let e = Env::new();
    let _cleanup = DetachedQueue::new(&e);
    queue_ok(&e, &["queue", "start", "--pause", "1s", "--no-gc"]);
    let lock = std::fs::File::open(e.trk_dir().join("queue-supervisor.lock")).unwrap();
    assert_eq!(
        flock(&lock, FlockOperation::NonBlockingLockExclusive),
        Err(rustix::io::Errno::WOULDBLOCK)
    );
    assert!(
        !e.std_cmd()
            .args(["queue", "supervise"])
            .output()
            .unwrap()
            .status
            .success()
    );
    queue_ok(&e, &["queue", "stop"]);
    assert_eq!(
        flock(&lock, FlockOperation::NonBlockingLockExclusive),
        Err(rustix::io::Errno::WOULDBLOCK)
    );
    queue_ok(&e, &["server", "stop"]);
    check_wait_until("supervisor lock release", || {
        flock(&lock, FlockOperation::NonBlockingLockExclusive).is_ok()
    });
}

#[test]
fn lifecycle_blocked_concurrent_starts_and_cleanup_are_bounded() {
    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    // Discard the response: cleanup does not depend on a PID.
    queue_ok(&e, &["queue", "start", "--pause", "1s", "--no-gc"]);
    let state = queue_ok(&e, &["queue", "status"]);
    let pid = state["runner"]["pid"].as_i64().unwrap();
    let supervisor = state["supervisor"]["pid"].as_i64().unwrap();
    let lock = std::fs::File::options()
        .write(true)
        .open(e.trk_dir().join("queue-control.lock"))
        .unwrap();
    lock.lock().unwrap();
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
    // Queue stop blocks here, but server shutdown is independent of control.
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
             while [ ! -f \"$TRK_REPO/allow-restart\" ]; do sleep 0.02; done; \
             touch \"$TRK_REPO/must-not-complete\"; exit 75",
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
    assert_eq!(working["runner"]["running"][0]["issue_id"], id);
    assert_check_busy(
        &e,
        u32::try_from(working["runner"]["pid"].as_u64().unwrap()).unwrap(),
        pgid.unwrap(),
    );
    assert_eq!(e.ok(&["server", "status"])["running"], true);
    let mut graceful = e
        .std_cmd()
        .args(["--json", "queue", "stop"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    queue_state(&e, "draining");
    assert!(graceful.try_wait().unwrap().is_none());
    let stopped = e.ok(&["queue", "stop", "--force"]);
    assert_eq!(stopped["force_requested"], true);
    let finished = graceful.wait_with_output().unwrap();
    assert!(finished.status.success(), "{finished:?}");
    assert!(finished.stderr.is_empty(), "{finished:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&finished.stdout).unwrap()["data"]["outcome"],
        "stopped"
    );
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
    std::fs::write(e.repo().join("allow-restart"), "").unwrap();
    cleanup.start(&["queue", "start", "--pause", "1s", "--no-gc"]);
    check_wait_until("safe restart to report the interrupted attempt", || {
        e.ok(&["show", &id])["state"] == "open"
    });
    let interrupted = e.ok(&["show", &id, "--with", "notes"]);
    assert!(
        interrupted["notes"]
            .to_string()
            .contains("interrupted_attempt"),
        "{interrupted}"
    );
    assert!(
        !e.repo().join("must-not-complete").exists(),
        "interrupted handler was replayed"
    );
}

#[test]
fn lifecycle_graceful_stop_shows_live_terminal_progress_and_never_refills() {
    use std::io::{ErrorKind, Read};

    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    let concurrent = |name: &str| {
        let id = e.create(&[name]);
        e.claim_gate(&id);
        let gate = e.gate(
            &id,
            &format!(
                "touch \"$TRK_REPO/{name}-active\"; \
             while [ ! -f \"$TRK_REPO/{name}-release\" ]; do sleep 0.02; done; \
             echo once >> \"$TRK_REPO/{name}-done\"; exit 75"
            ),
        );
        let mut config = std::fs::OpenOptions::new()
            .append(true)
            .open(e.trk_dir().join("config.toml"))
            .unwrap();
        writeln!(config, "locks = []").unwrap();
        e.wait_named(&id, &gate, &[]);
        id
    };
    let first = concurrent("first");
    let second = concurrent("second");
    cleanup.start(&["queue", "start", "--pause", "1s", "--no-gc"]);
    check_wait_until("both compatible gates to start", || {
        ["first-active", "second-active"]
            .iter()
            .all(|name| e.repo().join(name).exists())
    });
    // The two active gates fence the default exclusive third gate.
    let pending = e.waiting(
        "only on restart",
        "echo once >> \"$TRK_REPO/backlog\"; exit 75",
    );
    let (mut terminal, slave) = pty::pair();
    pty::nonblocking(&terminal);
    let summary = e.dir.path().join("stop-summary");
    let mut command = e.std_cmd();
    command
        .args(["--format", "pretty", "queue", "stop"])
        .stdout(std::fs::File::create(&summary).unwrap())
        .stderr(Stdio::from(slave));
    let mut stopping = CheckRunner::spawn_command(&e, command);
    let mut text = String::new();
    let mut seen = |needle: &str| {
        let mut bytes = [0; 4096];
        loop {
            match terminal.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => text.push_str(&String::from_utf8_lossy(&bytes[..n])),
                Err(error)
                    if error.kind() == ErrorKind::WouldBlock
                        || error.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) =>
                {
                    break;
                }
                Err(error) => panic!("{error}"),
            }
        }
        text.contains(needle)
    };
    let start = Instant::now();
    check_wait_until("live terminal count, issue IDs and escalation hint", || {
        seen("2 active gate(s)")
            && seen(&format!("{first} (running)"))
            && seen(&format!("{second} (running)"))
            && seen("trk queue stop --force")
    });
    assert_eq!(queue_state(&e, "draining")["enabled"], false);
    let (code, error) = e.run(&["queue", "start", "--no-gc"]);
    assert_ne!(code, 0);
    assert_eq!(error["error"]["code"], "busy");
    std::fs::write(e.repo().join("first-release"), "").unwrap();
    check_wait_until("one remaining active gate in terminal output", || {
        seen("1 active gate(s)")
    });
    check_wait_until(
        "a periodic terminal heartbeat during the unchanged drain",
        || seen("Still waiting for queue drain"),
    );
    std::thread::sleep(Duration::from_millis(8250).saturating_sub(start.elapsed()));
    assert!(stopping.child.try_wait().unwrap().is_none());
    assert!(!e.repo().join("backlog").exists());

    std::fs::write(e.repo().join("second-release"), "").unwrap();
    assert!(stopping.wait().success());
    let summary = std::fs::read_to_string(summary).unwrap();
    assert!(summary.contains("local runner stopped"), "{summary:?}");
    queue_state(&e, "stopped");
    for (id, name) in [(&first, "first"), (&second, "second")] {
        assert_eq!(
            std::fs::read_to_string(e.repo().join(format!("{name}-done"))).unwrap(),
            "once\n"
        );
        assert_eq!(
            e.ok(&["show", id])["waiting"]["result"]["evidence"]["observation"]["outcome"],
            "pending"
        );
    }
    e.ok(&["server", "stop"]);
    e.ok(&["server", "start"]);
    assert_eq!(queue_state(&e, "stopped")["enabled"], false);
    assert!(e.ok(&["show", &pending])["waiting"]["result"].is_null());
    cleanup.start(&["queue", "start", "--pause", "1s", "--no-gc"]);
    check_wait_until("explicit restart to pick up pending work", || {
        e.ok(&["show", &pending])["waiting"]["result"]["evidence"]["observation"]["outcome"]
            == "pending"
    });
    assert_eq!(
        std::fs::read_to_string(e.repo().join("backlog")).unwrap(),
        "once\n"
    );
}

#[test]
fn server_shutdown_drains_parallel_gates_and_requests_without_refill() {
    let e = Env::new();
    let probe = e.repo().join("probe-entered");
    let release_probe = e.repo().join("probe-release");
    e.configure(|config| {
        config["launcher"]["profiles"].as_table_mut().unwrap().insert(
            "slow-probe".into(),
            toml::Value::try_from(json!({"exists": ["sh", "-c",
                "touch \"$1\"; n=0; while [ ! -f \"$2\" ]; do n=$((n+1)); [ \"$n\" -lt 500 ] || exit 1; sleep 0.02; done",
                "probe", probe, release_probe]})).unwrap(),
        );
    });
    let concurrent = |name: &str| {
        let id = e.create(&[name]);
        e.claim_gate(&id);
        let gate = e.gate(
            &id,
            &format!(
                "touch \"$TRK_REPO/{name}-active\"; \
             while [ ! -f \"$TRK_REPO/{name}-release\" ]; do sleep 0.02; done; \
             echo once >> \"$TRK_REPO/{name}-done\"; exit 75"
            ),
        );
        writeln!(
            std::fs::OpenOptions::new()
                .append(true)
                .open(e.repo().join(".trk/config.toml"))
                .unwrap(),
            "locks = []"
        )
        .unwrap();
        e.wait_named(&id, &gate, &[]);
        id
    };
    let first = concurrent("first");
    let second = concurrent("second");
    let issue = e.create(&["Dashboard probe"]);
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    store
        .write("agent:omp:shutdown-probe", false, |c| {
            c.claim(
                &issue,
                trk_core::ops::ClaimOpts {
                    host: Some(local_host()),
                    terminal: Some("slow".into()),
                    launcher: Some("slow-probe".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            c.set_queue_watch_options("1s", true)?;
            c.set_queue_enabled(true)
        })
        .unwrap();
    e.ok(&["server", "start"]);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !["first-active", "second-active"]
        .iter()
        .all(|name| e.repo().join(name).exists())
    {
        assert!(
            Instant::now() < deadline,
            "gates did not enter; queue: {}; log: {}",
            e.ok(&["queue", "status"]),
            std::fs::read_to_string(e.trk_dir().join("queue.log")).unwrap_or_default(),
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let backlog = e.waiting(
        "Only on restart",
        "echo once >> \"$TRK_REPO/backlog\"; exit 75",
    );
    let mut dashboard = CheckRunner::spawn_command(&e, {
        let mut command = e.std_cmd();
        command.args(["dashboard", "--json"]).stdout(Stdio::null());
        command
    });
    check_wait_until("dashboard request entering a slow probe", || probe.exists());

    let output = e.dir.path().join("stop.out");
    let progress = e.dir.path().join("stop.progress");
    let mut stop = CheckRunner::spawn_command(&e, {
        let mut command = e.std_cmd();
        command
            .args(["--format", "pretty", "server", "stop"])
            .stdout(std::fs::File::create(&output).unwrap())
            .stderr(std::fs::File::create(&progress).unwrap());
        command
    });
    let started = Instant::now();
    let shown = || std::fs::read_to_string(&progress).unwrap();
    check_wait_until(
        "drain reports both gate IDs and an admitted request",
        || {
            let text = shown();
            text.contains("2 active gate(s)")
                && text.contains(&format!("{first} (running)"))
                && text.contains(&format!("{second} (running)"))
                && text.contains("1 request(s), 1 store job(s)")
                && text.contains("trk server stop --force")
        },
    );
    let status = e.ok(&["server", "status"]);
    assert_eq!(status["running"], true);
    assert_eq!(status["automation"]["queue"]["enabled"], true);
    assert_eq!(status["shutdown"]["force"], false);
    assert_eq!(status["shutdown"]["gates"].as_array().unwrap().len(), 2);
    let (code, rejected) = e.run(&["note", &issue, "must not enter"]);
    assert_ne!(code, 0);
    assert_eq!(rejected["error"]["code"], "busy");
    // Match the attended installer: stdout is captured as JSON, but stderr
    // is attached to the operator's terminal.
    let json_output = e.dir.path().join("stop.json");
    let (mut terminal, slave) = pty::pair();
    pty::nonblocking(&terminal);
    let mut repeated = CheckRunner::spawn_command(&e, {
        let mut command = e.std_cmd();
        command
            .args(["server", "stop", "--json"])
            .stdout(std::fs::File::create(&json_output).unwrap())
            .stderr(Stdio::from(slave));
        command
    });
    wait_for_terminal_stop_progress(&mut terminal);
    std::fs::write(&release_probe, "").unwrap();
    assert!(dashboard.wait().success());

    std::fs::write(e.repo().join("first-release"), "").unwrap();
    check_wait_until("one remaining gate", || {
        shown().contains("1 active gate(s)")
    });
    check_wait_until("an elapsed update without any work change", || {
        shown().contains("Still waiting for server drain")
    });
    std::thread::sleep(Duration::from_millis(5300).saturating_sub(started.elapsed()));
    assert!(stop.child.try_wait().unwrap().is_none());
    assert!(repeated.child.try_wait().unwrap().is_none());
    assert_eq!(std::fs::read_to_string(&output).unwrap(), "");
    assert_eq!(std::fs::read(&json_output).unwrap(), [] as [u8; 0]);
    assert!(e.trk_dir().join("server/api.sock").exists());
    assert!(!e.repo().join("backlog").exists());
    std::fs::write(e.repo().join("second-release"), "").unwrap();
    assert!(stop.wait().success());
    assert_eq!(
        std::fs::read_to_string(output).unwrap().trim(),
        "Server stopped"
    );
    assert!(repeated.wait().success());
    let receipt: Value = serde_json::from_slice(&std::fs::read(json_output).unwrap()).unwrap();
    assert_eq!(receipt["ok"], true);
    assert_eq!(receipt["data"], json!({"running":false}));
    assert!(!e.trk_dir().join("server/api.sock").exists());
    assert_eq!(e.ok(&["server", "status"])["running"], false);
    assert_eq!(e.ok(&["server", "stop"]), json!({"running":false}));
    assert!(!e.repo().join("backlog").exists());

    e.ok(&["server", "start"]);
    check_wait_until("previously enabled queue to run its backlog", || {
        e.ok(&["show", &backlog])["waiting"]["result"]["evidence"]["observation"]["outcome"]
            == "pending"
    });
    for (id, name) in [
        (&first, "first-done"),
        (&second, "second-done"),
        (&backlog, "backlog"),
    ] {
        assert_eq!(
            std::fs::read_to_string(e.repo().join(name)).unwrap(),
            "once\n"
        );
        assert_eq!(
            e.ok(&["show", id])["waiting"]["result"]["evidence"]["observation"]["outcome"],
            "pending"
        );
    }
    assert_eq!(
        e.ok(&["show", &issue, "--with", "notes"])["notes"],
        json!([])
    );
    e.ok(&["server", "stop"]);
}

#[test]
fn server_shutdown_drains_trusted_handler_and_its_wake_launcher() {
    let e = Env::new();
    let id = e.create(&["Wake through the admitted gate"]);
    e.claim_gate(&id);
    let binary = assert_cmd::cargo::cargo_bin("trk");
    let wake = e.repo().join("wake-record");
    e.configure(|config| {
        config["launcher"]["profiles"]["gate-fixture"] = toml::Value::try_from(json!({
            "exists": ["true"],
            "send": ["sh", "-c", "\"$1\" --json show \"$2\" > \"$3\" && echo once >> \"$4\"",
                "wake", binary, id, e.repo().join("wake-read.json"), wake],
        }))
        .unwrap();
    });
    e.wait_gate(
        &id,
        &format!(
            "touch \"$TRK_REPO/started\"; \
         while [ ! -f \"$TRK_REPO/release\" ]; do sleep 0.02; done; \
         if '{binary}' --json server stop --force > \"$TRK_REPO/nested-stop.json\"; then exit 1; fi; \
         '{binary}' --json show \"$TRK_ISSUE\" > \"$TRK_REPO/handler-read.json\"",
            binary = binary.display(),
        ),
        &[],
    );
    queue_enabled(&e, true);
    e.ok(&["server", "start"]);
    check_wait_until("trusted handler entering", || {
        e.repo().join("started").exists()
    });
    let pid = e.ok(&["queue", "status"])["supervisor"]["pid"]
        .as_i64()
        .unwrap()
        .to_string();
    let lock = std::fs::File::options()
        .write(true)
        .open(e.trk_dir().join("queue-control.lock"))
        .unwrap();
    lock.lock().unwrap();
    let mut start = QueueCommand(
        e.std_cmd()
            .args(["--json", "queue", "start", "--no-gc"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap(),
    );
    check_wait_until("queue start admitted behind the control lock", || {
        let processes = StdCommand::new("ps")
            .args(["-ax", "-o", "ppid=,command="])
            .output()
            .unwrap();
        assert!(processes.status.success());
        String::from_utf8_lossy(&processes.stdout)
            .lines()
            .any(|line| {
                line.split_whitespace().next() == Some(pid.as_str())
                    && line.ends_with(" server request")
            })
    });
    let mut stop = queue_stop_client(&e, false);
    check_wait_until("graceful stop before handler reentry", || {
        e.ok(&["server", "status"])["shutdown"]["force"] == false
    });
    let observation = std::fs::File::options()
        .write(true)
        .open(e.trk_dir().join("server/workers"))
        .unwrap();
    drop(lock);
    let request = stop_receipt(&mut start);
    assert_eq!(request["deferred"], true);
    assert_eq!(request["adopted"], false);
    assert_eq!(request["supervisor_pid"], Value::Null);

    // Check the heartbeat while the gate still holds the drain, but not
    // while holding the control lock: both intervals can be five seconds.
    let expired = std::time::SystemTime::now() - Duration::from_secs(60);
    observation.set_modified(expired).unwrap();
    check_wait_until(
        "idle coordinator renewing its owned observation during drain",
        || observation.metadata().unwrap().modified().unwrap() > expired + Duration::from_secs(30),
    );
    std::fs::write(e.repo().join("release"), "").unwrap();
    assert_eq!(stop_receipt(&mut stop), json!({"running":false}));
    assert!(!e.trk_dir().join("server/api.sock").exists());
    for name in ["handler-read.json", "wake-read.json"] {
        let output: Value =
            serde_json::from_slice(&std::fs::read(e.repo().join(name)).unwrap()).unwrap();
        assert_eq!(output["data"]["id"], id, "{name}: {output}");
    }
    assert_eq!(std::fs::read_to_string(wake).unwrap(), "once\n");
    let nested: Value =
        serde_json::from_slice(&std::fs::read(e.repo().join("nested-stop.json")).unwrap()).unwrap();
    assert_eq!(nested["error"]["code"], "busy");
    assert!(
        nested["error"]["message"]
            .as_str()
            .unwrap()
            .contains("admitted task")
    );
    let store = trk_core::Store::open_read_only(
        &e.trk_dir().join("trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    let restored = store.read(None, |c| c.issue(&id)).unwrap();
    assert_eq!(restored.state, trk_core::model::State::Claimed);
}

#[test]
fn server_shutdown_drains_automatic_cleanup_and_its_terminal_probe() {
    let e = Env::new();
    let id = e.create(&["Terminal to clean up"]);
    e.claim_gate(&id);
    let binary = assert_cmd::cargo::cargo_bin("trk");
    let entered = e.repo().join("gc-probe-entered");
    let release = e.repo().join("gc-probe-release");
    let closed = e.repo().join("gc-terminal-closed");
    e.configure(|config| {
        config["queue"]["gc"] = true.into();
        config["queue"]["gc_grace"] = "0s".into();
        config["launcher"]["profiles"]["gate-fixture"] = toml::Value::try_from(json!({
            "exists": ["sh", "-c",
                "touch \"$1\"; while [ ! -f \"$2\" ]; do sleep 0.02; done; \"$3\" --json show \"$4\" > /dev/null",
                "exists", entered, release, binary, id],
            "close": ["sh", "-c", "echo once >> \"$1\"", "close", closed],
        })).unwrap();
    });
    e.ok(&["close", &id]);
    queue_enabled(&e, true);
    e.ok(&["server", "start"]);
    check_wait_until("automatic cleanup entering a terminal probe", || {
        entered.exists()
    });
    let mut stop = queue_stop_client(&e, false);
    check_wait_until(
        "shutdown before the terminal probe's dependent CLI call",
        || e.ok(&["server", "status"])["shutdown"]["force"] == false,
    );
    std::fs::write(&release, "").unwrap();
    assert_eq!(stop_receipt(&mut stop), json!({"running":false}));
    assert_eq!(std::fs::read_to_string(closed).unwrap(), "once\n");
}

fn wait_for_terminal_stop_progress(terminal: &mut std::fs::File) {
    let mut transcript = Vec::new();
    check_wait_until("JSON stop to show progress on its terminal stderr", || {
        let mut chunk = [0; 512];
        while let Ok(n @ 1..) = terminal.read(&mut chunk) {
            transcript.extend_from_slice(&chunk[..n]);
        }
        let text = String::from_utf8_lossy(&transcript);
        text.contains("2 active gate(s)") && text.contains("trk server stop --force")
    });
}

fn queue_stop_client(e: &Env, force: bool) -> QueueCommand {
    let mut command = e.std_cmd();
    command.args(["--json", "server", "stop"]);
    if force {
        command.arg("--force");
    }
    QueueCommand(
        command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap(),
    )
}

fn stop_receipt(child: &mut QueueCommand) -> Value {
    check_wait_until("shutdown client to exit", || {
        child.0.try_wait().unwrap().is_some()
    });
    let mut stdout = String::new();
    let mut stderr = String::new();
    child
        .0
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();
    child
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(child.0.wait().unwrap().success(), "{stdout}\n{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["ok"], true);
    value["data"].clone()
}

#[test]
fn server_shutdown_force_interrupts_checks_initially_and_during_drain() {
    for overlap in [false, true] {
        let e = Env::new();
        let interrupted = e.waiting(
            "Interrupt and reconcile without replay",
            "echo once >> \"$TRK_REPO/started\"; echo $$ > \"$TRK_REPO/gate-pgid\"; \
             while [ ! -f \"$TRK_REPO/release\" ]; do sleep 0.02; done; \
             touch \"$TRK_REPO/unexpected-completion\"; exit 75",
        );
        let previous = e.waiting("Durable prior outcome", "exit 75");
        e.at(
            &jiff::Timestamp::now().to_string(),
            &["queue", "run", &previous, "--no-gc"],
        );
        let committed = e.ok(&["show", &previous])["waiting"]["result"].clone();
        assert_eq!(committed["evidence"]["observation"]["outcome"], "pending");
        queue_enabled(&e, true);
        e.ok(&["server", "start"]);
        let mut group = None;
        check_wait_until("server gate process group", || {
            group = std::fs::read_to_string(e.repo().join("gate-pgid"))
                .ok()
                .and_then(|pid| pid.trim().parse().ok());
            group.is_some()
        });
        let mut graceful = overlap.then(|| {
            let mut child = queue_stop_client(&e, false);
            check_wait_until("graceful stop to enter drain", || {
                let status = e.ok(&["server", "status"]);
                status["shutdown"]["force"] == false
            });
            assert!(child.0.try_wait().unwrap().is_none());
            child
        });
        assert_eq!(
            stop_receipt(&mut queue_stop_client(&e, true)),
            json!({"running":false})
        );
        if let Some(child) = &mut graceful {
            assert_eq!(stop_receipt(child), json!({"running":false}));
        }
        check_wait_until("interrupted group to terminate", || {
            !check_group_alive(group.unwrap())
        });
        assert!(!e.trk_dir().join("server/api.sock").exists());
        let offline = e.ok(&["server", "status"]);
        assert_eq!(offline["running"], false);
        assert_eq!(offline["automation"]["queue"]["enabled"], true);
        std::fs::write(e.repo().join("release"), "").unwrap();
        e.ok(&["server", "start"]);
        check_wait_until("restart to reconcile the interrupted attempt", || {
            e.ok(&["show", &interrupted])["state"] == "open"
        });
        assert_eq!(e.ok(&["show", &previous])["waiting"]["result"], committed);
        assert_eq!(
            std::fs::read_to_string(e.repo().join("started")).unwrap(),
            "once\n"
        );
        assert!(!e.repo().join("unexpected-completion").exists());
        e.ok(&["server", "stop"]);
    }
}

#[test]
fn lifecycle_graceful_stop_targets_idle_unmanaged_watch_but_not_manual_pass() {
    let e = Env::new();
    let mut watch = manual_queue(&e);
    queue_state(&e, "unmanaged");
    assert_eq!(e.ok(&["queue", "stop"])["outcome"], "stopped");
    assert!(watch.wait().success());
    assert_eq!(e.ok(&["queue", "stop"])["outcome"], "stopped");

    let id = e.waiting(
        "independent pass",
        "touch \"$TRK_REPO/manual-active\"; \
        while [ ! -f \"$TRK_REPO/manual-release\" ]; do sleep 0.02; done; exit 75",
    );
    let mut pass = CheckRunner::spawn(&e);
    check_wait_until("one-shot check to start", || {
        e.repo().join("manual-active").exists()
    });
    assert_eq!(e.ok(&["queue", "stop"])["outcome"], "stopped");
    assert!(pass.child.try_wait().unwrap().is_none());
    std::fs::write(e.repo().join("manual-release"), "").unwrap();
    assert!(pass.wait().success());
    assert_eq!(
        e.ok(&["show", &id])["waiting"]["result"]["evidence"]["observation"]["outcome"],
        "pending"
    );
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
        assert_eq!(queue_state(&e, "draining")["enabled"], false);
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
    let forced = e.ok(&["queue", "stop", "--force"]);
    assert_eq!(forced["outcome"], "remote");
    assert!(innocent.child.try_wait().unwrap().is_none());
    assert_eq!(queue_state(&e, "draining")["runner"], remote["runner"]);
}

#[test]
fn lifecycle_start_and_stop_require_human_without_mutating_intent() {
    let e = Env::new();
    let _cleanup = DetachedQueue::new(&e);
    for args in [&["start"][..], &["stop"], &["run", "--watch", "1s"]] {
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
    use std::fmt::Write as _;
    let e = Env::new();
    let log = e.trk_dir().join("queue.log");
    let mut contents = String::new();
    for line in 0..25 {
        writeln!(contents, "line-{line}").unwrap();
    }
    std::fs::write(&log, &contents).unwrap();
    for (args, first) in [
        (vec!["queue", "log"], 5),
        (vec!["queue", "log", "-n", "2"], 23),
        (vec!["queue", "log", "--lines", "0"], 25),
    ] {
        let output = e.cmd().args(args).output().unwrap();
        assert!(output.status.success());
        let expected = contents
            .split_inclusive('\n')
            .skip(first)
            .collect::<String>();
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
fn server_watch_registers_behind_a_one_shot_without_replaying_its_gate() {
    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    let first = e.waiting("one shot", "echo once >> \"$TRK_REPO/first\"; while [ ! -f \"$TRK_REPO/release\" ]; do sleep 0.02; done");
    let second = e.waiting("scheduled", "echo scheduled >> \"$TRK_REPO/second\"");
    let mut cmd = e.std_cmd();
    cmd.args(["--json", "queue", "run", &first, "--no-gc"]);
    std::thread::scope(|scope| {
        let pass = scope.spawn(move || queue_output(&mut cmd, QUEUE_COMMAND_TIMEOUT).unwrap());
        check_wait_until("one-shot gate to own the pass", || {
            e.repo().join("first").exists()
        });
        let start = cleanup.start(&["queue", "start", "--no-gc"]);
        assert!(start["pid"].is_number(), "{start}");
        assert_eq!(start["pid"], start["supervisor_pid"]);
        assert!(!e.repo().join("second").exists());
        std::fs::write(e.repo().join("release"), "").unwrap();
        let result = pass.join().unwrap();
        assert!(result.status.success(), "{result:?}");
    });
    check_wait_until("scheduler to pick up the remaining wait", || {
        e.ok(&["show", &second])["state"] == "open"
    });
    assert_eq!(
        std::fs::read_to_string(e.repo().join("first")).unwrap(),
        "once\n"
    );
    assert_eq!(
        std::fs::read_to_string(e.repo().join("second")).unwrap(),
        "scheduled\n"
    );
}

#[test]
fn local_start_resumes_due_gate_without_delegating_control() {
    for (crash, args) in [
        (false, &["server", "start", "--json"][..]),
        (true, &["list", "--json"]),
        (false, &["dashboard", "--no-open", "--format", "pretty"]),
    ] {
        let e = Env::new();
        let cleanup = DetachedQueue::new(&e);
        let id = e.create(&["Due while offline"]);
        e.claim_gate(&id);
        let gate = e.gate(&id, "echo ran >> \"$TRK_REPO/calls\"");
        let manual = e.create(&["human decision"]);
        e.claim_gate(&manual);
        e.ok(&["wait", &manual, "--reason", "manual"]);
        let started = cleanup.start(&["queue", "start", "--pause", "1h", "--no-gc"]);
        let pid = started["pid"].as_i64().unwrap();
        let before = queue_state(&e, "running");
        if crash {
            assert!(check_signal(pid, "-KILL"));
            check_wait_until("crashed server to exit", || !check_group_alive(pid));
        } else {
            e.ok(&["server", "stop"]);
        }
        e.ok(&["wait", &id, "--gate", &gate, "--reason", "while offline"]);
        assert_eq!(queue_state(&e, "down")["enabled"], true);
        assert_eq!(e.ok(&["server", "status"])["running"], false);
        assert!(!e.repo().join("calls").exists());

        let mut agent = e.std_cmd();
        agent.env("TRK_ACTOR", "agent:omp:reader").args(args);
        let result = queue_output(&mut agent, QUEUE_COMMAND_TIMEOUT).unwrap();
        assert!(result.status.success(), "{args:?}: {result:?}");
        // Don't let a subsequent tracking read cause the restart under test.
        check_wait_until("automatic gate execution", || {
            e.repo().join("calls").exists()
        });
        let live = queue_state(&e, "running");
        assert_ne!(live["runner"]["pid"], pid);
        assert_eq!(live["runner"]["pid"], live["supervisor"]["pid"]);
        assert_eq!(live["runner"]["pause_seconds"], 3600);
        for field in ["enabled", "set_by", "set_at"] {
            assert_eq!(live[field], before[field]);
        }
        let log = e.ok(&["log", &id]);
        let attempts: Vec<_> = log
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["payload"]["gate_attempt"].is_object())
            .collect();
        assert_eq!(attempts.len(), 1, "{log}");
        assert_eq!(attempts[0]["actor"], before["set_by"]);
        for control in [["dashboard", "--revive-queue"], ["queue", "stop"]] {
            let denied = e
                .cmd()
                .env("TRK_ACTOR", "agent:omp:reader")
                .arg("--json")
                .args(control)
                .output()
                .unwrap();
            assert!(!denied.status.success());
            let error: Value = serde_json::from_slice(&denied.stdout).unwrap();
            assert_eq!(error["error"]["code"], "not_permitted");
        }
        assert_eq!(e.ok(&["show", &id])["state"], "open");
        assert_eq!(e.ok(&["show", &manual])["waiting"]["kind"], "manual");
        assert_eq!(
            std::fs::read_to_string(e.repo().join("calls")).unwrap(),
            "ran\n"
        );
        assert_eq!(e.ok(&["queue", "run", "--all"])["results"], json!([]));
    }
}

fn fail_watch(e: &Env, cleanup: &DetachedQueue<'_>) -> Value {
    e.waiting(
        "fatal pass bookkeeping",
        "while [ ! -f \"$TRK_REPO/release\" ]; do sleep 0.02; done; exit 75",
    );
    cleanup.start(&["queue", "start", "--no-gc"]);
    queue_state(e, "working");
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
    assert_eq!(state["last_failure"]["exit"], Value::Null);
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
    state
}

#[test]
fn lifecycle_server_force_stop_cleans_up_the_verified_group_and_leaves_intent_down() {
    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    let id = e.waiting("interrupt during shutdown", STUBBORN_CHECK);
    cleanup.start(&["queue", "start", "--no-gc"]);
    check_wait_until("the signal-resistant descendant", || {
        e.repo().join("check-child").exists()
    });
    let pgid = std::fs::read_to_string(e.repo().join("check-shell"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(
        stop_receipt(&mut queue_stop_client(&e, true)),
        json!({"running":false})
    );
    assert!(!check_group_alive(pgid));
    let down = queue_state(&e, "down");
    assert_eq!(down["last_failure"], Value::Null);
    let queue = e.ok(&["queue", "list"]);
    assert_eq!(queue["issues"][0]["id"], id);
    assert!(queue["lock"].is_null());
    assert_eq!(e.ok(&["server", "status"])["running"], false);
}

#[test]
fn lifecycle_failed_watch_restarts_and_retains_durable_failure() {
    let e = Env::new();
    let cleanup = DetachedQueue::new(&e);
    let restarting = fail_watch(&e, &cleanup);
    let pid = &restarting["supervisor"]["pid"];
    assert_eq!(restarting["runner"], Value::Null);
    let failure = &restarting["last_failure"];
    assert_eq!(failure["signal"], Value::Null);
    assert_eq!(failure["exit"], Value::Null);
    assert_eq!(failure["consecutive_failures"], 1);
    assert_ne!(failure["message"].as_str().unwrap(), "");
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
    assert_eq!(dashboard["queue"]["supervisor"]["pid"], *pid);
    let adopted = e.ok(&["queue", "start", "--no-gc"]);
    assert_eq!(adopted["adopted"], true);
    assert_eq!(adopted["pid"], Value::Null);
    assert_eq!(adopted["supervisor_pid"], *pid);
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
    e.ok(&["server", "stop"]);
    e.ok(&["server", "start"]);
    let resumed = queue_state(&e, "restarting");
    assert_eq!(resumed["last_failure"], *failure);
    assert_ne!(resumed["supervisor"]["pid"], *pid);
    let pid = &resumed["supervisor"]["pid"];
    // The shared helper's ten-second deadline is too tight for production backoff.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let replacement = loop {
        let state = e.ok(&["queue", "status"]);
        if state["status"] == "running" && state["runner"]["pid"] == *pid {
            break state;
        }
        assert!(std::time::Instant::now() < deadline, "{state}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let registered = replacement["runner"]["started_at"]
        .as_str()
        .unwrap()
        .parse::<jiff::Timestamp>()
        .unwrap();
    assert!(registered >= retry);
    assert_eq!(replacement["supervisor"]["pid"], *pid);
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
        let restarting = fail_watch(&e, &cleanup);
        if stop {
            e.ok(&["queue", "stop"]);
        } else {
            queue_enabled(&e, false);
        }
        check_wait_until("the disabled coordinator to cancel retry", || {
            e.ok(&["queue", "status"])["supervisor"].is_null()
        });
        assert_eq!(e.ok(&["server", "status"])["running"], true);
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
fn lifecycle_missing_installation_releases_queue_without_recreating_files() {
    for missing in ["root", "dir", "db"] {
        let e = Env::new();
        let cleanup = DetachedQueue::new(&e);
        cleanup.start(&["queue", "start", "--no-gc"]);
        let fence = std::fs::File::open(e.trk_dir().join("queue-runner.lock")).unwrap();
        assert!(fence.try_lock().is_err());
        let path = match missing {
            "root" => e.repo(),
            "dir" => e.trk_dir(),
            "db" => e.trk_dir().join("trk.db"),
            _ => unreachable!(),
        };
        let saved = e.dir.path().join("removed-project-state");
        std::fs::rename(&path, &saved).unwrap();
        check_wait_until("scheduler to release its fence", || {
            fence.try_lock().is_ok()
        });
        assert!(!path.exists(), "{missing} must not be recreated");
        std::fs::rename(saved, path).unwrap();
    }
}
