use super::*;

fn configure(e: &Env, workers_and_views: &str) {
    std::fs::write(
        e.trk_dir().join("config.toml"),
        format!(
            r#"
[issues]
prefix = "orch"
[launcher]
use = ["shell"]
send_delay = 0
send_retries = 1
send_retry_delay = 0
[launcher.shell]
start = ["sh", "-c", "printf '%s\\n' \"$1\" >> \"$2\"", "trk-launch", "{{name}}", "{}"]
exists = ["sh", "-c", "exit 0"]
send = ["sh", "-c", "exit 0"]
[harness]
prefer = ["omp"]
[harness.omp]
command = "sh"
args = ["-c", "exit 0"]
{workers_and_views}
"#,
            e.repo().join("launches").display()
        ),
    )
    .unwrap();
    for name in ["change", "bug"] {
        std::fs::write(
            e.trk_dir().join(format!("types/{name}.toml")),
            format!("name = {name:?}\ndescription = \"Worker test task\"\nagent = \"implementer\"\nworktree = false\n"),
        )
        .unwrap();
    }
}

fn launcher_argv(e: &Env, operation: &str, argv: &[&str]) {
    let path = e.trk_dir().join("config.toml");
    let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["launcher"]["shell"]
        .as_table_mut()
        .unwrap()
        .insert(operation.into(), toml::Value::try_from(argv).unwrap());
    std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
}

fn launches(e: &Env) -> Vec<String> {
    match std::fs::read_to_string(e.repo().join("launches")) {
        Ok(text) => text.lines().map(str::to_owned).collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("reading fake launches: {error}"),
    }
}

