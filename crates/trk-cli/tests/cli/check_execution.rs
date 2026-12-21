use super::*;

#[test]
fn queue_conditions_do_not_inherit_invoking_run_authority() {
    let e = Env::new();
    let id = e.waiting(
        "Independent condition authority",
        "test \"${TRK_RUN_ID+set}\" != set && test \"${TRK_AUTHORITY_GENERATION+set}\" != set",
    );
    let output = e
        .cmd()
        .env("TRK_RUN_ID", "unrelated-ended-run")
        .env("TRK_AUTHORITY_GENERATION", "99")
        .args(["--json", "queue", "run", &id, "--no-gc"])
        .output()
        .unwrap();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{result}");
    assert_eq!(result["data"]["results"][0]["result"], "pass_reopened");
    assert_eq!(e.ok(&["show", &id])["state"], "open");
}

#[test]
fn waiting_on_a_human_has_no_check() {
    let e = Env::new();
    let id = e.create(&["Pick a database"]);
    e.err(&["wait", &id, "-r", "which one?"], 4, "invalid_state");
    e.claim_gate(&id);
    e.err(&["wait", &id], 4, "invalid_field");
    for options in [
        vec!["--every", "1m"],
        vec!["--on-pass", "close"],
        vec!["--on-pass", "wake"],
    ] {
        let mut args = vec!["wait", &id, "--reason", "decision"];
        args.extend(options);
        e.err(&args, 2, "bad_args");
        assert_eq!(e.ok(&["show", &id])["state"], "claimed");
    }
    let v = e.ok(&["wait", &id, "-r", "SQLite or Dolt?"]);
    assert_eq!(v["waiting"]["kind"], "manual");
    assert!(v["waiting"].get("condition").is_none());
    assert_eq!(v["derived"]["due"], false);
    assert_eq!(
        e.ok(&["queue", "run", "--all"])["results"]
            .as_array()
            .unwrap()
            .as_slice(),
        [] as [serde_json::Value; 0]
    );
    e.err(&["queue", "run", &id], 4, "invalid_state");
    e.err(&["claim", &id], 4, "invalid_state");
    // A human replaces the wait with a check, or answers and reopens.
    let v = e.wait_gate(&id, "exit 75", &["-r", "now automated"]);
    assert_eq!(v["waiting"]["kind"], "gated");
    assert_eq!(v["waiting"]["schedule"]["interval_seconds"], 300);
    assert_eq!(e.ok(&["reopen", &id, "-m", "SQLite"])["state"], "open");
}

