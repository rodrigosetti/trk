use super::*;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;

/// Never replace Cargo's executable: each test installs its own private copy.
/// The replacement records the exec boundary, then installs and execs another
/// copy of the exact same build (and therefore the same semantic version).
struct Installation {
    binary: PathBuf,
    replacement: PathBuf,
    output: PathBuf,
    stderr: PathBuf,
}

impl Installation {
    fn new(e: &Env) -> Self {
        let binary = e.dir.path().join("installed-trk");
        let next = e.dir.path().join("next-trk");
        let replacement = e.dir.path().join("replacement");
        let cargo_binary = assert_cmd::cargo::cargo_bin("trk");
        std::fs::copy(&cargo_binary, &binary).unwrap();
        std::fs::copy(&cargo_binary, &next).unwrap();
        let script = format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf '%s\\0' \"$@\" > restart-args\n\
             echo $$ > restart-pid\n\
             '{cargo}' --json whoami > restart-lock.json\n\
             test ! -f check-second\n\
             mv '{next}' '{binary}'\n\
             touch restart-ready\n\
             IFS= read -r token && test \"$token\" = run || exit 1\n\
             touch restarted\n\
             exec '{binary}' \"$@\"\n",
            cargo = cargo_binary.display(),
            next = next.display(),
            binary = binary.display(),
        );
        std::fs::write(&replacement, script).unwrap();
        std::fs::set_permissions(&replacement, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            binary,
            replacement,
            output: e.dir.path().join("runner-output"),
            stderr: e.dir.path().join("runner-stderr"),
        }
    }

    fn spawn(&self, e: &Env, args: &[&str]) -> CheckRunner {
        let mut command = StdCommand::new(&self.binary);
        command
            .args(args)
            // Even a preexisting non-UTF8 handoff variable must be preserved.
            .env(
                "_TRK_CHECK_RESTART",
                std::ffi::OsString::from_vec(vec![0xff, b'x']),
            )
            .stdin(Stdio::piped())
            .stdout(std::fs::File::create(&self.output).unwrap())
            .stderr(std::fs::File::create(&self.stderr).unwrap());
        CheckRunner::spawn_command(e, command)
    }

    fn replace(&self) {
        std::fs::rename(&self.replacement, &self.binary).unwrap();
    }

    fn wait_for_handoff(&self, e: &Env, runner: &mut CheckRunner) {
        let ready = e.repo().join("restart-ready");
        check_wait_until("the replacement to reach the restart handoff", || {
            let status = runner.child.try_wait().unwrap();
            assert!(
                status.is_none(),
                "runner exited before the restart handoff: {status:?}\nstderr: {}",
                std::fs::read_to_string(&self.stderr).unwrap()
            );
            ready.exists()
        });
    }

    fn resume(runner: &mut CheckRunner) {
        runner
            .child
            .stdin
            .take()
            .unwrap()
            .write_all(b"run\n")
            .unwrap();
    }

    fn assert_restart(&self, e: &Env, runner: &CheckRunner, args: &[&str]) {
        let pid = std::fs::read_to_string(e.repo().join("restart-pid")).unwrap();
        assert_eq!(
            pid.trim(),
            runner.child.id().to_string(),
            "must exec, not spawn"
        );
        let recorded_args = std::fs::read(e.repo().join("restart-args")).unwrap();
        let expected: Vec<u8> = args.iter().flat_map(|s| s.bytes().chain([0])).collect();
        assert_eq!(recorded_args, expected);
        let lock: Value =
            serde_json::from_slice(&std::fs::read(e.repo().join("restart-lock.json")).unwrap())
                .unwrap();
        assert_eq!(lock["data"]["queue_running"], Value::Null);
        let stderr = std::fs::read_to_string(&self.stderr).unwrap();
        assert_eq!(stderr.matches("executable updated").count(), 1, "{stderr}");
        assert!(stderr.contains("restarting"), "{stderr}");
        assert!(stderr.contains(&*self.binary.to_string_lossy()), "{stderr}");
    }
}