fn actor(e: &Env, id: &str) -> String {
    e.ok(&["show", id])["claim"]["actor"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn as_actor(e: &Env, actor: &str, args: &[&str]) -> Value {
    let mut command = e.cmd();
    command.env("TRK_ACTOR", actor);
    resume::success(command, args)
}

fn assert_tick(data: &Value, worker: &str, slots: u64, occupied: u64, dry_run: bool) {
    assert_eq!(data["worker"], worker, "{data:#}");
    assert_eq!(data["slots"], slots, "{data:#}");
    assert_eq!(data["occupied"], occupied, "{data:#}");
    assert_eq!(
        data["available"],
        slots.saturating_sub(occupied),
        "{data:#}"
    );
    assert_eq!(data["dry_run"], dry_run, "{data:#}");
    assert!(data["attempts"].is_array(), "{data:#}");
    assert!(data["results"].is_array(), "{data:#}");
}

fn assert_results(data: &Value, expected: &[(&str, &str)]) {
    let results = data["results"].as_array().unwrap();
    assert_eq!(results.len(), expected.len(), "{data:#}");
    for (result, (issue, status)) in results.iter().zip(expected) {
        assert_eq!(result["issue"], *issue, "{data:#}");
        assert_eq!(result["status"], *status, "{data:#}");
    }
}

fn git(repo: &Path, args: &[&str]) -> String {
    let output = StdCommand::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn worker_saved_view_order_and_limit_bound_read_only_selection() {
    let e = Env::new();
    configure(
        &e,
        r#"
[workers.bugs]
query = "@newest priority<=P1"
slots = 3
[views.newest]
query = "type=bug"
sort = "-created"
fields = ["title"]
limit = 2
"#,
    );
    let older = e.create(&["Older bug", "--type", "bug", "-p", "P0"]);
    let newer = e.at(
        "2026-11-20T11:00:00Z",
        &["create", "Newer bug", "--type", "bug", "-p", "P1"],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let newest = e.at(
        "2026-11-20T12:00:00Z",
        &["create", "Newest bug", "--type", "bug", "-p", "P1"],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let excluded = e.create(&["Excluded bug", "--type", "bug", "-p", "P3"]);
    let unrelated = e.create(&["Unrelated change", "-p", "P0"]);
    // A worker preview selects IDs only: it must not resolve a launch spec.
    std::fs::write(e.trk_dir().join("agents/implementer.toml"), "invalid = [").unwrap();
    launcher_argv(&e, "available", &["definitely-not-a-trk-launcher"]);
    let before = e.ok(&["log"]);
    let data = e.ok(&["worker", "tick", "bugs", "--dry-run"]);
    assert_tick(&data, "bugs", 3, 0, true);
    assert_results(&data, &[(&newest, "preview"), (&newer, "preview")]);
    assert_eq!(data["attempts"], json!([]));
    for result in data["results"].as_array().unwrap() {
        for field in ["agent", "harness", "argv", "briefing", "worktree"] {
            assert!(result.get(field).is_none(), "{result:#}");
            assert!(result["data"].get(field).is_none(), "{result:#}");
        }
    }
    assert_eq!(e.ok(&["log"]), before);
    for id in [&older, &newer, &newest, &excluded, &unrelated] {
        let issue = e.ok(&["show", id, "--with", "claims"]);
        assert_eq!(issue["state"], "open");
        assert_eq!(issue["claims"], json!([]));
    }
    assert!(launches(&e).is_empty());
    assert!(!e.trk_dir().join("sessions").exists());
    assert!(!e.trk_dir().join("worktrees").exists());
}

#[test]
fn worker_configuration_is_inert_and_empty_ticks_succeed() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let id = e.create(&["Only a change"]);
    let queue_before = e.ok(&["queue", "status"]);
    e.ok(&["whoami"]);
    e.ok(&["queue", "run", "--no-gc"]);
    assert_eq!(e.ok(&["show", &id])["state"], "open");
    assert!(launches(&e).is_empty());
    for dry in [true, false] {
        let mut args = vec!["worker", "tick", "bugs"];
        if dry {
            args.push("--dry-run");
        }
        let data = e.ok(&args);
        assert_tick(&data, "bugs", 1, 0, dry);
        assert_results(&data, &[]);
        assert_eq!(data["attempts"], json!([]));
    }
    assert_eq!(
        e.ok(&["queue", "status"])["enabled"],
        queue_before["enabled"]
    );
    assert!(launches(&e).is_empty());
}

#[test]
fn worker_rejects_missing_definitions_invalid_slots_and_queries_without_launching() {
    let cases = [
        ("", "missing"),
        ("[workers.bugs]\nquery = 'type=bug'\nslots = 0\n", "bugs"),
        ("[workers.bugs]\nquery = 'type=bug'\nslots = -1\n", "bugs"),
        ("[workers.bugs]\nquery = 'type=bug'\nslots = 1.5\n", "bugs"),
        ("[workers.bugs]\nquery = 'type=bug'\n", "bugs"),
        ("[workers.bugs]\nslots = 1\n", "bugs"),
        ("[workers.bugs]\nquery = 'priority<='\nslots = 1\n", "bugs"),
        ("[workers.bugs]\nquery = '@missing'\nslots = 1\n", "bugs"),
    ];
    for (config, worker) in cases {
        let e = Env::new();
        let id = e.create(&["Must stay open"]);
        configure(&e, config);
        let (status, envelope) = e.run(&["worker", "tick", worker]);
        assert_ne!(status, 0, "{config}: {envelope:#}");
        assert_eq!(envelope["ok"], false, "{config}: {envelope:#}");
        assert!(envelope["error"]["message"].is_string(), "{envelope:#}");
        assert!(launches(&e).is_empty());
        // Restore valid config so the state assertion isn't blocked by parsing.
        configure(&e, "");
        assert_eq!(
            e.ok(&["show", &id, "--with", "claims"])["claims"],
            json!([])
        );
    }
}

#[test]
fn worker_definitions_are_project_only() {
    let e = Env::new();
    configure(&e, "");
    std::fs::create_dir_all(e.user_dir()).unwrap();
    std::fs::write(
        e.user_dir().join("config.toml"),
        "[workers.shared]\nquery = 'type=bug'\nslots = 5\n",
    )
    .unwrap();
    let id = e.create(&["Project-owned selection", "--type", "bug"]);
    let (status, envelope) = e.run(&["worker", "tick", "shared"]);
    assert_ne!(status, 0, "{envelope:#}");
    assert_eq!(envelope["ok"], false);
    configure(&e, "[workers.shared]\nquery = 'type=bug'\nslots = 1\n");
    let data = e.ok(&["worker", "tick", "shared"]);
    assert_tick(&data, "shared", 1, 0, false);
    assert_results(&data, &[(&id, "started")]);
}

#[test]
fn worker_manual_sessions_do_not_count_and_nonmatching_issues_still_occupy() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let manual = e.create(&["Manual bug", "--type", "bug", "-p", "P0"]);
    let first = e.create(&["Worker bug", "--type", "bug", "-p", "P1"]);
    let second = e.create(&["Queued bug", "--type", "bug", "-p", "P2"]);
    e.ok(&["run", &manual, "--harness", "omp"]);
    let data = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&data, "bugs", 1, 0, false);
    assert_results(&data, &[(&first, "started")]);
    e.ok(&["edit", &first, "--type", "change"]);
    for dry in [true, false] {
        let mut args = vec!["worker", "tick", "bugs"];
        if dry {
            args.push("--dry-run");
        }
        let data = e.ok(&args);
        assert_tick(&data, "bugs", 1, 1, dry);
        assert_results(&data, &[]);
        assert_eq!(data["attempts"].as_array().unwrap().len(), 1);
        assert_eq!(data["attempts"][0]["issue"], first);
        assert_eq!(data["attempts"][0]["phase"], "started");
    }
    assert_eq!(e.ok(&["show", &second])["state"], "open");
    assert_eq!(
        launches(&e),
        [format!("trk-{manual}"), format!("trk-{first}")]
    );
}

#[test]
fn worker_release_and_close_free_durable_slots() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let first = e.create(&["First", "--type", "bug", "-p", "P0"]);
    let second = e.create(&["Second", "--type", "bug", "-p", "P1"]);
    assert_results(&e.ok(&["worker", "tick", "bugs"]), &[(&first, "started")]);
    let original_actor = actor(&e, &first);
    as_actor(
        &e,
        &original_actor,
        &["release", &first, "-m", "Return to backlog"],
    );
    e.ok(&["edit", &first, "--type", "change"]);
    let next = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&next, "bugs", 1, 0, false);
    assert_results(&next, &[(&second, "started")]);
    as_actor(
        &e,
        &actor(&e, &second),
        &["close", &second, "-m", "Finished"],
    );
    let empty = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&empty, "bugs", 1, 0, false);
    assert_results(&empty, &[]);
    assert_eq!(empty["attempts"], json!([]));
}