#[test]
fn a_check_that_runs_too_long_is_killed() {
    let e = Env::new();
    e.configure(|config| {
        config["queue"]["timeout"] = "1s".into();
    });
    let id = e.waiting("hangs", STUBBORN_CHECK);
    let t = std::time::Instant::now();
    let r = e.ok(&["queue", "run"]);
    assert!(t.elapsed().as_secs() < 15, "the check was not killed");
    assert_eq!(r["results"][0]["result"], "failed");
    assert_eq!(r["results"][0]["timed_out"], true);
    let v = e.ok(&["show", &id]);
    assert_eq!(v["state"], "open");
    assert_eq!(v["gate_result"]["evidence"]["kind"], "runner_error");
    assert_eq!(v["gate_result"]["evidence"]["error"]["code"], "timeout");
    let group = std::fs::read_to_string(e.repo().join("check-shell"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let descendant = std::fs::read_to_string(e.repo().join("check-child"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(!check_group_alive(group), "a check survived timeout");
    assert!(trk_core::system::process_identity(descendant).is_none());
}

#[test]
fn only_one_check_runs_at_a_time() {
    let e = Env::new();
    let id = e.waiting(
        "slow merge",
        "echo $$ > \"$TRK_REPO/check-shell\"; \
         while [ ! -f \"$TRK_REPO/check-release\" ]; do sleep 0.02; done; exit 75",
    );
    let mut first = CheckRunner::spawn(&e);
    let pgid = first.ready();

    // A broken lock must fail through a side effect, not hang a second runner
    // on the first command's readiness gate.
    e.wait_gate(
        &id,
        "echo second > \"$TRK_REPO/check-second\"; exit 75",
        &[],
    );
    assert_check_busy(&e, first.child.id(), pgid);
    let refused = e.err(&["queue", "unlock"], 4, "invalid_state");
    assert_eq!(refused["holder"]["pid"], first.child.id());
    assert!(!e.repo().join("check-second").exists());
    std::fs::write(e.repo().join("check-release"), "").unwrap();
    assert!(first.wait().success());
    assert_eq!(e.ok(&["whoami"])["queue_running"], Value::Null);
    assert_eq!(
        e.ok(&["queue", "run", "--all"])["results"][0]["result"],
        "retry"
    );
    assert!(e.repo().join("check-second").exists());
}

fn check_interruption(signal: &str) {
    let e = Env::new();
    let id = e.waiting("interrupted check", STUBBORN_CHECK);
    let before = e.ok(&["show", &id]);
    let mut runner = CheckRunner::spawn(&e);
    let pgid = runner.ready();
    let owned = fixture_process::capture(&[pgid, runner.descendant_ready()]);
    runner.signal(signal);
    runner.wait();
    assert!(
        !check_group_alive(pgid),
        "a check descendant survived {signal}"
    );
    fixture_process::assert_exited(&owned);
    let after = e.ok(&["show", &id]);
    assert_eq!(after["state"], "waiting");
    assert_eq!(after["waiting"], before["waiting"]);
    assert!(after["waiting"].get("result").is_none());
    assert_eq!(e.ok(&["whoami"])["queue_running"], Value::Null);

    e.wait_gate(
        &id,
        "echo second > \"$TRK_REPO/check-second\"; exit 75",
        &[],
    );
    assert_eq!(
        e.ok(&["queue", "run", "--all"])["results"][0]["result"],
        "retry"
    );
    assert!(e.repo().join("check-second").exists());
}

#[test]
fn check_sigint_cleans_up_without_recording_a_result() {
    check_interruption("-INT");
}

#[test]
fn check_sigterm_cleans_up_without_recording_a_result() {
    check_interruption("-TERM");
}

#[test]
fn check_sighup_cleans_up_without_recording_a_result() {
    check_interruption("-HUP");
}

#[test]
fn check_sigkill_keeps_ownership_until_the_old_group_is_gone() {
    let e = Env::new();
    let id = e.waiting("crashed check", STUBBORN_CHECK);
    let mut before = e.ok(&["show", &id]);
    let mut runner = CheckRunner::spawn(&e);
    let pgid = runner.ready();
    runner.descendant_ready();
    runner.signal("-KILL");
    assert!(!runner.wait().success());
    assert!(check_group_alive(pgid));
    let mut after = e.ok(&["show", &id]);
    assert_eq!(after["state"], "waiting");
    // The durable wait is unchanged, but the surviving group now fences
    // admission even though the coordinator is no longer a live runner.
    let mut blockers = before["waiting"]["admission"]["blockers"].take();
    blockers.as_array_mut().unwrap().push(serde_json::json!({
        "kind": "recovery", "key": "global", "holders": [&id],
    }));
    assert_eq!(after["waiting"]["admission"]["blockers"].take(), blockers);
    assert_eq!(after["waiting"], before["waiting"]);

    e.wait_gate(
        &id,
        "echo second > \"$TRK_REPO/check-second\"; exit 75",
        &[],
    );
    assert_check_busy(&e, runner.child.id(), pgid);
    e.err(&["queue", "unlock"], 4, "invalid_state");
    assert!(!e.repo().join("check-second").exists());

    // Let the original shell reap its descendant itself. Recovery must not
    // depend on how quickly init happens to reap orphaned background children.
    std::fs::write(e.repo().join("check-child-release"), "").unwrap();
    check_wait_until("the crashed runner's check group to finish", || {
        !check_group_alive(pgid)
    });
    let recovered = e.ok(&["queue", "run", "--all"]);
    assert_eq!(recovered["busy"], false, "{recovered:#}");
    assert_eq!(recovered["results"][0]["result"], "retry");
    assert!(e.repo().join("check-second").exists());
    assert_eq!(e.ok(&["whoami"])["queue_running"], Value::Null);
}

#[test]
fn check_survives_a_crashed_runner_but_not_its_fixture() {
    let e = Env::new();
    e.waiting("runner crash without a release write", STUBBORN_CHECK);
    let mut runner = CheckRunner::spawn(&e);
    let group = runner.ready();
    let owned = fixture_process::capture(&[group, runner.descendant_ready()]);
    runner.signal("-KILL");
    assert!(!runner.wait().success());
    assert!(
        check_group_alive(group),
        "check did not survive runner crash"
    );

    // No runner remains to signal the check or reap its direct shell.
    // Closing the fixture still lets the shell reap the stubborn child.
    drop(runner);
    drop(e);
    fixture_process::assert_exited(&owned);
}

#[test]
fn check_shell_exit_cleans_up_surviving_descendants_before_release() {
    let e = Env::new();
    let check = STUBBORN_CHECK.replace(
        "child=$!; wait \"$child\"; exit 75",
        "while [ ! -f \"$TRK_REPO/check-release\" ]; do sleep 0.02; done; exit 75",
    );
    let id = e.waiting("background check", &check);
    let mut runner = CheckRunner::spawn(&e);
    let pgid = runner.ready();
    runner.descendant_ready();
    e.wait_gate(
        &id,
        "echo second > \"$TRK_REPO/check-second\"; exit 75",
        &[],
    );
    assert_check_busy(&e, runner.child.id(), pgid);
    assert!(!e.repo().join("check-second").exists());
    std::fs::write(e.repo().join("check-release"), "").unwrap();
    assert!(runner.wait().success());
    assert!(
        !check_group_alive(pgid),
        "the background check survived release"
    );
    assert_eq!(e.ok(&["show", &id])["state"], "waiting");
    assert_eq!(e.ok(&["whoami"])["queue_running"], Value::Null);
    assert_eq!(
        e.ok(&["queue", "run", "--all"])["results"][0]["result"],
        "retry"
    );
    assert!(e.repo().join("check-second").exists());
}