fn active_restart(exit: i32, targeted: bool) {
    let e = Env::new();
    let command = STUBBORN_CHECK.replace(
        "child=$!; wait \"$child\"; exit 75",
        &format!(
            "echo \"$TRK_ISSUE\" >> \"$TRK_REPO/executions\"; \
             while [ ! -f \"$TRK_REPO/check-release\" ]; do sleep 0.02; done; \
             echo active-output; exit {exit}"
        ),
    );
    let first = e.waiting("installs a new trk", &command);
    e.ok(&["edit", &first, "-p", "P0"]);
    let second = e.waiting(
        "must use the new executable",
        "test -f \"$TRK_REPO/restarted\" || exit 42; \
         echo \"$TRK_ISSUE\" >> \"$TRK_REPO/executions\"; \
         printf '%s' \"$_TRK_CHECK_RESTART\" > \"$TRK_REPO/restart-env\"; \
         touch \"$TRK_REPO/check-second\"",
    );
    let install = Installation::new(&e);
    let args = [
        "--json",
        "--as",
        "human:restart@example.com",
        "queue",
        "run",
        if targeted { &first } else { "--all" },
    ];
    let mut runner = install.spawn(&e, &args);
    let pgid = runner.ready();
    runner.descendant_ready();
    install.replace();
    assert_check_busy(&e, runner.child.id(), pgid);
    assert_eq!(std::fs::read(&install.stderr).unwrap(), b"");
    assert!(
        !e.repo().join("restart-ready").exists(),
        "restarted during a check"
    );
    std::fs::write(e.repo().join("check-release"), "").unwrap();
    // Gate cleanup and the resumed pass each get a bounded wait. The pipe
    // keeps the replacement parked until we have observed the exec boundary.
    install.wait_for_handoff(&e, &mut runner);
    assert!(!check_group_alive(pgid), "descendant survived re-exec");
    assert!(!e.repo().join("check-second").exists());
    Installation::resume(&mut runner);
    assert!(runner.wait().success());
    install.assert_restart(&e, &runner, &args);

    let response: Value = serde_json::from_slice(&std::fs::read(&install.output).unwrap()).unwrap();
    assert_eq!(response["ok"], true, "{response:#}");
    let results = response["data"]["results"].as_array().unwrap();
    assert_eq!(results.len(), if targeted { 1 } else { 2 });
    assert_eq!(results[0]["issue"], first);
    assert_eq!(results[0]["exit"], if exit == 3 { 1 } else { exit });
    assert_eq!(
        results[0]["result"],
        match exit {
            0 => "pass_reopened",
            75 => "retry",
            _ => "failed",
        }
    );
    if exit == 3 {
        assert!(
            results[0]["output"]
                .as_str()
                .unwrap()
                .contains("active-output")
        );
        assert_eq!(e.ok(&["show", &first])["state"], "open");
    } else if exit == 75 {
        let issue = e.ok(&["show", &first]);
        assert_eq!(
            issue["waiting"]["result"]["evidence"]["observation"]["outcome"],
            "pending"
        );
        assert_eq!(issue["waiting"]["next_run_at"], "2026-11-20T10:05:00Z");
    } else {
        assert_eq!(e.ok(&["show", &first])["state"], "open");
    }
    let executions = std::fs::read_to_string(e.repo().join("executions")).unwrap();
    let expected = if targeted {
        format!("{first}\n")
    } else {
        format!("{first}\n{second}\n")
    };
    assert_eq!(executions, expected, "completed retry must not run again");
    if targeted {
        assert_eq!(e.ok(&["show", &second])["state"], "waiting");
    } else {
        assert_eq!(results[1]["issue"], second);
        assert_eq!(results[1]["result"], "pass_reopened");
        assert_eq!(
            std::fs::read(e.repo().join("restart-env")).unwrap(),
            [0xff, b'x']
        );
    }
    assert_eq!(e.ok(&["whoami"])["queue_running"], Value::Null);
}

#[test]
fn restart_between_queued_issues_preserves_pass_retry_and_failure() {
    for exit in [0, 75, 3] {
        active_restart(exit, false);
    }
}

#[test]
fn restart_of_explicit_id_does_not_replay_or_reject_completed_issue() {
    for exit in [0, 75, 3] {
        active_restart(exit, true);
    }
}

#[test]
fn abandoned_restart_cleans_up_the_parked_replacement() {
    let e = Env::new();
    let install = Installation::new(&e);
    // Start directly at the replacement boundary to exercise fixture cleanup.
    install.replace();
    let mut runner = install.spawn(&e, &["--json", "whoami"]);
    install.wait_for_handoff(&e, &mut runner);
    let pgid = i64::from(runner.child.id());
    drop(runner);
    assert!(!check_group_alive(pgid), "abandoned replacement survived");
    assert!(!e.repo().join("restarted").exists());
}

#[test]
fn restart_while_watch_is_idle_preserves_emitted_results() {
    let e = Env::new();
    let id = e.waiting(
        "idle watcher",
        "echo $$ > \"$TRK_REPO/check-shell\"; exit 75",
    );
    let install = Installation::new(&e);
    let args = ["queue", "run", "--all", "--watch", "1h"];
    let mut runner = install.spawn(&e, &args);
    runner.ready();
    check_wait_until("the watcher to print its completed result", || {
        std::fs::read_to_string(&install.output).is_ok_and(|s| s.contains("pending → waiting"))
    });
    assert_eq!(std::fs::read(&install.stderr).unwrap(), b"");
    let before_restart = check_watch::snapshot(&e, runner.child.id(), false);
    let next = e.waiting(
        "queued while idle",
        "test -f \"$TRK_REPO/restarted\" || exit 42; \
         printf '%s' \"$_TRK_CHECK_RESTART\" > \"$TRK_REPO/restart-env\"; exit 75",
    );
    install.replace();
    install.wait_for_handoff(&e, &mut runner);
    Installation::resume(&mut runner);
    check_wait_until("the resumed watcher to process newly queued work", || {
        let watcher = e.ok(&["dashboard"])["queue_runner"].clone();
        assert_eq!(watcher["pid"], runner.child.id(), "{watcher}");
        assert_eq!(watcher["started_at"], before_restart["started_at"]);
        assert!(
            watcher["heartbeat_at"]
                .as_str()
                .unwrap()
                .parse::<jiff::Timestamp>()
                .unwrap()
                >= before_restart["heartbeat_at"]
                    .as_str()
                    .unwrap()
                    .parse::<jiff::Timestamp>()
                    .unwrap()
        );
        std::fs::read_to_string(&install.output).is_ok_and(|s| s.contains(&next))
    });
    install.assert_restart(&e, &runner, &args);
    let after_restart = check_watch::snapshot(&e, runner.child.id(), false);
    assert_eq!(after_restart["started_at"], before_restart["started_at"]);
    runner.signal("-INT");
    assert!(!runner.wait().success());
    let output = std::fs::read_to_string(&install.output).unwrap();
    assert_eq!(output.matches(&id).count(), 1, "{output}");
    assert_eq!(output.matches(&next).count(), 1, "{output}");
    assert_eq!(
        std::fs::read(e.repo().join("restart-env")).unwrap(),
        [0xff, b'x']
    );
    assert_eq!(
        e.ok(&["show", &id])["waiting"]["result"]["evidence"]["observation"]["outcome"],
        "pending"
    );
    assert_eq!(e.ok(&["whoami"])["queue_running"], Value::Null);
}