#[test]
fn worker_wait_and_condition_wake_keep_one_slot_for_the_same_session() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let first = e.create(&["Repair failure", "--type", "bug", "-p", "P0"]);
    let second = e.create(&["Pending", "--type", "bug", "-p", "P1"]);
    e.ok(&["worker", "tick", "bugs"]);
    let original_actor = actor(&e, &first);
    as_actor(
        &e,
        &original_actor,
        &[
            "wait",
            &first,
            "--condition",
            "exit 1",
            "--reason",
            "Repair when condition fails",
        ],
    );
    let waiting = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&waiting, "bugs", 1, 1, false);
    assert_results(&waiting, &[]);
    let queue = e.ok(&["queue", "run", &first, "--no-gc"]);
    assert_eq!(queue["results"][0]["result"], "woken", "{queue:#}");
    let restored = e.ok(&["show", &first, "--with", "claims"]);
    assert_eq!(restored["claim"]["actor"], original_actor);
    assert_eq!(restored["claims"].as_array().unwrap().len(), 2);
    let woken = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&woken, "bugs", 1, 1, false);
    assert_results(&woken, &[]);
    assert_eq!(woken["attempts"].as_array().unwrap().len(), 1);
    assert_eq!(woken["attempts"][0]["issue"], first);
    as_actor(&e, &original_actor, &["close", &first]);
    assert_results(&e.ok(&["worker", "tick", "bugs"]), &[(&second, "started")]);
}

