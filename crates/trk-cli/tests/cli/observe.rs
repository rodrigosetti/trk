use super::*;
use std::process::{Child, Output};
use std::time::{Duration, Instant};

struct Observation(Option<Child>);

impl Observation {
    fn spawn(mut command: StdCommand, target: &str, observer: Option<&str>) -> Self {
        command.args(["--json", "observe", target, "--timeout", "10s"]);
        if let Some(observer) = observer {
            command.args(["--observer", observer]);
        }
        Self(Some(
            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        ))
    }

    fn assert_pending(&mut self) {
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            self.0.as_mut().unwrap().try_wait().unwrap().is_none(),
            "observation ended while its target was still pending"
        );
    }

    fn finish(mut self) -> Output {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.0.as_mut().unwrap().try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "observation did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
        self.0.take().unwrap().wait_with_output().unwrap()
    }

    fn signal(&self, signal: &str) {
        assert!(
            StdCommand::new("kill")
                .args([signal, &self.0.as_ref().unwrap().id().to_string()])
                .status()
                .unwrap()
                .success()
        );
    }
}

impl Drop for Observation {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn envelope(output: &Output, exit: i32) -> Value {
    assert_eq!(
        output.status.code(),
        Some(exit),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid JSON ({error}): {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn success(output: &Output) -> Value {
    let value = envelope(output, 0);
    assert_eq!(value["ok"], true, "{value:#}");
    value["data"].clone()
}

fn failure(output: &Output, exit: i32, code: &str) -> Value {
    let value = envelope(output, exit);
    assert_eq!(value["ok"], false, "{value:#}");
    assert_eq!(value["error"]["code"], code, "{value:#}");
    value["error"].clone()
}

fn snapshot(e: &Env, id: &str) -> Value {
    e.ok(&["show", id, "--with", "notes,events,claims,runs"])
}

fn assert_evidence(e: &Env, id: &str, data: &Value) {
    assert_eq!(data["issue"], id, "{data:#}");
    assert_eq!(
        data["tracker"],
        std::fs::canonicalize(e.trk_dir().join("trk.db"))
            .unwrap()
            .to_str()
            .unwrap(),
        "{data:#}"
    );
    assert_eq!(data["close_reason"], "done", "{data:#}");
    let events = e.ok(&["log", id]);
    assert_eq!(
        data["revision"],
        events.as_array().unwrap().last().unwrap()["seq"],
        "{data:#}"
    );
    assert!(
        data["observed_at"]
            .as_str()
            .is_some_and(|at| !at.is_empty()),
        "{data:#}"
    );
}

fn managed_command(e: &Env, spec: &Value) -> StdCommand {
    let mut command = e.std_cmd();
    command
        .env("TRK_ACTOR", spec["identity"]["actor"].as_str().unwrap())
        .env("TRK_RUN_ID", spec["run_id"].as_str().unwrap());
    command
}

#[test]
fn pending_open_claimed_and_waiting_targets_time_out_without_mutation() {
    let e = Env::new();
    for state in ["open", "claimed", "waiting"] {
        let id = e.create(&[state]);
        if state != "open" {
            e.ok(&["claim", &id, "--as", "agent:omp:pending"]);
        }
        if state == "waiting" {
            e.ok(&[
                "wait",
                &id,
                "--as",
                "agent:omp:pending",
                "--reason",
                "Need a decision",
            ]);
        }
        let before = snapshot(&e, &id);
        assert_eq!(before["state"], state);
        let error = e.err(&["observe", &id, "--timeout", "100ms"], 4, "invalid_state");
        assert_eq!(error["outcome"], "timeout", "{error:#}");
        assert_eq!(snapshot(&e, &id), before);
    }
}

#[test]
fn already_done_returns_current_revision_without_mutation() {
    let e = Env::new();
    let id = e.create(&["Delivered report"]);
    e.ok(&["close", &id, "-m", "Report delivered"]);
    let before = snapshot(&e, &id);
    let data = e.ok(&["observe", &id, "--timeout", "100ms"]);
    assert_evidence(&e, &id, &data);
    assert_eq!(snapshot(&e, &id), before);
}

#[test]
fn short_wait_budget_does_not_hide_the_initial_snapshot() {
    let e = Env::new();
    let id = e.create(&["Already delivered before service startup"]);
    e.ok(&["close", &id]);
    assert_evidence(&e, &id, &e.ok(&["observe", &id, "--timeout", "1ms"]));
    e.err(
        &["observe", &id, "--timeout", "1ms", "--observer", &id],
        4,
        "cycle",
    );
}

#[test]
fn pending_observation_completes_when_target_is_closed_done() {
    let e = Env::new();
    let id = e.create(&["Report in progress"]);
    let mut observation = Observation::spawn(e.std_cmd(), &id, None);
    observation.assert_pending();
    e.ok(&["close", &id, "-m", "Finished report"]);
    let closed = snapshot(&e, &id);
    let data = success(&observation.finish());
    assert_evidence(&e, &id, &data);
    assert_eq!(snapshot(&e, &id), closed);
}

#[test]
fn abandonment_is_not_success_before_or_during_observation() {
    let e = Env::new();
    let id = e.create(&["Abandoned report"]);
    let mut observation = Observation::spawn(e.std_cmd(), &id, None);
    observation.assert_pending();
    e.ok(&["close", &id, "--abandoned"]);
    let closed = snapshot(&e, &id);
    let error = failure(&observation.finish(), 4, "invalid_state");
    assert_eq!(error["outcome"], "abandoned", "{error:#}");
    let error = e.err(&["observe", &id, "--timeout", "100ms"], 4, "invalid_state");
    assert_eq!(error["outcome"], "abandoned", "{error:#}");
    assert_eq!(snapshot(&e, &id), closed);
}

#[test]
fn reopen_invalidates_historical_success_until_a_new_done_revision() {
    let e = Env::new();
    let id = e.create(&["Report requiring another pass"]);
    e.ok(&["close", &id]);
    let first = e.ok(&["observe", &id, "--timeout", "100ms"]);
    assert_evidence(&e, &id, &first);
    e.ok(&["reopen", &id]);
    let reopened = snapshot(&e, &id);
    let error = e.err(&["observe", &id, "--timeout", "100ms"], 4, "invalid_state");
    assert_eq!(error["outcome"], "timeout", "{error:#}");
    assert_eq!(snapshot(&e, &id), reopened);
    let mut observation = Observation::spawn(e.std_cmd(), &id, None);
    observation.assert_pending();
    e.ok(&["close", &id]);
    let second = success(&observation.finish());
    assert_evidence(&e, &id, &second);
    assert!(second["revision"].as_i64().unwrap() > first["revision"].as_i64().unwrap());
}

#[test]
fn target_and_observer_require_exact_existing_local_ids() {
    let e = Env::new();
    let id = e.create(&["Exact target", "--id", "012345"]);
    let partial = &id[..id.len() - 1];
    e.err(&["show", partial], 3, "not_found");
    let before = snapshot(&e, &id);
    for target in [partial, "54321"] {
        e.err(&["observe", target, "--timeout", "100ms"], 3, "not_found");
    }
    for observer in [partial, "54321"] {
        e.err(
            &["observe", &id, "--timeout", "100ms", "--observer", observer],
            3,
            "not_found",
        );
    }
    assert_eq!(snapshot(&e, &id), before);
}

#[test]
fn qualified_targets_and_observers_refuse_cross_project_observation() {
    let e = Env::new();
    let id = e.create(&["Local only"]);
    for qualifier in ["project", "missing-project", ""] {
        let qualified = format!("{qualifier}:{id}");
        e.err(
            &["observe", &qualified, "--timeout", "100ms"],
            2,
            "bad_args",
        );
        e.err(
            &[
                "observe",
                &id,
                "--timeout",
                "100ms",
                "--observer",
                &qualified,
            ],
            2,
            "bad_args",
        );
    }
}

#[test]
fn timeout_requires_a_positive_checked_duration() {
    let e = Env::new();
    let id = e.create(&["Bounded observation"]);
    for timeout in ["0ms", "0s", "never", "18446744073709551615w"] {
        e.err(&["observe", &id, "--timeout", timeout], 2, "bad_args");
    }
}

#[test]
fn self_and_transitive_dependency_observations_are_cycles() {
    let e = Env::new();
    let observer = e.create(&["Observer"]);
    let middle = e.create(&["Middle", "--blocked-by", &observer]);
    let target = e.create(&["Target", "--blocked-by", &middle]);
    let before = [
        snapshot(&e, &observer),
        snapshot(&e, &middle),
        snapshot(&e, &target),
    ];
    for target in [&observer, &middle, &target] {
        e.err(
            &[
                "observe",
                target,
                "--timeout",
                "100ms",
                "--observer",
                &observer,
            ],
            4,
            "cycle",
        );
    }
    assert_eq!(
        [
            snapshot(&e, &observer),
            snapshot(&e, &middle),
            snapshot(&e, &target)
        ],
        before
    );
}

#[test]
fn observing_a_blocker_is_allowed_without_claiming_the_observer() {
    let e = Env::new();
    let target = e.create(&["Dependency"]);
    let observer = e.create(&["Dependent", "--blocked-by", &target]);
    e.ok(&["close", &target]);
    let before = snapshot(&e, &observer);
    let data = e.ok(&[
        "observe",
        &target,
        "--timeout",
        "100ms",
        "--observer",
        &observer,
    ]);
    assert_evidence(&e, &target, &data);
    assert_eq!(snapshot(&e, &observer), before);
}

#[test]
fn duplicate_observers_never_mutate_or_wake_a_waiting_observer() {
    let e = Env::new();
    let target = e.create(&["Shared prerequisite"]);
    let observer = e.create(&["Waiting observer"]);
    e.ok(&["claim", &observer, "--as", "agent:omp:waiting-observer"]);
    e.ok(&[
        "wait",
        &observer,
        "--as",
        "agent:omp:waiting-observer",
        "--reason",
        "Review report",
    ]);
    let before = snapshot(&e, &observer);
    let target_before = snapshot(&e, &target);
    let mut first = Observation::spawn(e.std_cmd(), &target, Some(&observer));
    let mut second = Observation::spawn(e.std_cmd(), &target, Some(&observer));
    first.assert_pending();
    second.assert_pending();
    assert_eq!(snapshot(&e, &observer), before);
    assert_eq!(snapshot(&e, &target), target_before);
    e.ok(&["close", &target]);
    let closed = snapshot(&e, &target);
    let first = success(&first.finish());
    let second = success(&second.finish());
    assert_evidence(&e, &target, &first);
    assert_evidence(&e, &target, &second);
    assert_eq!(first["revision"], second["revision"]);
    assert_eq!(snapshot(&e, &observer), before);
    assert_eq!(snapshot(&e, &target), closed);
}

#[test]
fn opposite_ephemeral_observations_do_not_register_dependency_edges() {
    let e = Env::new();
    let first = e.create(&["First observer"]);
    let second = e.create(&["Second observer"]);
    let before = [snapshot(&e, &first), snapshot(&e, &second)];
    let spawn = |target: &str, observer: &str| {
        e.std_cmd()
            .args([
                "--json",
                "observe",
                target,
                "--timeout",
                "300ms",
                "--observer",
                observer,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first_observation = Observation(Some(spawn(&first, &second)));
    let second_observation = Observation(Some(spawn(&second, &first)));
    for observation in [first_observation, second_observation] {
        let error = failure(&observation.finish(), 4, "invalid_state");
        assert_eq!(error["outcome"], "timeout", "{error:#}");
    }
    assert_eq!([snapshot(&e, &first), snapshot(&e, &second)], before);
}

#[test]
fn interrupt_termination_and_hangup_cancel_without_mutation() {
    let e = Env::new();
    let id = e.create(&["Never completed"]);
    let before = snapshot(&e, &id);
    for signal in ["-INT", "-TERM", "-HUP"] {
        let mut observation = Observation::spawn(e.std_cmd(), &id, None);
        observation.assert_pending();
        observation.signal(signal);
        let error = failure(&observation.finish(), 4, "invalid_state");
        assert_eq!(error["outcome"], "cancelled", "{signal}: {error:#}");
        assert_eq!(snapshot(&e, &id), before);
    }
}

#[test]
fn explicit_tracker_selection_uses_canonical_database_identity_without_fallback() {
    let local = Env::new();
    let selected = Env::new();
    let local_id = local.create(&["Wrong tracker"]);
    let mut selected_id = selected.create(&["Selected tracker"]);
    while selected_id == local_id {
        selected_id = selected.create(&["Selected tracker with a distinct ID"]);
    }
    selected.ok(&["close", &selected_id]);
    let link = local.repo().join("selected-tracker");
    std::os::unix::fs::symlink(selected.trk_dir(), &link).unwrap();
    let before_local = snapshot(&local, &local_id);
    let before_selected = snapshot(&selected, &selected_id);
    let output = local
        .std_cmd()
        .env("TRK_HOME", &link)
        .args(["--json", "observe", &selected_id, "--timeout", "100ms"])
        .output()
        .unwrap();
    let data = success(&output);
    assert_evidence(&selected, &selected_id, &data);
    let output = local
        .std_cmd()
        .env("TRK_HOME", &link)
        .args(["--json", "observe", &local_id, "--timeout", "100ms"])
        .output()
        .unwrap();
    failure(&output, 3, "not_found");
    assert_eq!(snapshot(&local, &local_id), before_local);
    assert_eq!(snapshot(&selected, &selected_id), before_selected);
}

#[test]
fn managed_run_infers_observer_and_refuses_spoofed_or_self_observation() {
    let e = Env::new();
    let observer = e.create(&["Managed observer"]);
    let other = e.create(&["Unrelated observer"]);
    let target = e.create(&["Completed target"]);
    e.ok(&["close", &target]);
    let spec = e.ok(&[
        "run",
        &observer,
        "--harness",
        "harnesses.omp",
        "--print",
        "--full",
    ]);
    let before = snapshot(&e, &observer);
    for explicit in [false, true] {
        let mut command = managed_command(&e, &spec);
        command.args(["--json", "observe", &target, "--timeout", "100ms"]);
        if explicit {
            command.args(["--observer", &observer]);
        }
        assert_evidence(&e, &target, &success(&command.output().unwrap()));
    }
    let output = managed_command(&e, &spec)
        .args([
            "--json",
            "observe",
            &target,
            "--timeout",
            "100ms",
            "--observer",
            &other,
        ])
        .output()
        .unwrap();
    failure(&output, 5, "not_permitted");
    let output = managed_command(&e, &spec)
        .args(["--json", "observe", &observer, "--timeout", "100ms"])
        .output()
        .unwrap();
    failure(&output, 4, "cycle");
    assert_eq!(snapshot(&e, &observer), before);
}

#[test]
fn managed_observation_cannot_restore_released_or_replaced_authority() {
    let e = Env::new();
    let observer = e.create(&["Managed authority"]);
    let target = e.create(&["Pending target"]);
    let spec = e.ok(&[
        "run",
        &observer,
        "--harness",
        "harnesses.omp",
        "--print",
        "--full",
    ]);
    let mut observation = Observation::spawn(managed_command(&e, &spec), &target, None);
    observation.assert_pending();
    e.ok(&[
        "release",
        &observer,
        "--force",
        "-m",
        "End original authority",
    ]);
    e.ok(&["claim", &observer, "--as", "agent:omp:replacement"]);
    let replacement = snapshot(&e, &observer);
    failure(&observation.finish(), 5, "not_permitted");
    e.ok(&["close", &target]);
    let output = managed_command(&e, &spec)
        .args(["--json", "observe", &target, "--timeout", "100ms"])
        .output()
        .unwrap();
    failure(&output, 5, "not_permitted");
    assert_eq!(snapshot(&e, &observer), replacement);
}

#[test]
fn replacing_the_selected_database_cannot_complete_an_existing_observation() {
    let e = Env::new();
    let id = e.create(&["Pinned database"]);
    let before = snapshot(&e, &id);
    let mut observation = Observation::spawn(e.std_cmd(), &id, None);
    observation.assert_pending();
    let database = e.trk_dir().join("trk.db");
    let original = e.trk_dir().join("original.db");
    std::fs::rename(&database, &original).unwrap();
    std::fs::copy(&original, &database).unwrap();
    let output = observation.finish();
    std::fs::remove_file(&database).unwrap();
    std::fs::rename(&original, &database).unwrap();
    let error = failure(&output, 4, "invalid_state");
    assert_eq!(error["outcome"], "tracker_changed", "{error:#}");
    assert_eq!(snapshot(&e, &id), before);
}

#[test]
fn removing_the_selected_database_is_an_error_not_a_success_or_timeout() {
    let e = Env::new();
    let id = e.create(&["Removed database"]);
    let before = snapshot(&e, &id);
    let mut observation = Observation::spawn(e.std_cmd(), &id, None);
    observation.assert_pending();
    let database = e.trk_dir().join("trk.db");
    let original = e.trk_dir().join("original.db");
    std::fs::rename(&database, &original).unwrap();
    let output = observation.finish();
    std::fs::rename(&original, &database).unwrap();
    let error = failure(&output, 4, "invalid_state");
    assert_eq!(error["outcome"], "tracker_changed", "{error:#}");
    assert_eq!(snapshot(&e, &id), before);
}

#[test]
fn managed_wrong_generation_and_expired_claim_cannot_accept_done_evidence() {
    let e = Env::new();
    let observer = e.create(&["Bounded managed authority"]);
    let target = e.create(&["Already completed prerequisite"]);
    e.ok(&["close", &target]);
    let spec = e.ok(&[
        "run",
        &observer,
        "--harness",
        "harnesses.omp",
        "--print",
        "--full",
    ]);
    let before_observer = snapshot(&e, &observer);
    let before_target = snapshot(&e, &target);
    let generation = before_observer["claim"]["authority_generation"]
        .as_i64()
        .unwrap();
    for scenario in ["wrong-generation", "expired"] {
        let mut command = managed_command(&e, &spec);
        if scenario == "wrong-generation" {
            command.env("TRK_AUTHORITY_GENERATION", (generation + 1).to_string());
        } else {
            command.env("TRK_NOW", "2026-11-21T10:00:00Z");
        }
        let output = command
            .args(["--json", "observe", &target, "--timeout", "100ms"])
            .output()
            .unwrap();
        failure(&output, 5, "not_permitted");
        assert_eq!(snapshot(&e, &observer), before_observer, "{scenario}");
        assert_eq!(snapshot(&e, &target), before_target, "{scenario}");
    }
}

#[test]
fn a_cancelled_managed_observation_can_restart_with_current_authority() {
    let e = Env::new();
    let observer = e.create(&["Restarted observer"]);
    let target = e.create(&["Prerequisite still pending"]);
    let spec = e.ok(&[
        "run",
        &observer,
        "--harness",
        "harnesses.omp",
        "--print",
        "--full",
    ]);
    let before_observer = snapshot(&e, &observer);
    let before_target = snapshot(&e, &target);
    let mut cancelled = Observation::spawn(managed_command(&e, &spec), &target, None);
    cancelled.assert_pending();
    cancelled.signal("-INT");
    let error = failure(&cancelled.finish(), 4, "invalid_state");
    assert_eq!(error["outcome"], "cancelled", "{error:#}");
    let output = managed_command(&e, &spec)
        .args(["--json", "observe", &target, "--timeout", "100ms"])
        .output()
        .unwrap();
    let error = failure(&output, 4, "invalid_state");
    assert_eq!(error["outcome"], "timeout", "{error:#}");
    assert_eq!(snapshot(&e, &observer), before_observer);
    assert_eq!(snapshot(&e, &target), before_target);
    let mut restarted = Observation::spawn(managed_command(&e, &spec), &target, None);
    restarted.assert_pending();
    e.ok(&["close", &target]);
    let closed = snapshot(&e, &target);
    let evidence = success(&restarted.finish());
    assert_evidence(&e, &target, &evidence);
    assert_eq!(snapshot(&e, &observer), before_observer);
    assert_eq!(snapshot(&e, &target), closed);
}