#[test]
fn worker_supervised_harness_exit_frees_its_slot_without_closing_a_waiting_issue() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let first = e.create(&["Waiting harness", "--type", "bug", "-p", "P0"]);
    let second = e.create(&["Next harness", "--type", "bug", "-p", "P1"]);
    let ready = e.repo().join("harness-waiting");
    let finish = e.repo().join("finish-harness");
    let output = e.repo().join("supervised-tick.json");
    let path = e.trk_dir().join("config.toml");
    let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["harness"]["omp"]["args"] = toml::Value::try_from(json!([
        "-ec",
        "\"$1\" --json wait \"$2\" --reason 'Human decision still pending' >/dev/null; : > \"$3\"; n=0; while [ ! -f \"$4\" ]; do n=$((n+1)); [ \"$n\" -lt 1000 ] || exit 1; sleep 0.01; done",
        "worker-harness",
        assert_cmd::cargo::cargo_bin("trk"),
        first,
        ready,
        finish
    ]))
    .unwrap();
    std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
    // Run the actual generated shell_command and its supervisor, rather than
    // echoing launch success. Keeping the launcher attached lets CheckRunner
    // own and clean up every process even if an assertion fails.
    launcher_argv(
        &e,
        "start",
        &[
            "sh",
            "-c",
            "exec sh -c \"$1\"",
            "worker-supervised",
            "{shell_command}",
        ],
    );
    let mut command = e.std_cmd();
    command
        .args(["--json", "worker", "tick", "bugs"])
        .stdout(std::fs::File::create(&output).unwrap())
        .stderr(Stdio::piped());
    let mut runner = CheckRunner::spawn_command(&e, command);
    check_wait_until("supervised worker harness entering wait", || ready.exists());
    assert_eq!(e.ok(&["show", &first])["state"], "waiting");
    let full = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&full, "bugs", 1, 1, false);
    assert_results(&full, &[]);
    assert_eq!(full["attempts"][0]["issue"], first);
    std::fs::write(finish, "").unwrap();
    assert!(runner.wait().success());
    let completed: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
    assert_eq!(completed["ok"], true, "{completed:#}");
    let waiting = e.ok(&["show", &first]);
    assert_eq!(waiting["state"], "waiting");
    assert!(waiting["claim"].is_null());
    assert_eq!(waiting["waiting"]["reason"], "Human decision still pending");
    let preview = e.ok(&["worker", "tick", "bugs", "--dry-run"]);
    assert_tick(&preview, "bugs", 1, 0, true);
    assert_results(&preview, &[(&second, "preview")]);
    assert_eq!(preview["attempts"], json!([]));
    assert_eq!(e.ok(&["show", &second])["state"], "open");
    launcher_argv(&e, "start", &["sh", "-c", "exit 0"]);
    assert_results(&e.ok(&["worker", "tick", "bugs"]), &[(&second, "started")]);
    assert_eq!(e.ok(&["show", &first])["state"], "waiting");
}

#[test]
fn worker_waiting_until_landing_requires_a_later_explicit_tick_to_start_next_issue() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    std::fs::write(
        e.trk_dir().join("types/bug.toml"),
        "name = 'bug'\ndescription = 'Worker test task'\nagent = 'implementer'\nworktree = true\n",
    )
    .unwrap();
    git(&e.repo(), &["config", "user.name", "Worker landing test"]);
    git(&e.repo(), &["config", "user.email", "worker@example.test"]);
    let base = git(&e.repo(), &["rev-parse", "HEAD"]);
    let first = e.create(&["A", "--type", "bug", "-p", "P0"]);
    let second = e.create(&["B", "--type", "bug", "-p", "P1"]);
    let started = e.ok(&["worker", "tick", "bugs"]);
    assert_results(&started, &[(&first, "started")]);
    let worktree = PathBuf::from(started["results"][0]["data"]["worktree"].as_str().unwrap());
    std::fs::write(worktree.join("landed-a"), "A was really landed\n").unwrap();
    git(&worktree, &["add", "--", "landed-a"]);
    git(&worktree, &["commit", "-q", "-m", "Implement A"]);
    let implemented = git(&worktree, &["rev-parse", "HEAD"]);
    assert_ne!(implemented, base);
    as_actor(
        &e,
        &actor(&e, &first),
        &[
            "wait",
            &first,
            "--condition",
            r#"cd "$TRK_WORKTREE" &&
git merge --no-edit "$TRK_BASE" &&
cd "$TRK_REPO" &&
[ "$(git branch --show-current)" = "$TRK_BASE" ] &&
git merge --ff-only "$TRK_BRANCH""#,
            "--reason",
            "Land A",
        ],
    );
    let full = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&full, "bugs", 1, 1, false);
    assert_results(&full, &[]);
    assert_eq!(git(&e.repo(), &["rev-parse", "HEAD"]), base);
    assert!(!e.repo().join("landed-a").exists());
    assert_eq!(e.ok(&["show", &second])["state"], "open");
    let queue = e.ok(&["queue", "run", "--no-gc"]);
    assert_eq!(queue["results"][0]["issue"], first, "{queue:#}");
    assert_eq!(queue["results"][0]["result"], "passed", "{queue:#}");
    assert_eq!(git(&e.repo(), &["rev-parse", "HEAD"]), implemented);
    assert_eq!(
        std::fs::read_to_string(e.repo().join("landed-a")).unwrap(),
        "A was really landed\n"
    );
    let completed = e.ok(&["show", &first]);
    assert_eq!(completed["state"], "closed");
    assert_eq!(completed["close_reason"], "done");
    assert_eq!(e.ok(&["show", &second])["state"], "open");
    assert_eq!(launches(&e), [format!("trk-{first}")]);
    assert_eq!(e.ok(&["queue", "status"])["enabled"], false);
    let next = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&next, "bugs", 1, 0, false);
    assert_results(&next, &[(&second, "started")]);
    let second_worktree = PathBuf::from(next["results"][0]["data"]["worktree"].as_str().unwrap());
    assert_eq!(git(&second_worktree, &["rev-parse", "HEAD"]), implemented);
    assert_eq!(
        std::fs::read_to_string(second_worktree.join("landed-a")).unwrap(),
        "A was really landed\n"
    );
    assert_eq!(
        launches(&e),
        [format!("trk-{first}"), format!("trk-{second}")]
    );
}

fn concurrent_ticks(same_worker: bool) {
    let e = Env::new();
    configure(
        &e,
        "[workers.a]\nquery = 'type=bug'\nslots = 1\n[workers.b]\nquery = 'type=bug priority<=P1'\nslots = 1\n",
    );
    let first = e.create(&["Contended", "--type", "bug", "-p", "P0"]);
    let second = same_worker.then(|| e.create(&["Other candidate", "--type", "bug", "-p", "P1"]));
    let preflights = e.repo().join("preflights");
    let release = e.repo().join("release-preflight");
    // Availability is checked after selection but before the atomic reservation.
    // Both processes must reach it with an empty occupancy snapshot; a launcher
    // barrier after the first claim would never exercise competing reservations.
    launcher_argv(
        &e,
        "available",
        &[
            "sh",
            "-c",
            "printf '%s\\n' \"$PPID\" >> \"$1\"; n=0; while [ ! -f \"$2\" ]; do n=$((n+1)); [ \"$n\" -lt 1000 ] || exit 1; sleep 0.01; done",
            "trk-preflight",
            preflights.to_str().unwrap(),
            release.to_str().unwrap(),
        ],
    );
    let queue_before = e.ok(&["queue", "status"]);
    let output_a = e.repo().join("tick-a.json");
    let output_b = e.repo().join("tick-b.json");
    let mut command = e.std_cmd();
    command
        .args(["--json", "worker", "tick", "a"])
        .stdout(std::fs::File::create(&output_a).unwrap())
        .stderr(Stdio::piped());
    let mut a = CheckRunner::spawn_command(&e, command);
    check_wait_until("first worker preflight before reservation", || {
        preflights.exists()
    });
    if same_worker {
        // Give the second tick a distinct candidate for the SAME slot. Otherwise
        // issue exclusivity alone could hide a broken worker capacity check.
        e.ok(&["edit", &first, "--type", "change"]);
    }
    let mut command = e.std_cmd();
    command
        .args([
            "--json",
            "worker",
            "tick",
            if same_worker { "a" } else { "b" },
        ])
        .stdout(std::fs::File::create(&output_b).unwrap())
        .stderr(Stdio::piped());
    let mut b = CheckRunner::spawn_command(&e, command);
    check_wait_until("both worker selections before reservation", || {
        std::fs::read_to_string(&preflights).is_ok_and(|text| text.lines().count() == 2)
    });
    let pids = std::fs::read_to_string(&preflights).unwrap();
    let pids: Vec<_> = pids.lines().collect();
    assert_ne!(pids[0], pids[1]);
    assert!(launches(&e).is_empty());
    for id in std::iter::once(&first).chain(second.iter()) {
        assert_eq!(e.ok(&["show", id, "--with", "claims"])["claims"], json!([]));
    }
    std::fs::write(release, "").unwrap();
    assert!(a.wait().success());
    assert!(b.wait().success());
    let mut winner = None;
    let mut skipped = 0;
    for (path, expected) in [
        (&output_a, &first),
        (&output_b, second.as_ref().unwrap_or(&first)),
    ] {
        let envelope: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(envelope["ok"], true, "{envelope:#}");
        let data = &envelope["data"];
        assert_tick(
            data,
            if path == &output_a || same_worker {
                "a"
            } else {
                "b"
            },
            1,
            0,
            false,
        );
        assert_eq!(data["results"].as_array().unwrap().len(), 1, "{data:#}");
        let result = &data["results"][0];
        assert_eq!(result["issue"], *expected, "{data:#}");
        match result["status"].as_str().unwrap() {
            "started" => {
                assert!(winner.replace(expected.clone()).is_none(), "{data:#}");
            }
            "skipped" => skipped += 1,
            status => panic!("unexpected race result {status}: {data:#}"),
        }
    }
    let winner = winner.unwrap();
    assert_eq!(skipped, 1);
    assert_eq!(launches(&e), [format!("trk-{winner}")]);
    assert_eq!(
        e.ok(&["queue", "status"])["enabled"],
        queue_before["enabled"]
    );
    for id in std::iter::once(&first).chain(second.iter()) {
        let claims = e.ok(&["show", id, "--with", "claims"])["claims"]
            .as_array()
            .unwrap()
            .len();
        assert_eq!(claims, usize::from(*id == winner));
    }
    let a = e.ok(&["worker", "tick", "a", "--dry-run"]);
    let b = e.ok(&["worker", "tick", "b", "--dry-run"]);
    assert_eq!(
        a["occupied"].as_u64().unwrap() + b["occupied"].as_u64().unwrap(),
        1
    );
}

#[test]
fn worker_concurrent_ticks_enforce_one_slot_atomically() {
    concurrent_ticks(true);
}

#[test]
fn worker_overlapping_queries_never_launch_one_issue_twice() {
    concurrent_ticks(false);
}

#[test]
fn worker_crash_before_launcher_recovers_only_the_dead_reservation() {
    use std::os::unix::fs::PermissionsExt;

    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    std::fs::write(
        e.trk_dir().join("types/bug.toml"),
        "name = 'bug'\ndescription = 'Worker test task'\nagent = 'implementer'\nworktree = true\n",
    )
    .unwrap();
    let id = e.create(&["Interrupted preparation", "--type", "bug"]);
    let real_git = StdCommand::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    assert!(real_git.status.success());
    let real_git = String::from_utf8(real_git.stdout).unwrap();
    let bin = e.dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let wrapper = bin.join("git");
    std::fs::write(
        &wrapper,
        "#!/bin/sh\nif [ \"$3\" = worktree ] && [ \"$4\" = add ]; then\n  touch \"$WORKER_PREPARING\"\n  while :; do sleep 0.02; done\nfi\nexec \"$WORKER_REAL_GIT\" \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let preparing = e.repo().join("preparing");
    let mut command = e.std_cmd();
    command
        .env("PATH", path)
        .env("WORKER_REAL_GIT", real_git.trim())
        .env("WORKER_PREPARING", &preparing)
        .args(["--json", "worker", "tick", "bugs"])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut runner = CheckRunner::spawn_command(&e, command);
    check_wait_until("worker reservation before launch", || preparing.exists());
    let preview = e.ok(&["worker", "tick", "bugs", "--dry-run"]);
    assert_tick(&preview, "bugs", 1, 1, true);
    assert_eq!(preview["attempts"][0]["phase"], "reserved");
    assert_results(&preview, &[]);
    launcher_argv(&e, "exists", &["sh", "-c", "exit 1"]);
    assert_eq!(e.ok(&["reap"]), json!([]));
    let live = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&live, "bugs", 1, 1, false);
    assert_results(&live, &[]);
    assert_eq!(live["attempts"][0]["id"], preview["attempts"][0]["id"]);
    assert_eq!(
        e.ok(&["show", &id])["claim"]["actor"],
        preview["attempts"][0]["actor"]
    );
    assert!(launches(&e).is_empty());
    runner.signal("-KILL");
    runner.wait();
    drop(runner);
    let dead_preview = e.ok(&["worker", "tick", "bugs", "--dry-run"]);
    assert_tick(&dead_preview, "bugs", 1, 1, true);
    assert_results(&dead_preview, &[]);
    assert_eq!(
        dead_preview["attempts"][0]["id"],
        preview["attempts"][0]["id"]
    );
    launcher_argv(&e, "exists", &["sh", "-c", "exit 0"]);
    let recovered = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&recovered, "bugs", 1, 0, false);
    assert_results(&recovered, &[(&id, "started")]);
    assert_eq!(launches(&e), [format!("trk-{id}")]);
    let issue = e.ok(&["show", &id, "--with", "claims"]);
    assert_eq!(issue["claims"].as_array().unwrap().len(), 2);
}

#[test]
fn worker_crash_after_launcher_stays_occupied_past_lease_until_explicit_recovery() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let first = e.create(&["Uncertain launch", "--type", "bug", "-p", "P0"]);
    let second = e.create(&["Do not dispatch", "--type", "bug", "-p", "P1"]);
    let log = e.repo().join("launches");
    launcher_argv(
        &e,
        "start",
        &[
            "sh",
            "-c",
            "printf '%s\\n' \"$1\" >> \"$2\"; kill -KILL \"$PPID\"",
            "trk-launch",
            "{name}",
            log.to_str().unwrap(),
        ],
    );
    let mut command = e.std_cmd();
    command
        .args(["--json", "worker", "tick", "bugs"])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut runner = CheckRunner::spawn_command(&e, command);
    assert!(!runner.wait().success());
    drop(runner);
    assert_eq!(launches(&e), [format!("trk-{first}")]);
    launcher_argv(&e, "exists", &["sh", "-c", "exit 1"]);
    let before_reap = e.ok(&["worker", "tick", "bugs", "--dry-run"]);
    assert_eq!(e.ok(&["reap"]), json!([]));
    assert_eq!(
        e.ok(&["worker", "tick", "bugs", "--dry-run"])["attempts"],
        before_reap["attempts"]
    );
    // Unknown is not gone: a launcher invocation may already own a real session.
    launcher_argv(&e, "exists", &["definitely-not-a-trk-liveness-command"]);
    for dry in [true, false] {
        let mut args = vec!["worker", "tick", "bugs"];
        if dry {
            args.push("--dry-run");
        }
        let data = e.at("2026-11-22T10:00:00Z", &args);
        assert_tick(&data, "bugs", 1, 1, dry);
        assert_results(&data, &[]);
        assert_eq!(data["attempts"].as_array().unwrap().len(), 1);
        let attempt = &data["attempts"][0];
        assert_eq!(attempt["issue"], first);
        assert_eq!(attempt["phase"], "launching");
        let diagnostic = attempt["diagnostic"].as_str().unwrap().to_lowercase();
        assert!(diagnostic.contains("inspect"), "{attempt:#}");
        assert!(diagnostic.contains("release"), "{attempt:#}");
    }
    let pretty = e
        .std_cmd()
        .args(["--format", "pretty", "worker", "tick", "bugs", "--dry-run"])
        .output()
        .unwrap();
    assert!(pretty.status.success());
    let pretty = String::from_utf8(pretty.stdout).unwrap();
    assert!(pretty.contains(&first), "{pretty}");
    assert!(pretty.contains("[launching]"), "{pretty}");
    assert!(pretty.to_lowercase().contains("inspect"), "{pretty}");
    assert!(pretty.contains("trk release"), "{pretty}");
    assert_eq!(launches(&e), [format!("trk-{first}")]);
    e.at(
        "2026-11-22T10:00:00Z",
        &[
            "note",
            &second,
            "An unrelated write must not expire the uncertain claim",
        ],
    );
    assert_eq!(e.ok(&["show", &first])["state"], "claimed");
    assert_eq!(launches(&e), [format!("trk-{first}")]);
    as_actor(
        &e,
        &actor(&e, &first),
        &["release", &first, "-m", "Inspected launch; safe to release"],
    );
    e.ok(&["edit", &first, "--type", "change"]);
    launcher_argv(
        &e,
        "start",
        &[
            "sh",
            "-c",
            "printf '%s\\n' \"$1\" >> \"$2\"",
            "trk-launch",
            "{name}",
            log.to_str().unwrap(),
        ],
    );
    let recovered = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&recovered, "bugs", 1, 0, false);
    assert_results(&recovered, &[(&second, "started")]);
    assert_eq!(
        launches(&e),
        [format!("trk-{first}"), format!("trk-{second}")]
    );
}

#[test]
fn worker_dispatch_preserves_saved_view_order_limit_and_partial_matches() {
    let e = Env::new();
    configure(
        &e,
        "[workers.bugs]\nquery = '@newest'\nslots = 3\n[views.newest]\nquery = 'type=bug'\nsort = '-created'\nlimit = 2\n",
    );
    let older = e.create(&["Oldest", "--type", "bug"]);
    let newer = e.at(
        "2026-11-20T11:00:00Z",
        &["create", "Newer", "--type", "bug"],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let newest = e.at(
        "2026-11-20T12:00:00Z",
        &["create", "Newest", "--type", "bug"],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let first = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&first, "bugs", 3, 0, false);
    assert_results(&first, &[(&newest, "started"), (&newer, "started")]);
    assert_eq!(
        launches(&e),
        [format!("trk-{newest}"), format!("trk-{newer}")]
    );
    assert_eq!(e.ok(&["show", &older])["state"], "open");
    let second = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&second, "bugs", 3, 2, false);
    assert_results(&second, &[(&older, "started")]);
    let full = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&full, "bugs", 3, 3, false);
    assert_results(&full, &[]);
}

#[test]
fn worker_zero_limit_saved_view_selects_nothing() {
    let e = Env::new();
    configure(
        &e,
        "[workers.bugs]\nquery = '@none'\nslots = 2\n[views.none]\nquery = 'type=bug'\nlimit = 0\n",
    );
    let id = e.create(&["Not selected", "--type", "bug"]);
    let data = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&data, "bugs", 2, 0, false);
    assert_results(&data, &[]);
    assert_eq!(
        e.ok(&["show", &id, "--with", "claims"])["claims"],
        json!([])
    );
    assert!(launches(&e).is_empty());
}

#[test]
fn worker_preparation_failure_reports_issue_and_continues_later_selected_work() {
    let e = Env::new();
    configure(&e, "[workers.all]\nquery = 'state=open'\nslots = 2\n");
    std::fs::write(
        e.trk_dir().join("types/bug.toml"),
        "name = 'bug'\ndescription = 'Worker test task'\nagent = 'missing-worker-test-agent'\nworktree = false\n",
    )
    .unwrap();
    let broken = e.create(&["Cannot prepare", "--type", "bug", "-p", "P0"]);
    let good = e.create(&["Can prepare", "-p", "P1"]);
    let (status, envelope) = e.run(&["worker", "tick", "all"]);
    assert_ne!(status, 0, "{envelope:#}");
    assert_eq!(envelope["ok"], false, "{envelope:#}");
    let data = &envelope["error"]["tick"];
    assert_tick(data, "all", 2, 0, false);
    assert_eq!(data["occupied_after"], 1, "{data:#}");
    assert_eq!(envelope["error"]["results"], data["results"]);
    assert_eq!(envelope["error"]["attempts"], data["attempts"]);
    assert_results(data, &[(&broken, "failed"), (&good, "started")]);
    assert!(
        data["results"][0]["error"]["message"].is_string(),
        "{data:#}"
    );
    assert_eq!(data["results"][1]["data"]["issue"], good);
    // Restore valid routing before inspecting the failed issue through show.
    configure(&e, "[workers.all]\nquery = 'state=open'\nslots = 2\n");
    assert_eq!(e.ok(&["show", &broken])["state"], "open");
    assert!(e.ok(&["show", &broken])["claim"].is_null());
    assert_eq!(launches(&e), [format!("trk-{good}")]);
}

#[test]
fn worker_queries_never_override_readiness() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 5\n");
    let blocker = e.create(&["Prerequisite"]);
    let blocked = e.create(&["Blocked bug", "--type", "bug", "--blocked-by", &blocker]);
    let claimed = e.create(&["Claimed bug", "--type", "bug"]);
    e.ok(&["claim", &claimed]);
    let waiting = e.create(&["Waiting bug", "--type", "bug"]);
    e.ok(&["claim", &waiting]);
    e.ok(&["wait", &waiting, "--reason", "Human decision"]);
    let closed = e.create(&["Closed bug", "--type", "bug"]);
    e.ok(&["close", &closed]);
    let ready = e.create(&["Ready bug", "--type", "bug"]);
    let data = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&data, "bugs", 5, 0, false);
    assert_results(&data, &[(&ready, "started")]);
    for (id, state) in [
        (&blocked, "open"),
        (&claimed, "claimed"),
        (&waiting, "waiting"),
        (&closed, "closed"),
    ] {
        assert_eq!(e.ok(&["show", id])["state"], state);
    }
    assert_eq!(launches(&e), [format!("trk-{ready}")]);
}
