use std::time::Duration;

use super::*;

fn configure(e: &Env, workers_and_views: &str) {
    e.configure(|config| {
        config.insert("launcher".into(), toml::Value::try_from(json!({
            "use": ["shell"], "send_delay": 0, "send_retries": 1, "send_retry_delay": 0,
            "profiles": {"shell": {
                "start": ["sh", "-c", "printf '%s\\n' \"$1\" >> \"$2\"", "trk-launch", "{name}", e.repo().join("launches")],
                "exists": ["sh", "-c", "exit 0"], "send": ["sh", "-c", "exit 0"]
            }}
        })).unwrap());
        config["harnesses"].as_table_mut().unwrap().insert(
            "omp".into(),
            toml::Value::try_from(json!({
                "command": "sh", "args": ["-c", "exit 0"],
                "tool_policy": {"unrestricted": []}, "integrations": [], "briefing": "arg"
            })).unwrap(),
        );
        config.insert("compute".into(), toml::Value::try_from(json!({
            "default": "compute.test", "profiles": {"test": {"harness": "harnesses.omp"}}
        })).unwrap());
        config["workflows"].as_table_mut().unwrap().insert("worker".into(), toml::Value::try_from(json!({
            "workspace": "project_root", "deliverable": "notes"
        })).unwrap());
        for name in ["change", "bug"] {
            config["routes"][name].as_table_mut().unwrap().insert(
                "workflow".into(), toml::Value::String("workflows.worker".into()),
            );
            config["routes"][name].as_table_mut().unwrap().insert(
                "agent".into(), toml::Value::String("std.agents.implementer".into()),
            );
        }
        for key in ["workers", "views", "tags"] {
            config.remove(key);
        }
    });
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(e.trk_dir().join("config.toml"))
        .unwrap();
    writeln!(file, "\n{workers_and_views}").unwrap();
}

fn configure_branch_worker(e: &Env) {
    configure(e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    e.configure(|config| {
        // Restore the fixture's repository-change workflow and its local landing.
        config["routes"]["bug"]["workflow"] = "workflows.fixture".into();
    });
}

fn launcher_argv(e: &Env, operation: &str, argv: &[&str]) {
    let path = e.trk_dir().join("config.toml");
    let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["launcher"]["profiles"]["shell"]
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
        &[
            "create",
            "--repo",
            ".",
            "Newer bug",
            "--type",
            "bug",
            "-p",
            "P1",
        ],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let newest = e.at(
        "2026-11-20T12:00:00Z",
        &[
            "create",
            "--repo",
            ".",
            "Newest bug",
            "--type",
            "bug",
            "-p",
            "P1",
        ],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let excluded = e.create(&["Excluded bug", "--type", "bug", "-p", "P3"]);
    let unrelated = e.create(&["Unrelated change", "-p", "P0"]);
    // A worker preview selects IDs only: it must not resolve a launch spec.
    e.configure(|config| {
        config["harnesses"]["omp"].as_table_mut().unwrap().insert(
            "args".into(),
            toml::Value::try_from(["{{ missing_argument }}"]).unwrap(),
        );
    });
    launcher_argv(&e, "available", &["definitely-not-a-trk-launcher"]);
    let before = e.ok(&["log"]);
    let bytes = run_launch::tracker_bytes(&e.trk_dir());
    let data = e.ok(&["worker", "tick", "bugs", "--dry-run"]);
    assert_eq!(run_launch::tracker_bytes(&e.trk_dir()), bytes);
    assert_tick(&data, "bugs", 3, 0, true);
    assert_results(&data, &[(&newest, "preview"), (&newer, "preview")]);
    assert_eq!(data["decision"], "preview");
    assert_eq!(data["query"], "@newest priority<=P1");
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
    assert_eq!(launches(&e), [] as [String; 0]);
    assert!(!e.trk_dir().join("sessions").exists());
    assert!(!e.trk_dir().join("worktrees").exists());
}

#[test]
fn worker_tag_saved_view_selection_dispatch_and_briefing_agree() {
    let e = Env::new();
    configure(
        &e,
        "[tags]\ndispatch = 'Measure before changing the code.'\nreview = 'Verify {{ literal }} evidence.'\n[workers.tagged]\nquery = '@tagged'\nslots = 2\n[views.tagged]\nquery = 'tag=dispatch'\nsort = '-created'\nlimit = 2\n",
    );
    let older = e.create(&["Older match", "--tag", "dispatch"]);
    let newer = e.at(
        "2026-11-20T11:00:00Z",
        &["create", "--repo", ".", "Newer match", "--tag", "dispatch"],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let newest = e.at(
        "2026-11-20T12:00:00Z",
        &[
            "create",
            "--repo",
            ".",
            "Multiple tags",
            "--tag",
            "review",
            "--tag",
            "dispatch",
        ],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let unrelated = e.create(&["Nonmatching", "--tag", "review"]);
    let blocked = e.create(&[
        "Blocked match",
        "--tag",
        "dispatch",
        "--blocked-by",
        &unrelated,
    ]);
    let before = run_launch::tracker_bytes(&e.trk_dir());
    let ready = e.ok(&["ready", "@tagged"]);
    let ids: Vec<_> = ready
        .as_array()
        .unwrap()
        .iter()
        .map(|issue| issue["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [newest.as_str(), newer.as_str()]);
    let run = e.ok(&["run", "--query", "@tagged", "--limit", "2", "--dry-run"]);
    let run_ids: Vec<_> = run["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| result["issue"].as_str().unwrap())
        .collect();
    assert_eq!(run_ids, ids);
    let preview = e.ok(&["worker", "tick", "tagged", "--dry-run"]);
    assert_results(&preview, &[(&newest, "preview"), (&newer, "preview")]);
    assert_eq!(run_launch::tracker_bytes(&e.trk_dir()), before);
    assert_eq!(launches(&e), [] as [String; 0]);
    // Consume one slot first, then prove the next real tick only fills the free slot.
    e.set_config("slots = 2", "slots = 1");
    let first = e.ok(&["worker", "tick", "tagged"]);
    assert_results(&first, &[(&newest, "started")]);
    e.set_config("slots = 1", "slots = 2");
    let tick = e.ok(&["worker", "tick", "tagged"]);
    assert_tick(&tick, "tagged", 2, 1, false);
    assert_results(&tick, &[(&newer, "started")]);
    assert_eq!(
        launches(&e),
        [format!("trk-{newest}"), format!("trk-{newer}")]
    );
    let briefings: Vec<_> = std::fs::read_dir(e.trk_dir().join("sessions"))
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path().join("briefing.md")).unwrap())
        .collect();
    assert!(briefings.iter().any(|text| {
        text.contains("### dispatch\n\nMeasure before changing the code.")
            && text.contains("### review\n\nVerify {{ literal }} evidence.")
    }));
    for id in [&older, &unrelated, &blocked] {
        assert_eq!(e.ok(&["show", id, "--with", "claims"])["claims"], json!([]));
    }
    let full = e.ok(&["worker", "tick", "tagged"]);
    assert_tick(&full, "tagged", 2, 2, false);
    assert_results(&full, &[]);
}

#[test]
fn worker_tag_removed_between_selection_and_admission_is_skipped() {
    let e = Env::new();
    configure(
        &e,
        "[tags]\ndispatch = 'Dispatch carefully'\n[workers.tagged]\nquery = '@tagged'\nslots = 1\n[views.tagged]\nquery = 'tag=dispatch'\nlimit = 1\n",
    );
    let id = e.create(&["Retag before admission", "--tag", "dispatch"]);
    let preflight = e.repo().join("selected");
    let release = e.repo().join("release");
    launcher_argv(
        &e,
        "available",
        &[
            "sh",
            "-c",
            "touch \"$1\"; n=0; while [ ! -f \"$2\" ]; do n=$((n+1)); [ \"$n\" -lt 1000 ] || exit 1; sleep 0.01; done",
            "trk-preflight",
            preflight.to_str().unwrap(),
            release.to_str().unwrap(),
        ],
    );
    let output = e.repo().join("tick.json");
    let mut command = e.std_cmd();
    command
        .args(["--json", "worker", "tick", "tagged"])
        .stdout(std::fs::File::create(&output).unwrap())
        .stderr(Stdio::piped());
    let mut runner = CheckRunner::spawn_command(&e, command);
    check_wait_until("tagged selection before admission", || preflight.exists());
    e.ok(&["edit", &id, "--remove-tag", "dispatch"]);
    std::fs::write(release, "").unwrap();
    assert!(runner.wait().success());
    let envelope: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
    assert_eq!(envelope["ok"], true, "{envelope:#}");
    assert_results(&envelope["data"], &[(&id, "skipped")]);
    assert_eq!(launches(&e), [] as [String; 0]);
    assert_eq!(
        e.ok(&["show", &id, "--with", "claims"])["claims"],
        json!([])
    );
    assert_eq!(e.ok(&["show", &id])["state"], "open");
    assert_eq!(worker_status(&e, "tagged")["occupied"], 0);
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
    assert_eq!(launches(&e), [] as [String; 0]);
    for dry in [true, false] {
        let mut args = vec!["worker", "tick", "bugs"];
        if dry {
            args.push("--dry-run");
        }
        let data = e.ok(&args);
        assert_tick(&data, "bugs", 1, 0, dry);
        assert_results(&data, &[]);
        assert_eq!(data["decision"], "no_match");
        assert_eq!(data["attempts"], json!([]));
    }
    assert_eq!(
        e.ok(&["queue", "status"])["enabled"],
        queue_before["enabled"]
    );
    assert_eq!(launches(&e), [] as [String; 0]);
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
        assert_eq!(launches(&e), [] as [String; 0]);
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
        "schema = 2\n[workers.shared]\nquery = 'type=bug'\nslots = 5\n",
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
    configure(
        &e,
        "[tags]\ndispatch = 'Dispatch carefully'\n[workers.bugs]\nquery = 'tag=dispatch'\nslots = 1\n",
    );
    let manual = e.create(&[
        "Manual bug",
        "--type",
        "bug",
        "--tag",
        "dispatch",
        "-p",
        "P0",
    ]);
    let first = e.create(&[
        "Worker bug",
        "--type",
        "bug",
        "--tag",
        "dispatch",
        "-p",
        "P1",
    ]);
    let second = e.create(&[
        "Queued bug",
        "--type",
        "bug",
        "--tag",
        "dispatch",
        "-p",
        "P2",
    ]);
    e.ok(&["run", &manual, "--harness", "harnesses.omp"]);
    let data = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&data, "bugs", 1, 0, false);
    assert_results(&data, &[(&first, "started")]);
    let claim = e.ok(&["show", &first])["claim"].clone();
    e.ok(&["edit", &first, "--remove-tag", "dispatch"]);
    assert_eq!(e.ok(&["show", &first])["claim"], claim);
    let manual_actor = actor(&e, &manual);
    as_actor(
        &e,
        &manual_actor,
        &["wait", &manual, "--reason", "Choose a design"],
    );
    let resumed = e.ok(&["resume", &manual, "Continue outside the worker pool"]);
    assert_eq!(resumed["outcome"], "resumed");
    assert_eq!(resumed["actor"], manual_actor);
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
fn worker_wait_frees_capacity_and_immediate_wake_reuses_the_same_session() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let first = e.create(&["Repair failure", "--type", "bug", "-p", "P0"]);
    let second = e.create(&["Pending", "--type", "bug", "-p", "P1"]);
    let gate = e.gate(&first, "exit 1");
    let launched = e.ok(&["worker", "tick", "bugs"]);
    let run_id = launched["results"][0]["data"]["run_id"].clone();
    let original_claim = e.ok(&["show", &first])["claim"].clone();
    assert_eq!(original_claim["run_id"], run_id);
    let original_actor = actor(&e, &first);
    as_actor(
        &e,
        &original_actor,
        &[
            "wait",
            &first,
            "--gate",
            &gate,
            "--reason",
            "Repair when condition fails",
        ],
    );
    let waiting = e.ok(&["worker", "tick", "bugs", "--dry-run"]);
    assert_tick(&waiting, "bugs", 1, 0, true);
    assert_results(&waiting, &[(&second, "preview")]);
    assert_eq!(waiting["attempts"][0]["occupies_slot"], false);
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            let failure = trk_core::queue::QueueFailure {
                at: "2026-11-20T10:00:00Z".into(),
                message: "worker launcher failed earlier".into(),
                exit: Some(1),
                signal: None,
                consecutive_failures: 1,
                next_retry_at: None,
            };
            c.record_worker_failure("bugs", &failure)?;
            c.record_queue_failure(&trk_core::queue::QueueFailure {
                message: "waiting runner failed independently".into(),
                ..failure
            })
        })
        .unwrap();
    drop(store);
    let fleet = assert_worker_read_models(&e);
    let status = &fleet["workers"][0];
    assert_eq!(status["selection"]["decision"], "ready");
    assert_eq!(status["selection"]["issues"], json!([second]));
    assert_eq!(status["owned"], 1);
    assert_eq!(status["occupied"], 0);
    assert_eq!(status["available"], 1);
    assert_eq!(status["attempts"][0]["state"], "waiting");
    assert_eq!(status["attempts"][0]["issue"], first);
    assert_eq!(status["attempts"][0]["occupies_slot"], false);
    assert_eq!(fleet["queue"]["enabled"], false);
    assert_eq!(
        fleet["queue"]["last_failure"]["message"],
        "waiting runner failed independently"
    );
    assert_eq!(
        status["last_failure"]["message"],
        "worker launcher failed earlier"
    );
    let history = status["last_dispatch"].clone();
    let preview = e.ok(&["worker", "tick", "bugs", "--dry-run"]);
    assert_results(&preview, &[(&second, "preview")]);
    assert_eq!(worker_status(&e, "bugs")["last_dispatch"], history);
    let queue = e.ok(&["queue", "run", &first, "--no-gc"]);
    assert_eq!(queue["results"][0]["result"], "woken", "{queue:#}");
    let restored = e.ok(&["show", &first, "--with", "claims"]);
    assert_eq!(restored["claim"]["actor"], original_actor);
    assert_eq!(restored["claims"].as_array().unwrap().len(), 2);
    assert_eq!(restored["claim"]["run_id"], run_id);
    assert!(
        restored["claim"]["authority_generation"].as_i64().unwrap()
            > original_claim["authority_generation"].as_i64().unwrap()
    );
    let stale = e
        .cmd()
        .env("TRK_ACTOR", &original_actor)
        .env("TRK_RUN_ID", run_id.as_str().unwrap())
        .env(
            "TRK_AUTHORITY_GENERATION",
            original_claim["authority_generation"].to_string(),
        )
        .args(["--json", "close", &first])
        .output()
        .unwrap();
    assert!(!stale.status.success());
    assert_eq!(e.ok(&["show", &first])["claim"], restored["claim"]);
    let woken = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&woken, "bugs", 1, 1, false);
    assert_results(&woken, &[]);
    assert_eq!(woken["attempts"].as_array().unwrap().len(), 1);
    assert_eq!(woken["attempts"][0]["issue"], first);
    assert_eq!(woken["attempts"][0]["occupies_slot"], true);
    as_actor(&e, &original_actor, &["close", &first]);
    assert_results(&e.ok(&["worker", "tick", "bugs"]), &[(&second, "started")]);
}

#[test]
fn external_launcher_success_confirms_an_already_waiting_attempt() {
    for mode in ["chat", "human", "gate"] {
        let e = Env::new();
        configure(
            &e,
            "[capacity]\nslots=1\n[workers.pool]\nquery='state=open'\nslots=1\n",
        );
        let messages = record_deliveries(&e);
        let id = e.create(&["Fast wait"]);
        let gate = e.gate(&id, "echo observed >> observations; exit 1");
        launcher_argv(
            &e,
            "exists",
            &[
                "sh",
                "-c",
                "test \"$1\" = actual-terminal",
                "exists",
                "{name}",
            ],
        );
        let entered = e.repo().join("entered");
        let finish = e.repo().join("finish");
        launcher_argv(
            &e,
            "start",
            &[
                "sh",
                "-ec",
                "touch \"$1\"; n=0; while [ ! -f \"$2\" ]; do n=$((n+1)); [ \"$n\" -lt 2000 ]; sleep 0.01; done; echo actual-terminal",
                "launch",
                entered.to_str().unwrap(),
                finish.to_str().unwrap(),
            ],
        );
        let mut command = e.std_cmd();
        command
            .args(["--json", "worker", "tick", "pool"])
            .stdout(Stdio::null());
        let mut runner = CheckRunner::spawn_command(&e, command);
        check_wait_until("launch entered", || entered.exists());
        let owner = actor(&e, &id);
        if mode == "gate" {
            e.wait_named(&id, &gate, &[]);
            let result = e.ok(&["queue", "run", &id, "--no-gc"]);
            assert_eq!(result["results"][0]["result"], "deferred", "{result}");
        } else {
            as_actor(&e, &owner, &["wait", &id, "-r", "Decide"]);
            if mode == "chat" {
                as_actor(&e, &owner, &["resume", &id, "--chat-reply", "Continue"]);
                assert_eq!(e.ok(&["show", &id])["claim"]["authority_generation"], 2);
                as_actor(&e, &owner, &["wait", &id, "-r", "Another decision"]);
            } else {
                let result = e.ok(&["resume", &id, "--start-if-gone", "Continue"]);
                assert_eq!(result["outcome"], "queued");
            }
        }
        assert!(!messages.exists());
        let pending = worker_status(&e, "pool");
        assert_eq!(pending["occupied"], 1);
        assert_eq!(pending["attempts"][0]["phase"], "launching");
        std::fs::write(finish, "").unwrap();
        assert!(runner.wait().success());
        if mode == "chat" {
            let confirmed = worker_status(&e, "pool");
            assert_eq!(confirmed["occupied"], 0);
            assert_eq!(confirmed["available"], 1);
            let wait = e.ok(&["show", &id]);
            assert_eq!(
                wait["waiting"]["original_claim"]["terminal"],
                "actual-terminal"
            );
            assert_eq!(
                e.ok(&["resume", &id, "--start-if-gone", "Proceed"])["outcome"],
                "resumed"
            );
        }
        check_wait_until("delivery to actual terminal", || messages.exists());
        let confirmed = worker_status(&e, "pool");
        assert_eq!(confirmed["attempts"][0]["id"], pending["attempts"][0]["id"]);
        assert_eq!(confirmed["attempts"][0]["phase"], "started");
        assert_eq!(confirmed["occupied"], 1);
        let resumed = e.ok(&["show", &id]);
        assert_eq!(resumed["claim"]["actor"], owner);
        assert_eq!(resumed["claim"]["terminal"], "actual-terminal");
        assert_eq!(
            resumed["claim"]["authority_generation"],
            if mode == "chat" { 3 } else { 2 }
        );
        let sent = std::fs::read_to_string(&messages).unwrap();
        assert_eq!(sent.lines().next(), Some("actual-terminal"));
        if mode == "gate" {
            assert_eq!(
                std::fs::read_to_string(e.repo().join("observations")).unwrap(),
                "observed\n"
            );
            assert_eq!(resumed["wake_count"], 1);
        }
    }
}

#[test]
fn worker_exited_before_launcher_reply_replaces_only_the_confirmed_gone_route() {
    for mode in ["human", "gate", "failure"] {
        let success = mode != "failure";
        let e = Env::new();
        configure(
            &e,
            "[capacity]\nslots=1\n[workers.pool]\nquery='state=open'\nslots=1\n",
        );
        let id = e.create(&["Quick exit"]);
        let gate = e.gate(&id, "echo checked >> observations; exit 1");
        let wait = if mode == "gate" {
            "\"$1\" --json wait \"$2\" -r 'Review' --gate \"$3\" >/dev/null"
        } else {
            "\"$1\" --json wait \"$2\" -r 'Decision' >/dev/null"
        };
        let exited = e.repo().join("exited");
        let finish = e.repo().join("finish");
        let probes = e.repo().join("probes");
        e.configure(|config| {
            config["harnesses"]["omp"]["args"] = toml::Value::try_from(json!([
                "-ec",
                wait,
                "quick-harness",
                assert_cmd::cargo::cargo_bin("trk"),
                id,
                gate
            ]))
            .unwrap();
        });
        launcher_argv(
            &e,
            "start",
            &[
                "sh",
                "-ec",
                "if [ -f \"$2\" ]; then echo replacement; exit; fi; sh -c \"$1\"; touch \"$2\"; n=0; while [ ! -f \"$3\" ]; do n=$((n+1)); [ \"$n\" -lt 2000 ]; sleep 0.01; done; echo actual; exit \"$4\"",
                "quick-launch",
                "{shell_command}",
                exited.to_str().unwrap(),
                finish.to_str().unwrap(),
                if success { "0" } else { "23" },
            ],
        );
        launcher_argv(
            &e,
            "exists",
            &[
                "sh",
                "-c",
                "echo \"$1\" >> \"$2\"; test \"$1\" != actual",
                "probe",
                "{name}",
                probes.to_str().unwrap(),
            ],
        );
        let mut command = e.std_cmd();
        command
            .args(["--json", "worker", "tick", "pool"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut runner = CheckRunner::spawn_command(&e, command);
        check_wait_until("worker supervisor exit", || exited.exists());
        let before = e.ok(&["show", &id, "--with", "runs"]);
        assert_eq!(before["runs"][0]["outcome"], "session_ended");
        assert_eq!(
            before["runs"][0]["terminal"],
            before["waiting"]["original_claim"]["terminal"]
        );
        if mode == "gate" {
            let check = e.ok(&["queue", "run", &id, "--no-gc"]);
            assert_eq!(check["results"][0]["result"], "deferred", "{check}");
        } else {
            let request = e.ok(&["resume", &id, "--start-if-gone", "Proceed"]);
            assert_eq!(request["outcome"], "queued");
        }
        assert_eq!(worker_status(&e, "pool")["occupied"], 0);
        assert!(!probes.exists());
        std::fs::write(finish, "").unwrap();
        assert_eq!(runner.wait().success(), success);
        check_wait_until("queued continuation disposition", || {
            let issue = e.ok(&["show", &id, "--with", "runs"]);
            if success {
                issue["runs"][1]["phase"] == "started"
            } else {
                issue["state"] == "open"
            }
        });
        let after = e.ok(&["show", &id, "--with", "runs,claims"]);
        assert_eq!(after["runs"][0]["outcome"], "session_ended");
        if success {
            assert_eq!(after["runs"][0]["terminal"], "actual");
            assert_eq!(after["claims"][0]["terminal"], "actual");
            assert_eq!(after["claim"]["terminal"], "replacement");
            if mode == "gate" {
                assert_eq!(after["wake_count"], 1);
                assert_eq!(
                    std::fs::read_to_string(e.repo().join("observations")).unwrap(),
                    "checked\n"
                );
            }
            assert_eq!(after["runs"].as_array().unwrap().len(), 2);
            assert_eq!(worker_status(&e, "pool")["occupied"], 1);
            let observed = std::fs::read_to_string(probes).unwrap();
            assert!(observed.lines().any(|name| name == "actual"));
            assert!(!observed.contains(&format!("trk-{id}")));
        } else {
            assert_eq!(after["runs"].as_array().unwrap().len(), 1);
            assert!(!probes.exists());
        }
    }
}

#[test]
fn worker_failed_launch_retains_cleanup_identity_without_owning_the_proposal() {
    let e = Env::new();
    configure(&e, "[workers.pool]\nquery='state=open'\nslots=1\n");
    let id = e.create(&["Startup failure"]);
    launcher_argv(&e, "start", &["sh", "-c", "exit 23"]);
    let closed = e.repo().join("closed");
    launcher_argv(
        &e,
        "close",
        &[
            "sh",
            "-c",
            "touch \"$1\"",
            "close",
            closed.to_str().unwrap(),
        ],
    );
    let output = e
        .std_cmd()
        .args(["--json", "worker", "tick", "pool"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let before = e.ok(&["show", &id, "--with", "runs"]);
    assert_eq!(before["runs"][0]["terminal"], format!("trk-{id}"));
    assert_eq!(before["runs"][0]["terminal"], before["claim"]["terminal"]);
    assert_eq!(worker_status(&e, "pool")["occupied"], 1);
    as_actor(
        &e,
        &actor(&e, &id),
        &["release", &id, "-m", "Confirmed no session started"],
    );
    e.ok(&["close", &id]);
    let gc = e.ok(&["gc", &id]);
    assert_eq!(gc["issues"][0]["session_dir"]["status"], "removed", "{gc}");
    assert!(!closed.exists());
}

#[test]
fn worker_supervised_harness_wait_frees_its_slot_before_exit_without_closing_the_issue() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let first = e.create(&["Waiting harness", "--type", "bug", "-p", "P0"]);
    let second = e.create(&["Next harness", "--type", "bug", "-p", "P1"]);
    let ready = e.repo().join("harness-waiting");
    let finish = e.repo().join("finish-harness");
    let output = e.repo().join("supervised-tick.json");
    let path = e.trk_dir().join("config.toml");
    let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["harnesses"]["omp"].as_table_mut().unwrap().insert(
        "args".into(),
        toml::Value::try_from(json!([
            "-ec",
            "\"$1\" --json wait \"$2\" --reason 'Human decision still pending' >/dev/null; : > \"$3\"; n=0; while [ ! -f \"$4\" ]; do n=$((n+1)); [ \"$n\" -lt 1000 ] || exit 1; sleep 0.01; done",
            "worker-harness",
            assert_cmd::cargo::cargo_bin("trk"),
            first,
            ready,
            finish
        ])).unwrap(),
    );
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
    let idle = e.ok(&["worker", "tick", "bugs", "--dry-run"]);
    assert_tick(&idle, "bugs", 1, 0, true);
    assert_results(&idle, &[(&second, "preview")]);
    assert_eq!(idle["attempts"][0]["issue"], first);
    assert_eq!(idle["attempts"][0]["occupies_slot"], false);
    std::fs::write(finish, "").unwrap();
    assert!(runner.wait().success());
    let completed: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
    assert_eq!(completed["ok"], true, "{completed:#}");
    let waiting = e.ok(&["show", &first]);
    assert_eq!(waiting["state"], "waiting");
    assert!(waiting["claim"].is_null());
    assert_eq!(
        waiting["waiting"]["pending_work"],
        "Human decision still pending"
    );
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
fn worker_child_confirms_start_before_dispatcher_returns_and_expiry_frees_slot() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let first = e.create(&["Interrupted dispatcher", "--type", "bug", "-p", "P0"]);
    let ready = e.repo().join("harness-ready");
    let path = e.trk_dir().join("config.toml");
    let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["harnesses"]["omp"].as_table_mut().unwrap().insert(
        "args".into(),
        toml::Value::try_from(json!([
            "-c",
            ": > \"$1\"; while :; do sleep 0.02; done",
            "worker-harness",
            ready
        ]))
        .unwrap(),
    );
    std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
    // The launcher blocks until the supervisor exits, so no parent confirmation
    // can occur while the harness is running.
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
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut runner = CheckRunner::spawn_command(&e, command);
    check_wait_until("harness spawn", || ready.exists());
    check_wait_until("child worker confirmation", || {
        e.ok(&["worker", "tick", "bugs", "--dry-run"])["attempts"][0]["phase"] == "started"
    });
    let run = &e.ok(&["show", &first, "--with", "runs"])["runs"][0];
    assert_eq!(run["phase"], "started");
    // Kill without cleanup, including the still-blocked dispatching parent.
    assert!(check_signal(-i64::from(runner.child.id()), "-KILL"));
    assert!(!runner.wait().success());
    drop(runner);
    e.at(
        "2026-11-22T10:00:00Z",
        &["create", "--repo", ".", "Sweep expired launch"],
    );
    let status = e.ok(&["worker", "tick", "bugs", "--dry-run"]);
    assert_tick(&status, "bugs", 1, 0, true);
    assert_eq!(e.ok(&["show", &first])["state"], "open");
}

#[test]
fn worker_landing_completes_while_the_next_issue_occupies_the_only_slot() {
    let e = Env::new();
    configure_branch_worker(&e);
    git(&e.repo(), &["config", "user.name", "Worker landing test"]);
    git(&e.repo(), &["config", "user.email", "worker@example.test"]);
    // The fake launcher log is machine state, not an uncommitted deliverable.
    let mut exclude = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(e.repo().join(".git/info/exclude"))
        .unwrap();
    writeln!(exclude, "\n/launches").unwrap();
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
            "--gate",
            "local-merged",
            "--reason",
            "Land A",
        ],
    );
    let next = e.ok(&["worker", "tick", "bugs"]);
    assert_tick(&next, "bugs", 1, 0, false);
    assert_results(&next, &[(&second, "started")]);
    assert_eq!(next["occupied_after"], 1);
    assert_eq!(git(&e.repo(), &["rev-parse", "HEAD"]), base);
    assert!(!e.repo().join("landed-a").exists());
    let second_claim = e.ok(&["show", &second])["claim"].clone();
    let second_worktree = Path::new(second_claim["worktree"].as_str().unwrap());
    assert_eq!(git(second_worktree, &["rev-parse", "HEAD"]), base);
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
    assert_eq!(e.ok(&["show", &second])["claim"], second_claim);
    assert_eq!(git(second_worktree, &["rev-parse", "HEAD"]), base);
    assert_eq!(e.ok(&["queue", "status"])["enabled"], false);
    let status = worker_status(&e, "bugs");
    assert_eq!(status["occupied"], 1);
    assert_eq!(status["owned"], 1);
    assert_eq!(status["attempts"][0]["issue"], second);
    assert_eq!(
        launches(&e),
        [format!("trk-{first}"), format!("trk-{second}")]
    );
}

fn concurrent_ticks(same_worker: bool) {
    let e = Env::new();
    configure(
        &e,
        "[tags]\ndispatch = 'Dispatch carefully'\nreview = 'Review carefully'\n[workers.a]\nquery = '@dispatch'\nslots = 1\n[workers.b]\nquery = 'tag=review priority<=P1'\nslots = 1\n[views.dispatch]\nquery = 'tag=dispatch'\nsort = 'priority'\nlimit = 2\n",
    );
    let first = e.create(&[
        "Contended",
        "--type",
        "bug",
        "--tag",
        "dispatch",
        "--tag",
        "review",
        "-p",
        "P0",
    ]);
    let second = same_worker.then(|| {
        e.create(&[
            "Other candidate",
            "--type",
            "bug",
            "--tag",
            "dispatch",
            "-p",
            "P1",
        ])
    });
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
        e.ok(&["edit", &first, "-p", "P3"]);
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
    assert_eq!(launches(&e), [] as [String; 0]);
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
    configure_branch_worker(&e);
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
        "#!/bin/sh\nif [ \"$3\" = worktree ] && [ \"$4\" = add ]; then\n  printf '%s\\n' \"$$\" > \"$WORKER_PREPARING\"\n  while :; do sleep 0.02; done\nfi\nexec \"$WORKER_REAL_GIT\" \"$@\"\n",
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
    let mut git_pid = None;
    check_wait_until("worker reservation before launch", || {
        git_pid = std::fs::read_to_string(&preparing)
            .ok()
            .and_then(|pid| pid.trim().parse().ok());
        git_pid.is_some()
    });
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
    assert_eq!(launches(&e), [] as [String; 0]);
    // A new server must respect another live preparer, even though no
    // terminal exists yet. Its own execution child observes a full slot.
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["bugs"],
    };
    e.ok(&["worker", "start", "bugs"]);
    let previous = live["attempts"][0]["id"].clone();
    let dispatch = worker_status(&e, "bugs")["last_dispatch"]["at"].clone();
    check_wait_until("server observes live preparation", || {
        let status = worker_status(&e, "bugs");
        status["last_dispatch"]["at"] != dispatch && status["last_dispatch"]["decision"] == "full"
    });
    e.ok(&["server", "stop"]);
    assert_eq!(worker_status(&e, "bugs")["attempts"][0]["id"], previous);
    let preparer = preview["attempts"][0]["pid"].as_i64().unwrap();
    let owned = fixture_process::capture(&[preparer, git_pid.unwrap()]);
    // The reservation belongs to the request executor, not necessarily the
    // CLI proxy. Crash the whole owned group before releasing its leader PID.
    runner.kill_group();
    assert!(!runner.wait().success());
    fixture_process::assert_exited(&owned);
    let dead_preview = e.ok(&["worker", "tick", "bugs", "--dry-run"]);
    assert_tick(&dead_preview, "bugs", 1, 1, true);
    assert_results(&dead_preview, &[]);
    assert_eq!(
        dead_preview["attempts"][0]["id"],
        preview["attempts"][0]["id"]
    );
    launcher_argv(&e, "exists", &["sh", "-c", "exit 0"]);
    e.ok(&["server", "start"]);
    check_wait_until("server recovers dead pre-launch reservation", || {
        let status = worker_status(&e, "bugs");
        status["attempts"][0]["phase"] == "started" && status["attempts"][0]["issue"] == id
    });
    assert_ne!(worker_status(&e, "bugs")["attempts"][0]["id"], previous);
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
        let status = worker_status(&e, "bugs");
        assert_eq!(status["occupied"], 1);
        assert_eq!(status["available"], 0);
        assert_eq!(status["selection"]["decision"], "full");
        assert_eq!(status["attempts"][0]["phase"], "launching");
        assert!(status["attempts"][0]["state"].is_string());
        assert!(
            status["attempts"][0]["diagnostic"]
                .as_str()
                .unwrap()
                .contains("inspect")
        );
    }
    let pretty = e
        .std_cmd()
        .args(["--format", "pretty", "worker", "tick", "bugs", "--dry-run"])
        .output()
        .unwrap();
    assert!(pretty.status.success());
    let pretty = String::from_utf8(pretty.stdout).unwrap();
    assert!(pretty.contains(&first), "{pretty}");
    assert!(pretty.contains("launching"), "{pretty}");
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
        &["create", "--repo", ".", "Newer", "--type", "bug"],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let newest = e.at(
        "2026-11-20T12:00:00Z",
        &["create", "--repo", ".", "Newest", "--type", "bug"],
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
    assert_eq!(launches(&e), [] as [String; 0]);
}

#[test]
fn worker_preparation_failure_reports_issue_and_continues_later_selected_work() {
    let e = Env::new();
    configure(&e, "[workers.all]\nquery = 'state=open'\nslots = 2\n");
    e.configure(|config| {
        config["agents"].as_table_mut().unwrap().insert(
            "broken".into(),
            toml::Value::try_from(json!({
                "extends": "std.agents.implementer", "instructions": ["prompts.broken"]
            }))
            .unwrap(),
        );
        config["prompts"].as_table_mut().unwrap().insert(
            "broken".into(),
            toml::Value::try_from(json!({
                "source": "inline", "text": "{{ missing_worker_value }}"
            }))
            .unwrap(),
        );
        config["routes"]["bug"]
            .as_table_mut()
            .unwrap()
            .insert("agent".into(), toml::Value::String("agents.broken".into()));
    });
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
    let status = worker_status(&e, "all");
    assert_eq!(status["occupied"], 1);
    let expected: Vec<Value> = data["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| {
            json!({
                "issue": result["issue"],
                "status": result["status"],
                "error": result["error"],
                "run_id": result["data"]["run_id"],
            })
        })
        .collect();
    assert_eq!(status["last_dispatch"]["results"], json!(expected));
    assert!(status["last_dispatch"]["at"].is_string());
}

#[test]
fn worker_queries_never_override_readiness() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 5\n");
    let prerequisite = e.create(&["Prerequisite"]);
    let blocked = e.create(&[
        "Blocked bug",
        "--type",
        "bug",
        "--blocked-by",
        &prerequisite,
    ]);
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

// Keep detached project processes inside the lifetime of their isolated Env,
// including when an assertion unwinds before the explicit stop assertions.
struct SupervisedWorkers<'a> {
    env: &'a Env,
    names: &'a [&'a str],
}

impl Drop for SupervisedWorkers<'_> {
    fn drop(&mut self) {
        let mut args = vec!["worker", "stop"];
        args.extend_from_slice(self.names);
        let _ = self.env.run(&args);
        let _ = self.env.run(&["queue", "stop"]);
        let _ = self.env.run(&["server", "stop"]);
    }
}

fn worker_status(e: &Env, name: &str) -> Value {
    e.ok(&["worker", "status", name])
}

fn await_launches(e: &Env, count: usize) {
    check_wait_until("supervised worker admissions", || {
        launches(e).len() >= count
    });
    assert_eq!(launches(e).len(), count);
}

#[test]
fn worker_stop_all_preserves_sessions_and_queue_and_includes_removed_definitions() {
    for queue_enabled in [false, true] {
        let e = Env::new();
        configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 2\n");
        let active = e.create(&["Active bug", "--type", "bug"]);
        let waiting = e.create(&["Waiting bug", "--type", "bug"]);
        let gate = e.gate(&waiting, "exit 75");
        // The settings transaction and resumed server use wall time. Keep
        // the active session's lease live across both, not already expired.
        e.at(
            &jiff::Timestamp::now().to_string(),
            &["worker", "tick", "bugs"],
        );
        as_actor(
            &e,
            &actor(&e, &waiting),
            &[
                "wait",
                &waiting,
                "--reason",
                "Keep waiting",
                "--gate",
                &gate,
            ],
        );
        let _cleanup = SupervisedWorkers {
            env: &e,
            names: &["bugs"],
        };
        let active_before = e.ok(&["show", &active, "--with", "runs,claims"]);
        let waiting_before = e.ok(&["show", &waiting, "--with", "runs,claims"]);
        // Keep the pending gate untouched when the post-stop reads bring
        // the local listener up. Only worker stop is under test here.
        let fence = std::fs::File::create(e.trk_dir().join("queue-runner.lock")).unwrap();
        fence.try_lock().unwrap();
        let mut store =
            trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default())
                .unwrap();
        store
            .write("human:alice@example.com", false, |c| {
                c.set_worker_enabled("bugs", true)?;
                c.set_worker_enabled("removed", true)?;
                c.set_worker_enabled("paused", true)?;
                c.set_worker_enabled("paused", false)?;
                c.set_queue_enabled(queue_enabled)?;
                Ok(())
            })
            .unwrap();
        drop(store);
        let queue = e.ok(&["queue", "status"]);
        let attempts = worker_status(&e, "bugs")["attempts"].clone();
        let paused = worker_status(&e, "paused");
        let definitions = std::fs::read(e.trk_dir().join("config.toml")).unwrap();

        let stopped = e.ok(&["worker", "stop", "--all"]);
        let workers = stopped["workers"].as_array().unwrap();
        assert_eq!(
            workers
                .iter()
                .map(|w| w["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["bugs", "removed"]
        );
        assert!(workers.iter().all(|w| w["enabled"] == false));
        assert_eq!(worker_status(&e, "removed")["enabled"], false);
        assert_eq!(worker_status(&e, "bugs")["enabled"], false);
        assert_eq!(worker_status(&e, "bugs")["attempts"], attempts);
        assert_eq!(worker_status(&e, "paused"), paused);
        assert_eq!(e.ok(&["queue", "status"]), queue);
        assert_eq!(
            e.ok(&["show", &active, "--with", "runs,claims"]),
            active_before
        );
        assert_eq!(
            e.ok(&["show", &waiting, "--with", "runs,claims"]),
            waiting_before
        );
        assert_eq!(
            std::fs::read(e.trk_dir().join("config.toml")).unwrap(),
            definitions
        );
        let log = e.ok(&["log"]);
        assert_eq!(e.ok(&["worker", "stop", "--all"]), json!({"workers": []}));
        assert_eq!(e.ok(&["log"]), log);
    }
}

#[test]
fn worker_stop_all_empty_and_named_output_remain_idempotent() {
    let e = Env::new();
    configure(&e, "");
    assert_eq!(e.ok(&["worker", "stop", "--all"]), json!({"workers": []}));
    let output = e
        .cmd()
        .args(["--format", "pretty", "worker", "stop", "--all"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim_end(),
        "workers disabled; existing sessions unchanged:"
    );
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            for name in ["a", "b", "c"] {
                c.set_worker_enabled(name, true)?;
            }
            Ok(())
        })
        .unwrap();
    drop(store);
    let single = e.ok(&["worker", "stop", "a"]);
    assert_eq!(single["workers"][0]["name"], "a");
    assert_eq!(single["workers"][0]["enabled"], false);
    assert_eq!(e.ok(&["worker", "stop", "a"]), single);
    assert_eq!(worker_status(&e, "b")["enabled"], true);
    let output = e
        .cmd()
        .args(["--format", "pretty", "worker", "stop", "c", "b"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim_end(),
        "workers disabled; existing sessions unchanged: c, b"
    );
    let multiple = e.ok(&["worker", "stop", "c", "b"]);
    assert_eq!(multiple["workers"][0]["name"], "c");
    assert_eq!(multiple["workers"][1]["name"], "b");
    assert!(
        multiple["workers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|w| w["enabled"] == false)
    );
}

#[test]
fn worker_stop_all_rejects_invalid_arguments_and_agents_without_mutation() {
    let e = Env::new();
    configure(&e, "");
    let before = run_launch::tracker_bytes(&e.trk_dir());
    for args in [
        vec!["worker", "stop"],
        vec!["worker", "stop", "a", "--all"],
        vec!["worker", "stop", "--all", "a", "b"],
    ] {
        let output = e.cmd().arg("--json").args(&args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert_eq!(output.stdout, [] as [u8; 0]);
        assert_ne!(output.stderr, [] as [u8; 0]);
    }
    for args in [
        vec!["worker", "stop", "--all"],
        vec!["worker", "stop", "a"],
        vec!["worker", "stop", "a", "b"],
    ] {
        let output = e
            .cmd()
            .env("TRK_ACTOR", "agent:omp:stop-all-test")
            .arg("--json")
            .args(&args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(envelope["error"]["code"], "not_permitted");
    }
    assert_eq!(run_launch::tracker_bytes(&e.trk_dir()), before);
    let help = e.cmd().args(["worker", "stop", "--help"]).output().unwrap();
    assert!(help.status.success());
    let text = String::from_utf8(help.stdout).unwrap();
    assert!(text.contains("--all"));
    assert!(text.contains("removed definitions"));
}

#[test]
fn worker_supervision_lifecycle_is_human_only_idempotent_and_independent() {
    let e = Env::new();
    configure(
        &e,
        "[workers.a]\nquery = 'type=bug'\nslots = 1\n[workers.b]\nquery = 'type=change'\nslots = 1\n",
    );
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["a", "b"],
    };
    for operation in ["start", "stop"] {
        let mut command = e.cmd();
        let output = command
            .env("TRK_ACTOR", "agent:omp:supervision-test")
            .args(["--json", "worker", operation, "a", "b"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(envelope["error"]["code"], "not_permitted", "{envelope:#}");
    }
    assert_eq!(worker_status(&e, "a")["enabled"], false);
    let first = e.ok(&["worker", "start", "a", "b"]);
    assert_eq!(first["workers"].as_array().unwrap().len(), 2);
    let pid = first["supervisor_pid"].as_i64().unwrap();
    let original = worker_status(&e, "a");
    assert_eq!(original["worker"], "a");
    assert_eq!(original["enabled"], true);
    assert_eq!(original["set_by"], "human:alice@example.com");
    assert!(original["set_at"].is_string());
    let second = e.ok(&["worker", "start", "a", "b"]);
    assert_eq!(second["supervisor_pid"], pid);
    assert_eq!(worker_status(&e, "a")["set_at"], original["set_at"]);
    let queue = e.ok(&["queue", "status"]);
    assert_eq!(queue["enabled"], false);
    assert!(queue["supervisor"].is_null());
    assert_eq!(original["supervisor"]["pid"], pid);
    e.ok(&["worker", "stop", "a"]);
    e.ok(&["worker", "stop", "a"]);
    assert_eq!(worker_status(&e, "a")["enabled"], false);
    assert_eq!(worker_status(&e, "b")["enabled"], true);
    assert_eq!(worker_status(&e, "b")["supervisor"]["pid"], pid);
    e.ok(&["worker", "stop", "b"]);
    assert_eq!(e.ok(&["server", "status"])["running"], true);
    assert!(e.ok(&["queue", "status"])["supervisor"].is_null());
    e.ok(&["server", "stop"]);
    e.ok(&["server", "start"]);
    for name in ["a", "b"] {
        assert_eq!(worker_status(&e, name)["intent"], "paused");
        assert_eq!(worker_status(&e, name)["status"], "disabled");
    }
    assert_eq!(e.ok(&["queue", "status"])["status"], "stopped");
}

#[test]
fn server_shutdown_finishes_admitted_launch_and_preserves_worker_intent() {
    let e = Env::new();
    configure(
        &e,
        "[workers.bugs]\nquery = 'type=bug'\nslots = 2\n[workers.disabled]\nquery = 'type=change'\nslots = 1\n",
    );
    let first = e.create(&["Admitted", "--type", "bug", "-p", "P0"]);
    let next = e.create(&["Backlog", "--type", "bug"]);
    let disabled = e.create(&["Disabled"]);
    let entered = e.repo().join("launch-entered");
    let release = e.repo().join("launch-release");
    launcher_argv(
        &e,
        "start",
        &[
            "sh",
            "-c",
            "touch \"$3\"; while [ ! -f \"$4\" ]; do sleep 0.02; done; printf '%s\\n' \"$1\" >> \"$2\"",
            "trk-launch",
            "{name}",
            e.repo().join("launches").to_str().unwrap(),
            entered.to_str().unwrap(),
            release.to_str().unwrap(),
        ],
    );
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            c.set_worker_enabled("bugs", true)
        })
        .unwrap();
    e.ok(&["server", "start"]);
    check_wait_until("automatic launcher to enter", || entered.exists());

    let mut stopping = CheckRunner::spawn_command(&e, {
        let mut command = e.std_cmd();
        command
            .args(["--json", "server", "stop", "--force"])
            .stdout(Stdio::null());
        command
    });
    check_wait_until("force stop waiting for admitted worker", || {
        let status = e.ok(&["server", "status"]);
        status["shutdown"]["force"] == true && status["shutdown"]["worker"] == "bugs"
    });
    assert!(stopping.child.try_wait().unwrap().is_none());
    assert_eq!(launches(&e), [] as [String; 0]);
    std::fs::write(&release, "").unwrap();
    assert!(stopping.wait().success());
    assert_eq!(launches(&e), [format!("trk-{first}")]);
    let offline = e.ok(&["server", "status"]);
    assert_eq!(offline["running"], false);
    assert_eq!(offline["automation"]["workers_enabled"], 1);
    assert_eq!(offline["automation"]["queue"]["enabled"], false);
    assert_eq!(worker_status(&e, "bugs")["occupied"], 1);
    assert_eq!(worker_status(&e, "disabled")["enabled"], false);

    // A read, not a worker enable command, restarts only the saved worker.
    e.ok(&["show", &first]);
    await_launches(&e, 2);
    assert_eq!(
        launches(&e),
        [format!("trk-{first}"), format!("trk-{next}")]
    );
    for id in [&first, &next] {
        let issue = e.ok(&["show", id, "--with", "claims"]);
        assert_eq!(issue["state"], "claimed");
        assert_eq!(issue["claims"].as_array().unwrap().len(), 1);
    }
    assert_eq!(e.ok(&["show", &disabled])["state"], "open");
    assert_eq!(e.ok(&["queue", "status"])["status"], "stopped");
    e.ok(&["server", "stop"]);
}

#[test]
fn worker_launch_during_drain_does_not_extend_admission_to_its_session() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let issue = e.create(&["Admitted session", "--type", "bug"]);
    e.ok(&["server", "stop"]);

    let entered = e.repo().join("launch-entered");
    let release = e.repo().join("launch-release");
    let host = e.repo().join("host-read.json");
    let session = e.repo().join("session-read.json");
    let nested_stop = e.repo().join("session-stop.json");
    let binary = assert_cmd::cargo::cargo_bin("trk");
    e.configure(|config| {
        config["harnesses"]["omp"]["args"] = toml::Value::try_from(json!([
            "-ec",
            r#"test "$TRK_DRAIN_FIXTURE" = retained
test -z "${_TRK_SERVER_CONTINUATION+x}"
_TRK_SERVER_CONTINUATION="$_TRK_SERVER_STOP_ANCESTRY" "$1" --json show "$TRK_ISSUE" > "$2" || :
if "$1" --json server stop --force > "$3"; then exit 1; fi"#,
            "worker-harness",
            binary,
            session,
            nested_stop,
        ]))
        .unwrap();
    });
    // Make both tracking reads while this launcher is still admitted. The
    // first is a launcher dependency, the second belongs to the new session.
    launcher_argv(
        &e,
        "start",
        &[
            "sh",
            "-ec",
            r#": > "$2"; n=0; while [ ! -f "$3" ]; do n=$((n+1)); [ "$n" -lt 500 ] || exit 1; sleep 0.02; done
"$4" --json show "$5" > "$6"
TRK_DRAIN_FIXTURE=retained sh -c "$1""#,
            "worker-launcher",
            "{shell_command}",
            entered.to_str().unwrap(),
            release.to_str().unwrap(),
            binary.to_str().unwrap(),
            &issue,
            host.to_str().unwrap(),
        ],
    );
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            c.set_worker_enabled("bugs", true)
        })
        .unwrap();
    e.ok(&["server", "start"]);
    check_wait_until("worker launcher to enter", || entered.exists());

    let mut stopping = CheckRunner::spawn_command(&e, {
        let mut command = e.std_cmd();
        command
            .args(["--json", "server", "stop"])
            .stdout(Stdio::null());
        command
    });
    check_wait_until("server draining the admitted worker", || {
        e.ok(&["server", "status"])["shutdown"]["worker"] == "bugs"
    });
    assert!(stopping.child.try_wait().unwrap().is_none());
    std::fs::write(release, "").unwrap();
    assert!(stopping.wait().success());

    let read = |path| -> Value { serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap() };
    let host = read(host);
    assert_eq!(host["ok"], true, "{host:#}");
    assert_eq!(host["data"]["id"], issue, "{host:#}");
    let session = read(session);
    assert_eq!(session["ok"], false, "{session:#}");
    assert_eq!(session["error"]["code"], "busy", "{session:#}");
    let stop = read(nested_stop);
    assert_eq!(stop["error"]["code"], "busy", "{stop:#}");
    assert!(
        stop["error"]["message"]
            .as_str()
            .unwrap()
            .contains("server that is waiting for it"),
        "{stop:#}"
    );
}

#[test]
fn queue_only_never_admits_workers_and_worker_only_never_checks_conditions() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["bugs"],
    };
    let bug = e.create(&["Ready bug", "--type", "bug"]);
    let marker = e.repo().join("condition-ran");
    let condition = format!("printf checked > '{}'; exit 75", marker.display());
    let waiting = e.waiting("Pending condition", &condition);
    e.ok(&["queue", "start", "--pause", "1s", "--no-gc"]);
    check_wait_until("queue-only condition execution", || marker.exists());
    assert_eq!(launches(&e), [] as [String; 0]);
    assert_eq!(e.ok(&["show", &bug])["state"], "open");
    e.ok(&["queue", "stop"]);
    std::fs::remove_file(&marker).unwrap();
    e.ok(&["worker", "start", "bugs"]);
    await_launches(&e, 1);
    std::thread::sleep(Duration::from_millis(150));
    assert!(!marker.exists());
    assert_eq!(e.ok(&["show", &waiting])["state"], "waiting");
}

#[test]
fn mixed_supervision_dispatches_during_slow_checks_and_checks_when_slots_are_full() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 2\n");
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["bugs"],
    };
    let entered = e.repo().join("condition-entered");
    let release = e.repo().join("condition-release");
    let condition = format!(
        "touch '{}'; n=0; while [ ! -f '{}' ]; do n=$((n+1)); [ \"$n\" -lt 500 ] || exit 1; sleep 0.01; done",
        entered.display(),
        release.display()
    );
    let waiting = e.waiting("Slow condition", &condition);
    // The server deliberately drops the invoking CLI's fixed TRK_NOW. Use
    // its clock for wake leases too, or a fresh repair looks expired.
    e.at(
        &jiff::Timestamp::now().to_string(),
        &["queue", "start", "--pause", "1s", "--no-gc"],
    );
    check_wait_until("slow queue condition entering", || entered.exists());
    // The watcher was started without a shared limit. The worker still has
    // two slots, so only a current installation policy can defer this wake.
    e.configure(|config| {
        config.insert(
            "capacity".into(),
            toml::Value::try_from(json!({"slots":1})).unwrap(),
        );
    });
    let first = e.create(&["Dispatch during check", "--type", "bug"]);
    let gate = e.gate(&first, "exit 1");
    e.ok(&["worker", "start", "bugs"]);
    await_launches(&e, 1);
    assert_eq!(e.ok(&["show", &first])["state"], "claimed");
    assert_eq!(e.ok(&["show", &waiting])["state"], "waiting");
    let first_actor = actor(&e, &first);
    as_actor(
        &e,
        &first_actor,
        &[
            "wait",
            &first,
            "--reason",
            "repair after check",
            "--gate",
            &gate,
        ],
    );
    assert_eq!(worker_status(&e, "bugs")["occupied"], 0);
    let other = e.create(&["Use the free slot", "--type", "bug"]);
    await_launches(&e, 2);
    assert_eq!(worker_status(&e, "bugs")["occupied"], 1);
    std::fs::write(&release, "").unwrap();
    check_wait_until("queue progress with full worker slots", || {
        e.ok(&["show", &waiting])["state"] == "open"
    });
    check_wait_until("gate result retained while the other issue runs", || {
        worker_status(&e, "bugs")["resumptions"] == json!([first])
    });
    as_actor(&e, &actor(&e, &other), &["close", &other]);
    check_wait_until("eligible wake after capacity returns", || {
        let issue = e.ok(&["show", &first]);
        issue["state"] == "claimed"
            && issue["wake_count"] == 1
            && issue["claim"]["actor"] == first_actor
    });
    e.ok(&["worker", "stop", "bugs"]);
    assert_eq!(e.ok(&["show", &first])["state"], "claimed");
    assert_eq!(
        worker_status(&e, "bugs")["attempts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(e.ok(&["queue", "status"])["enabled"], true);
    e.ok(&["worker", "start", "bugs"]);
    e.ok(&["queue", "stop"]);
    assert_eq!(worker_status(&e, "bugs")["enabled"], true);
    let disabled = e.repo().join("disabled-check");
    e.waiting("Do not check", &format!("touch '{}'", disabled.display()));
    let next = e.create(&["Dispatch after queue stop", "--type", "bug"]);
    as_actor(&e, &actor(&e, &first), &["close", &first]);
    await_launches(&e, 3);
    assert_eq!(e.ok(&["show", &next])["state"], "claimed");
    assert!(!disabled.exists());
}

#[test]
fn supervised_workers_round_robin_overlapping_queries_and_stop_preserves_other_workers() {
    let e = Env::new();
    configure(
        &e,
        "[tags]\ndispatch = 'Dispatch carefully'\nreview = 'Review carefully'\n[workers.a]\nquery = '@dispatch'\nslots = 2\n[workers.b]\nquery = 'tag=review'\nslots = 2\n[views.dispatch]\nquery = 'tag=dispatch'\nsort = 'priority'\nlimit = 5\n",
    );
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["a", "b"],
    };
    for n in 0..5 {
        e.create(&[
            &format!("Bug {n}"),
            "--type",
            "bug",
            "--tag",
            "dispatch",
            "--tag",
            "review",
        ]);
    }
    let ids: Vec<String> = e
        .ok(&["ready", "@dispatch"])
        .as_array()
        .unwrap()
        .iter()
        .map(|issue| issue["id"].as_str().unwrap().to_owned())
        .collect();
    e.ok(&["worker", "start", "a", "b"]);
    await_launches(&e, 4);
    let a = worker_status(&e, "a");
    let b = worker_status(&e, "b");
    let owners: Vec<_> = ids[..4]
        .iter()
        .map(|id| {
            let owns_a = a["attempts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|attempt| attempt["issue"] == *id);
            let owns_b = b["attempts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|attempt| attempt["issue"] == *id);
            assert_ne!(owns_a, owns_b, "{id}: {a:#} {b:#}");
            owns_a
        })
        .collect();
    assert_ne!(
        owners[0], owners[1],
        "first two admissions must rotate workers"
    );
    assert_eq!(owners[0], owners[2]);
    assert_eq!(owners[1], owners[3]);
    e.ok(&["worker", "stop", "a"]);
    assert_eq!(worker_status(&e, "a")["attempts"], a["attempts"]);
    let released = b["attempts"][0]["issue"].as_str().unwrap();
    as_actor(&e, &actor(&e, released), &["close", released]);
    await_launches(&e, 5);
    assert_eq!(worker_status(&e, "b")["enabled"], true);
    assert_eq!(e.ok(&["show", &ids[4]])["state"], "claimed");
    let launched = launches(&e);
    let unique: std::collections::HashSet<_> = launched.iter().collect();
    assert_eq!(unique.len(), 5, "{launched:?}");
    for id in &ids {
        assert_eq!(
            e.ok(&["show", id, "--with", "claims"])["claims"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    let disabled_condition = e.repo().join("disabled-condition");
    e.waiting(
        "Disabled queue",
        &format!("touch '{}'", disabled_condition.display()),
    );
    e.ok(&["queue", "stop"]);
    assert_eq!(worker_status(&e, "b")["enabled"], true);
    std::thread::sleep(Duration::from_millis(100));
    assert!(!disabled_condition.exists());
}

#[test]
fn supervised_worker_failure_backs_off_without_starving_healthy_worker() {
    let e = Env::new();
    configure(
        &e,
        "[workers.broken]\nquery = 'type=bug'\nslots = 1\n[workers.healthy]\nquery = 'type=change'\nslots = 1\n",
    );
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["broken", "healthy"],
    };
    e.configure(|config| {
        config["agents"].as_table_mut().unwrap().insert(
            "broken".into(),
            toml::Value::try_from(json!({
                "extends": "std.agents.implementer", "instructions": ["prompts.broken"]
            }))
            .unwrap(),
        );
        config["prompts"].as_table_mut().unwrap().insert(
            "broken".into(),
            toml::Value::try_from(json!({
                "source": "inline", "text": "{{ missing_worker_value }}"
            }))
            .unwrap(),
        );
        config["routes"]["bug"]
            .as_table_mut()
            .unwrap()
            .insert("agent".into(), toml::Value::String("agents.broken".into()));
    });
    e.create(&["Broken task", "--type", "bug", "-p", "P0"]);
    let healthy = e.create(&["Healthy task"]);
    e.ok(&["worker", "start", "broken", "healthy"]);
    await_launches(&e, 1);
    assert_eq!(e.ok(&["show", &healthy])["state"], "claimed");
    check_wait_until("worker failure backoff registration", || {
        worker_status(&e, "broken")["last_failure"]["next_retry_at"].is_string()
    });
    let failure = worker_status(&e, "broken")["last_failure"].clone();
    assert!(failure["consecutive_failures"].as_u64().unwrap() >= 1);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(worker_status(&e, "broken")["last_failure"], failure);
    e.ok(&["worker", "stop", "broken"]);
    assert!(worker_status(&e, "broken")["last_failure"]["next_retry_at"].is_null());
}

#[test]
fn concurrent_worker_lifecycle_and_supervisor_restart_reconcile_without_duplicates() {
    let e = Env::new();
    configure(
        &e,
        "[workers.a]\nquery = 'type=bug'\nslots = 1\n[workers.b]\nquery = 'type=change'\nslots = 1\n",
    );
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["a", "b"],
    };
    e.ok(&["worker", "start", "a", "b"]);
    let start = e
        .std_cmd()
        .args(["--json", "worker", "start", "a"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stop = e
        .std_cmd()
        .args(["--json", "worker", "stop", "b"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    for child in [start, stop] {
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(envelope["ok"], true, "{envelope:#}");
    }
    assert_eq!(worker_status(&e, "a")["enabled"], true);
    assert_eq!(worker_status(&e, "b")["enabled"], false);
    e.ok(&["worker", "start", "b"]);
    let bug = e.create(&["Active bug", "--type", "bug"]);
    let change = e.create(&["Active change"]);
    await_launches(&e, 2);
    let original_a = worker_status(&e, "a");
    let original_b = worker_status(&e, "b");
    let pid = kill_worker_supervisor(&e);
    check_wait_until("killed coordinator observed down", || {
        worker_status(&e, "a")["status"] == "down"
    });
    assert_eq!(worker_status(&e, "a")["enabled"], true);
    assert_eq!(worker_status(&e, "b")["enabled"], true);
    e.ok(&["server", "start"]);
    assert_ne!(worker_status(&e, "a")["supervisor"]["pid"], pid);
    assert_eq!(worker_status(&e, "a")["set_at"], original_a["set_at"]);
    assert_eq!(worker_status(&e, "b")["set_at"], original_b["set_at"]);
    assert_eq!(worker_status(&e, "a")["attempts"], original_a["attempts"]);
    assert_eq!(worker_status(&e, "b")["attempts"], original_b["attempts"]);
    let next = e.create(&["Next change"]);
    as_actor(&e, &actor(&e, &change), &["close", &change]);
    await_launches(&e, 3);
    assert_eq!(e.ok(&["show", &next])["state"], "claimed");
    assert_eq!(e.ok(&["show", &bug])["state"], "claimed");
    let recorded = launches(&e);
    let unique: std::collections::HashSet<_> = recorded.iter().collect();
    assert_eq!(unique.len(), recorded.len(), "{recorded:?}");
}

fn kill_worker_supervisor(e: &Env) -> i64 {
    let status = e.ok(&["worker", "list"]);
    let supervisor = &status["workers"][0]["supervisor"];
    let pid = supervisor["pid"].as_i64().unwrap();
    let started_at = supervisor["started_at"].as_str().unwrap();
    assert!(trk_core::system::process_started_before(pid, started_at));
    let supervisor = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
    rustix::process::kill_process(supervisor, rustix::process::Signal::KILL).unwrap();
    pid
}

#[test]
fn worker_admission_distinguishes_lock_contention_from_io_errors() {
    use rustix::fs::{FlockOperation, flock};

    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let path = e.trk_dir().join("worker-dispatch.lock");
    let lock = std::fs::File::create(&path).unwrap();
    flock(&lock, FlockOperation::LockExclusive).unwrap();
    assert_eq!(e.ok(&["worker", "admit", "bugs"])["busy"], true);
    drop(lock);
    assert_eq!(e.ok(&["worker", "admit", "bugs"])["skipped"], true);
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let (code, envelope) = e.run(&["worker", "admit", "bugs"]);
    assert_ne!(code, 0, "{envelope:#}");
    assert_eq!(envelope["ok"], false);
    assert_ne!(envelope["data"]["busy"], true);
}

#[test]
fn supervised_release_defers_only_that_issue_across_admissions() {
    let e = Env::new();
    configure(
        &e,
        "[tags]\nauto-run = 'Dispatch when ready'\n[workers.bugs]\nquery = '@auto'\nslots = 1\n[workers.overlap]\nquery = '@auto'\nslots = 1\n[views.auto]\nquery = 'tag=auto-run'\nlimit = 1\n",
    );
    let first = e.create(&["Persistent blocker", "--tag", "auto-run", "-p", "P0"]);
    let second = e.create(&["Other work", "--tag", "auto-run", "-p", "P1"]);
    // Drive exactly one real scheduler admission per subprocess, without a
    // background coordinator competing for the slot or a wall-clock sleep.
    e.ok(&["server", "stop"]);
    let mut store = trk_core::Store::open(
        &e.trk_dir().join("trk.db"),
        trk_core::StoreOpts {
            now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    let operator = "human:alice@example.com";
    let enable = |store: &mut trk_core::Store, enabled| {
        store
            .write(operator, false, |c| {
                c.set_worker_enabled("bugs", enabled)?;
                c.set_worker_enabled("overlap", enabled)
            })
            .unwrap();
    };
    enable(&mut store, true);
    let admit = |at| e.at(at, &["worker", "admit", "bugs"]);
    let release = |store: &mut trk_core::Store, admission: &Value, at: &str| {
        store.opts.now = Some(at.parse().unwrap());
        let actor = admission["results"][0]["data"]["actor"].as_str().unwrap();
        store
            .write(actor, false, |c| {
                c.note(&first, "The external problem is still unresolved.", None)?;
                c.release_claim(&first, false, Some("Not safe to retry yet"))
            })
            .unwrap();
    };

    let initial = admit("2026-11-20T10:00:00Z");
    assert_results(&initial, &[(&first, "started")]);
    release(&mut store, &initial, "2026-11-20T10:00:01Z");

    let other = admit("2026-11-20T10:00:02Z");
    assert_results(&other, &[(&second, "started")]);
    assert_eq!(other["release_backoff"]["issue"], first);
    let second_actor = other["results"][0]["data"]["actor"].as_str().unwrap();
    store
        .write(second_actor, false, |c| {
            c.close(&second, "done", None, false)
        })
        .unwrap();
    let overlap = e.at("2026-11-20T10:00:03Z", &["worker", "admit", "overlap"]);
    assert_results(&overlap, &[]);
    assert_eq!(overlap["release_backoff"]["issue"], first);
    for at in ["2026-11-20T10:00:03Z", "2026-11-20T10:05:00Z"] {
        let deferred = admit(at);
        assert_results(&deferred, &[]);
        assert_eq!(deferred["decision"], "release_backoff");
        assert_eq!(deferred["release_backoff"]["issue"], first);
        assert_eq!(
            deferred["release_backoff"]["retry_at"],
            "2026-11-20T10:05:01Z"
        );
    }

    let retried = admit("2026-11-20T10:05:01Z");
    assert_results(&retried, &[(&first, "started")]);
    release(&mut store, &retried, "2026-11-20T10:05:02Z");
    assert_results(&admit("2026-11-20T10:05:03Z"), &[]);
    assert_eq!(launches(&e).len(), 3);

    enable(&mut store, false);
    e.ok(&["server", "start"]);
    let status = e.at("2026-11-20T10:05:04Z", &["worker", "status", "bugs"]);
    assert_eq!(status["selection"]["decision"], "release_backoff");
    assert_eq!(status["selection"]["release_backoff"]["issue"], first);
    assert!(status["last_failure"].is_null());
    let manual = e.at("2026-11-20T10:05:04Z", &["run", &first]);
    assert_eq!(manual["status"], "started");
    let manual_actor = manual["actor"].as_str().unwrap();
    store.opts.now = Some("2026-11-20T10:05:05Z".parse().unwrap());
    store
        .write(manual_actor, false, |c| {
            c.release_claim(&first, false, None)
        })
        .unwrap();
    e.at(
        "2026-11-20T10:05:06Z",
        &["edit", &first, "--remove-tag", "auto-run"],
    );
    e.ok(&["server", "stop"]);
    enable(&mut store, true);
    for at in ["2026-11-20T10:05:07Z", "2026-11-20T10:11:00Z"] {
        let unmatched = admit(at);
        assert_results(&unmatched, &[]);
        assert_eq!(unmatched["decision"], "no_match");
    }
    assert_eq!(launches(&e).len(), 4);
}

#[test]
fn stopped_worker_rejects_hidden_admission_without_launching() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["bugs"],
    };
    e.ok(&["worker", "start", "bugs"]);
    e.ok(&["worker", "stop", "bugs"]);
    let bug = e.create(&["Do not admit", "--type", "bug"]);
    let result = e.ok(&["worker", "admit", "bugs"]);
    assert_eq!(result["skipped"], true, "{result:#}");
    assert_eq!(launches(&e), [] as [String; 0]);
    assert_eq!(e.ok(&["show", &bug])["state"], "open");
    assert_eq!(worker_status(&e, "bugs")["attempts"], json!([]));
}

#[test]
fn external_launch_failure_retains_uncertain_slot_and_retry_across_supervisor_restart() {
    let e = Env::new();
    configure(
        &e,
        "[workers.broken]\nquery = 'type=bug'\nslots = 1\n[workers.healthy]\nquery = 'type=change'\nslots = 1\n",
    );
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["broken", "healthy"],
    };
    let broken = e.create(&["Unconfirmed external launch", "--type", "bug", "-p", "P0"]);
    let healthy = e.create(&["Healthy external launch"]);
    let launches_path = e.repo().join("launches");
    let broken_terminal = format!("trk-{broken}");
    launcher_argv(
        &e,
        "start",
        &[
            "sh",
            "-c",
            "printf '%s\\n' \"$1\" >> \"$2\"; if [ \"$1\" = \"$3\" ]; then exit 23; fi",
            "worker-launch",
            "{name}",
            launches_path.to_str().unwrap(),
            &broken_terminal,
        ],
    );
    e.ok(&["worker", "start", "broken", "healthy"]);
    await_launches(&e, 2);
    check_wait_until("external launch failure persisted", || {
        worker_status(&e, "broken")["last_failure"].is_object()
    });
    assert_eq!(e.ok(&["show", &healthy])["state"], "claimed");
    let recorded_launches = launches(&e);
    let before = worker_status(&e, "broken");
    let mut failure: trk_core::queue::QueueFailure =
        serde_json::from_value(before["last_failure"].clone()).unwrap();
    assert!(failure.message.contains("launcher start failed"));
    assert_eq!(before["occupied"], 1);
    assert_eq!(before["attempts"][0]["issue"], broken);
    assert_eq!(before["attempts"][0]["phase"], "launching");
    let old_pid = kill_worker_supervisor(&e);
    check_wait_until("failed-launch supervisor down", || {
        worker_status(&e, "broken")["status"] == "down"
    });

    // Set only the deadline in the disposable store so restart can exercise
    // pending and elapsed backoff without relying on a 10-second wall-clock window.
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    let mut set_retry_deadline = |failure: &mut trk_core::queue::QueueFailure,
                                  at: jiff::Timestamp| {
        failure.next_retry_at = Some(at.to_string());
        store
            .write("human:alice@example.com", false, |c| {
                c.record_worker_failure("broken", failure)
            })
            .unwrap();
    };
    set_retry_deadline(&mut failure, jiff::Timestamp::MAX);
    e.ok(&["server", "start"]);
    let after = worker_status(&e, "broken");
    assert_eq!(after["enabled"], true);
    assert_ne!(after["supervisor"]["pid"], old_pid);
    assert_eq!(after["status"], "backoff");
    assert_eq!(after["last_failure"], json!(failure));
    assert_eq!(after["attempts"], before["attempts"]);

    let queued = e.create(&["Still needs the broken worker slot", "--type", "bug"]);
    check_wait_until("admission to observe pending backoff", || {
        let admission = e.ok(&["worker", "admit", "broken"]);
        if admission["busy"] == true {
            return false;
        }
        assert_eq!(admission["skipped"], true, "{admission:#}");
        true
    });
    assert_eq!(worker_status(&e, "broken")["last_failure"], json!(failure));

    set_retry_deadline(&mut failure, jiff::Timestamp::MIN);
    check_wait_until("supervisor to consume elapsed backoff", || {
        worker_status(&e, "broken")["last_failure"]["next_retry_at"].is_null()
    });
    failure.next_retry_at = None;
    let retried = worker_status(&e, "broken");
    assert_eq!(retried["last_failure"], json!(failure));
    assert_eq!(retried["occupied"], 1);
    assert_eq!(retried["attempts"], before["attempts"]);
    assert_eq!(e.ok(&["show", &queued])["state"], "open");
    assert_eq!(launches(&e), recorded_launches);
}

#[test]
fn server_only_upgrade_restart_preserves_enabled_workers_and_queue_options() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["bugs"],
    };
    let worker = e.ok(&["worker", "start", "bugs"]);
    let queue = e.ok(&["queue", "start", "--pause", "2s", "--no-gc"]);
    assert_eq!(queue["supervisor_pid"], worker["supervisor_pid"]);
    let before = worker_status(&e, "bugs");
    e.ok(&["server", "stop"]);
    assert_eq!(worker_status(&e, "bugs")["status"], "down");
    assert_eq!(e.ok(&["queue", "status"])["status"], "down");
    e.ok(&["server", "start"]);
    assert_eq!(worker_status(&e, "bugs")["status"], "running");
    assert_eq!(worker_status(&e, "bugs")["set_at"], before["set_at"]);
    let mut live = Value::Null;
    check_wait_until("queue to resume with worker", || {
        live = e.ok(&["queue", "status"]);
        live["runner"]["pid"].is_i64()
    });
    assert_eq!(
        live["runner"]["pid"],
        worker_status(&e, "bugs")["supervisor"]["pid"]
    );
    assert_eq!(live["runner"]["pause_seconds"], 2);
    let store = trk_core::Store::open_read_only(
        &e.trk_dir().join("trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    let options = store
        .read(None, |c: &trk_core::Ctx<'_>| c.queue_watch_options())
        .unwrap();
    assert_eq!(options, ("2s".to_owned(), true));
    drop(store);
    let marker = e.repo().join("worker-first-check");
    let waiting = e.waiting(
        "Worker-first queue check",
        &format!("touch '{}'", marker.display()),
    );
    check_wait_until("worker-first queue condition", || {
        e.ok(&["show", &waiting])["state"] == "open"
    });
    assert!(marker.exists());
    assert_eq!(worker_status(&e, "bugs")["enabled"], true);
    let bug = e.create(&["Worker remains live", "--type", "bug"]);
    await_launches(&e, 1);
    assert_eq!(e.ok(&["show", &bug])["state"], "claimed");
    let claim = e.ok(&["show", &bug])["claim"].clone();
    e.ok(&["server", "stop"]);
    assert_eq!(worker_status(&e, "bugs")["occupied"], 1);
    e.ok(&["server", "start"]);
    assert_eq!(e.ok(&["show", &bug])["claim"], claim);
    assert_eq!(launches(&e), [format!("trk-{bug}")]);
}

#[test]
fn concurrent_worker_and_queue_controls_share_server_but_not_intent() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["bugs"],
    };
    e.ok(&["queue", "start", "--no-gc"]);
    let start = e
        .std_cmd()
        .args(["--json", "worker", "start", "bugs"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stop = e
        .std_cmd()
        .args(["--json", "worker", "stop", "bugs"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let queue = e
        .std_cmd()
        .args(["--json", "queue", "start", "--no-gc"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let results: Vec<Value> = [start, stop, queue]
        .into_iter()
        .map(|child| {
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(envelope["ok"], true, "{envelope:#}");
            envelope["data"].clone()
        })
        .collect();
    assert_eq!(results[0]["supervisor_pid"], results[2]["supervisor_pid"]);
    assert_eq!(
        worker_status(&e, "bugs")["supervisor"]["pid"],
        results[0]["supervisor_pid"]
    );
    assert_eq!(e.ok(&["queue", "status"])["enabled"], true);
    e.ok(&["worker", "stop", "bugs"]);
    let bug = e.create(&["Stopped after race", "--type", "bug"]);
    assert_eq!(e.ok(&["worker", "admit", "bugs"])["skipped"], true);
    assert_eq!(launches(&e), [] as [String; 0]);
    assert_eq!(e.ok(&["show", &bug])["state"], "open");
}

fn assert_worker_read_models(e: &Env) -> Value {
    let list = e.ok(&["worker", "list"]);
    let dashboard = e.ok(&["dashboard"]);
    assert_eq!(list["workers"], dashboard["workers"]);
    assert_eq!(list["queue"], dashboard["queue"]);
    for worker in list["workers"].as_array().unwrap() {
        let name = worker["worker"].as_str().unwrap();
        let mut status = worker_status(e, name);
        assert_eq!(status["queue"], list["queue"]);
        status.as_object_mut().unwrap().remove("queue");
        assert_eq!(&status, worker);
        let output = e
            .std_cmd()
            .args(["--format", "pretty", "worker", "status", name])
            .output()
            .unwrap();
        assert!(output.status.success());
        let pretty = String::from_utf8(output.stdout).unwrap();
        for field in ["worker", "intent", "status"] {
            assert!(pretty.contains(worker[field].as_str().unwrap()), "{pretty}");
        }
        if let Some(query) = worker["query"].as_str() {
            assert!(pretty.contains(query), "{pretty}");
        }
        assert!(
            pretty.contains(worker["selection"]["decision"].as_str().unwrap()),
            "{pretty}"
        );
        assert!(
            pretty.contains(worker["next_action"].as_str().unwrap()),
            "{pretty}"
        );
        let slots = worker["slots"]
            .as_u64()
            .map_or_else(|| "?".into(), |n| n.to_string());
        assert!(
            pretty.contains(&format!("{}/{slots} slots occupied", worker["occupied"])),
            "{pretty}"
        );
        for attempt in worker["attempts"].as_array().unwrap() {
            assert!(
                pretty.contains(attempt["issue"].as_str().unwrap()),
                "{pretty}"
            );
            assert!(
                pretty.contains(attempt["state"].as_str().unwrap()),
                "{pretty}"
            );
            assert!(
                pretty.contains(attempt["diagnostic"].as_str().unwrap()),
                "{pretty}"
            );
        }
        if let Some(message) = worker["last_failure"]["message"].as_str() {
            assert!(pretty.contains(message), "{pretty}");
        }
    }
    let pretty = e
        .std_cmd()
        .args(["--format", "pretty", "worker", "list"])
        .output()
        .unwrap();
    assert!(pretty.status.success());
    let pretty = String::from_utf8(pretty.stdout).unwrap();
    assert!(
        pretty.contains(list["queue"]["status"].as_str().unwrap()),
        "{pretty}"
    );
    if let Some(message) = list["queue"]["last_failure"]["message"].as_str() {
        assert!(pretty.contains(message), "{pretty}");
    }
    if list["workers"].as_array().unwrap().is_empty() {
        assert!(
            pretty.contains("No workers configured or retained"),
            "{pretty}"
        );
    }
    list
}

#[test]
fn worker_read_models_agree_and_leave_configured_selection_read_only() {
    let e = Env::new();
    configure(
        &e,
        "[workers.bugs]\nquery = 'type=bug'\nslots = 2\n[workers.empty]\nquery = 'priority=P0'\nslots = 1\n[workers.zero]\nquery = '@zero'\nslots = 1\n[views.zero]\nquery = 'state=open'\nlimit = 0\n",
    );
    let issue = e.create(&["Preview only", "--type", "bug"]);
    let before = e.ok(&["log"]);
    let database = std::fs::read(e.trk_dir().join("trk.db")).unwrap();
    let list = assert_worker_read_models(&e);
    let workers = list["workers"].as_array().unwrap();
    let bugs = workers.iter().find(|w| w["worker"] == "bugs").unwrap();
    assert_eq!(bugs["intent"], "configured");
    assert_eq!(bugs["status"], "disabled");
    assert_eq!(bugs["configured"], true);
    assert_eq!(bugs["enabled"], false);
    assert!(bugs["set_by"].is_null());
    assert!(bugs["set_at"].is_null());
    assert!(bugs["last_dispatch"].is_null());
    assert_eq!(bugs["slots"], 2);
    assert_eq!(bugs["occupied"], 0);
    assert_eq!(bugs["available"], 2);
    assert_eq!(
        bugs["selection"],
        json!({"decision":"ready","issues":[issue],"error":null})
    );
    assert_eq!(
        workers.iter().find(|w| w["worker"] == "empty").unwrap()["selection"]["decision"],
        "no_match"
    );
    assert_eq!(
        workers.iter().find(|w| w["worker"] == "zero").unwrap()["selection"]["decision"],
        "view_limit"
    );
    assert_eq!(std::fs::read(e.trk_dir().join("trk.db")).unwrap(), database);
    assert_eq!(e.ok(&["log"]), before);
    assert_eq!(launches(&e), [] as [String; 0]);
    assert!(!e.trk_dir().join("sessions").exists());
    assert_eq!(
        e.ok(&["show", &issue, "--with", "claims"])["claims"],
        json!([])
    );
}

#[test]
fn worker_read_models_keep_removed_configuration_ownership_and_report_unknown_names() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let issue = e.create(&["Owned after removal", "--type", "bug"]);
    e.ok(&["worker", "tick", "bugs"]);
    configure(&e, "");
    let list = assert_worker_read_models(&e);
    let worker = &list["workers"][0];
    assert_eq!(worker["worker"], "bugs");
    assert_eq!(worker["configured"], false);
    assert_eq!(worker["intent"], "unconfigured");
    assert_eq!(worker["status"], "unconfigured");
    assert!(worker["query"].is_null());
    assert!(worker["slots"].is_null());
    assert_eq!(worker["occupied"], 1);
    assert_eq!(worker["attempts"][0]["issue"], issue);
    assert_eq!(worker["selection"]["decision"], "unconfigured");
    assert!(worker["next_action"].is_string());
    let (code, error) = e.run(&["worker", "status", "unknown"]);
    assert_ne!(code, 0);
    assert_eq!(error["error"]["code"], "not_found");
}

#[test]
fn worker_read_models_empty_invalid_paused_and_enabled_down_states() {
    let e = Env::new();
    configure(&e, "");
    assert_eq!(assert_worker_read_models(&e)["workers"], json!([]));
    configure(
        &e,
        "[workers.invalid]\nquery = '@missing'\nslots = 1\n[workers.paused]\nquery = 'state=open'\nslots = 1\n[workers.down]\nquery = 'state=open'\nslots = 1\n",
    );
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            for name in ["paused", "down", "removed"] {
                c.set_worker_enabled(name, true)?;
                if name != "down" {
                    c.set_worker_enabled(name, false)?;
                }
            }
            Ok(())
        })
        .unwrap();
    drop(store);
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["down"],
    };
    let list = e.ok(&["worker", "list"]);
    let workers = list["workers"].as_array().unwrap();
    let invalid = workers.iter().find(|w| w["worker"] == "invalid").unwrap();
    assert_eq!(invalid["selection"]["decision"], "invalid_query");
    assert!(!invalid["selection"]["error"].is_null());
    let paused = workers.iter().find(|w| w["worker"] == "paused").unwrap();
    assert_eq!(paused["intent"], "paused");
    assert_eq!(paused["status"], "disabled");
    assert_eq!(paused["set_by"], "human:alice@example.com");
    let down = workers.iter().find(|w| w["worker"] == "down").unwrap();
    assert_eq!(down["intent"], "enabled");
    assert_eq!(down["status"], "down");
    assert!(down["supervisor"].is_null());
    assert_eq!(
        workers.iter().find(|w| w["worker"] == "removed").unwrap()["configured"],
        false
    );
    assert_eq!(list["queue"]["enabled"], false);
    assert_eq!(launches(&e), [] as [String; 0]);
    let dashboard = e.ok(&["dashboard"]);
    let resumed = dashboard["workers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["worker"] == "down")
        .unwrap();
    assert_eq!(resumed["status"], "running");
    assert_eq!(resumed["set_by"], down["set_by"]);
    assert_eq!(dashboard["queue"]["status"], "stopped");
}

#[test]
fn inline_worker_persists_and_repeatedly_admits_only_ready_epic_matches() {
    let e = Env::new();
    configure(&e, "# Preserve this project comment.\n");
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["waiting-gates"],
    };
    e.ok(&["epic", "create", "waiting-gates"]);
    let other = e.create(&["Outside epic", "-p", "P0"]);
    let blocked = e.create(&[
        "Blocked",
        "--epic",
        "waiting-gates",
        "--blocked-by",
        &other,
        "-p",
        "P0",
    ]);
    let first = e.create(&["First", "--epic", "waiting-gates", "-p", "P1"]);
    let second = e.create(&["Second", "--epic", "waiting-gates", "-p", "P2"]);
    let args = [
        "worker",
        "start",
        "waiting-gates",
        "--query",
        "epic=waiting-gates",
        "--slots",
        "1",
    ];
    let started = e.ok(&args);
    await_launches(&e, 1);
    assert_eq!(launches(&e), [format!("trk-{first}")]);
    let original = worker_status(&e, "waiting-gates");
    assert_eq!(original["query"], "epic=waiting-gates");
    assert_eq!(original["slots"], 1);
    let config = std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap();
    assert!(config.contains("# Preserve this project comment."));
    assert_eq!(e.ok(&args)["supervisor_pid"], started["supervisor_pid"]);
    assert_eq!(
        worker_status(&e, "waiting-gates")["set_at"],
        original["set_at"]
    );
    assert_eq!(
        std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap(),
        config
    );
    let first_actor = actor(&e, &first);
    as_actor(
        &e,
        &first_actor,
        &["wait", &first, "--reason", "Human decision"],
    );
    await_launches(&e, 2);
    let waiting = worker_status(&e, "waiting-gates");
    assert_eq!(waiting["owned"], 2);
    assert_eq!(waiting["occupied"], 1);
    let owners = waiting["attempts"].as_array().unwrap();
    assert!(owners.iter().any(|a| {
        a["issue"] == first && a["state"] == "waiting" && a["occupies_slot"] == false
    }));
    assert!(owners.iter().any(|a| {
        a["issue"] == second && a["state"] == "claimed" && a["occupies_slot"] == true
    }));
    assert_eq!(waiting["selection"]["decision"], "full");
    // Exercise repeated supervised admissions while waiting, not merely a preview.
    for _ in 0..2 {
        check_wait_until("explicit admission between supervised dispatches", || {
            let admission = e.ok(&["worker", "admit", "waiting-gates"]);
            if admission["busy"] == true {
                return false;
            }
            assert_eq!(admission["decision"], "full", "{admission:#}");
            true
        });
    }
    assert_eq!(e.ok(&["show", &second])["state"], "claimed");
    e.ok(&["worker", "stop", "waiting-gates"]);
    assert_eq!(worker_status(&e, "waiting-gates")["occupied"], 1);
    assert_eq!(e.ok(&["worker", "list"])["workers"][0]["enabled"], false);
    e.ok(&["close", &first]);
    e.ok(&["worker", "start", "waiting-gates"]);
    await_launches(&e, 2);
    assert_eq!(
        launches(&e),
        [format!("trk-{first}"), format!("trk-{second}")]
    );
    assert_eq!(worker_status(&e, "waiting-gates")["occupied"], 1);
    for id in [&other, &blocked] {
        assert_eq!(e.ok(&["show", id])["state"], "open");
    }
    assert_eq!(e.ok(&["queue", "status"])["enabled"], false);
}

#[test]
fn inline_worker_invalid_inputs_and_agent_controls_have_no_durable_side_effects() {
    let e = Env::new();
    configure(&e, "");
    let config = std::fs::read(e.trk_dir().join("config.toml")).unwrap();
    for args in [
        vec!["worker", "start", "new", "--query", "type=bug"],
        vec!["worker", "start", "new", "--slots", "1"],
        vec![
            "worker", "start", "new", "--query", "type=bug", "--slots", "0",
        ],
        vec![
            "worker", "start", "new", "--query", "type=bug", "--slots", "-1",
        ],
        vec![
            "worker", "start", "new", "--query", "type=bug", "--slots", "1.5",
        ],
        vec![
            "worker",
            "start",
            "new",
            "--query",
            "type=bug",
            "--slots",
            "18446744073709551615",
        ],
        vec!["worker", "start", "new", "--query", "", "--slots", "1"],
        vec![
            "worker", "start", " ", "--query", "type=bug", "--slots", "1",
        ],
        vec![
            "worker", "start", "a", "b", "--query", "type=bug", "--slots", "1",
        ],
        vec![
            "worker",
            "start",
            "new",
            "--query",
            "priority<=",
            "--slots",
            "1",
        ],
        vec![
            "worker", "start", "new", "--query", "@missing", "--slots", "1",
        ],
    ] {
        let output = e.std_cmd().args(["--json"]).args(&args).output().unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert_eq!(
            std::fs::read(e.trk_dir().join("config.toml")).unwrap(),
            config
        );
        assert_eq!(
            e.ok(&["worker", "list"])["workers"]
                .as_array()
                .unwrap()
                .as_slice(),
            [] as [serde_json::Value; 0]
        );
        assert!(e.ok(&["queue", "status"])["supervisor"].is_null());
        assert_eq!(launches(&e), [] as [String; 0]);
    }
    let output = e
        .std_cmd()
        .env("TRK_ACTOR", "agent:omp:inline-worker")
        .args([
            "--json", "worker", "start", "new", "--query", "type=bug", "--slots", "1",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["error"]["code"], "not_permitted");
    assert_eq!(
        std::fs::read(e.trk_dir().join("config.toml")).unwrap(),
        config
    );
    assert_eq!(
        e.ok(&["worker", "list"])["workers"]
            .as_array()
            .unwrap()
            .as_slice(),
        [] as [serde_json::Value; 0]
    );
}

#[test]
fn inline_worker_conflicts_and_concurrent_definitions_do_not_replace_policy() {
    let e = Env::new();
    configure(
        &e,
        "[workers.existing]\nquery = '@empty'\nslots = 1\n[views.empty]\nquery = 'type=bug'\nlimit = 0\n",
    );
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["existing", "new"],
    };
    let config = std::fs::read(e.trk_dir().join("config.toml")).unwrap();
    assert!(
        e.run(&[
            "worker",
            "start",
            "existing",
            "--query",
            "type=change",
            "--slots",
            "1"
        ])
        .0 != 0
    );
    assert!(
        e.run(&[
            "worker", "start", "existing", "--query", "@empty", "--slots", "2"
        ])
        .0 != 0
    );
    assert_eq!(
        std::fs::read(e.trk_dir().join("config.toml")).unwrap(),
        config
    );
    assert_eq!(worker_status(&e, "existing")["enabled"], false);
    let children: Vec<_> = ["1", "2"]
        .into_iter()
        .map(|slots| {
            e.std_cmd()
                .args([
                    "--json", "worker", "start", "new", "--query", "@empty", "--slots", slots,
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let results: Vec<_> = children
        .into_iter()
        .map(|child| child.wait_with_output().unwrap())
        .collect();
    assert_eq!(
        results
            .iter()
            .filter(|output| output.status.success())
            .count(),
        1
    );
    let status = worker_status(&e, "new");
    assert_eq!(status["enabled"], true);
    assert_eq!(status["selection"]["decision"], "view_limit");
    assert_eq!(launches(&e), [] as [String; 0]);
    e.ok(&["worker", "stop", "new"]);
    let config = std::fs::read(e.trk_dir().join("config.toml")).unwrap();
    let other_slots = if status["slots"] == 1 { "2" } else { "1" };
    assert!(
        e.run(&[
            "worker",
            "start",
            "new",
            "--query",
            "@empty",
            "--slots",
            other_slots
        ])
        .0 != 0
    );
    assert_eq!(
        std::fs::read(e.trk_dir().join("config.toml")).unwrap(),
        config
    );
    assert_eq!(worker_status(&e, "new")["enabled"], false);
    e.ok(&["worker", "start", "new"]);
    assert_eq!(worker_status(&e, "new")["slots"], status["slots"]);
}

#[test]
fn inline_worker_preserves_inline_tables_and_validated_names() {
    let rex = super::rex_launch::Rex::new(false, false);
    let e = &rex.e;
    let name = "quoted-worker";
    let _cleanup = SupervisedWorkers {
        env: e,
        names: &[name],
    };
    let path = e.trk_dir().join("config.toml");
    let previous = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("workers = {{ existing = {{ query = 'type=research', slots = 2 }} }} # retained\n{previous}")).unwrap();
    let before = std::fs::read(&path).unwrap();
    assert_ne!(
        e.run(&[
            "worker",
            "start",
            "bad.name",
            "--query",
            "type=research",
            "--slots",
            "1"
        ])
        .0,
        0
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(e.ok(&["queue", "status"])["supervisor"].is_null());
    let args = [
        "worker",
        "start",
        name,
        "--query",
        "type=research",
        "--slots",
        "1",
    ];
    rex.ok(&args);
    let status = worker_status(e, name);
    assert_eq!(status["query"], "type=research");
    assert_eq!(status["slots"], 1);
    assert_eq!(status["enabled"], true);
    assert_eq!(worker_status(e, "existing")["slots"], 2);
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("# retained"));
    assert!(saved.ends_with(&previous));
    rex.ok(&args);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
    e.ok(&["worker", "stop", name]);
    assert_eq!(worker_status(e, name)["enabled"], false);
}

fn retired_worker(e: &Env, name: &str) {
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            c.set_worker_enabled(name, true)?;
            c.record_worker_dispatch(name, &json!({"decision": "no_match"}))?;
            c.record_worker_failure(
                name,
                &trk_core::queue::QueueFailure {
                    at: "2026-11-20T10:00:00Z".into(),
                    message: "retired definition missing".into(),
                    exit: None,
                    signal: None,
                    consecutive_failures: 1,
                    next_retry_at: None,
                },
            )?;
            c.set_worker_enabled(name, false)?;
            Ok(())
        })
        .unwrap();
}

#[test]
fn worker_forget_removes_only_retired_diagnostics_and_is_idempotent() {
    let e = Env::new();
    configure(&e, "[workers.replacement]\nquery = 'type=bug'\nslots = 1\n");
    retired_worker(&e, "legacy");
    let issue = e.create(&["Preserved history"]);
    let before_issue = e.ok(&["show", &issue, "--with", "runs,claims"]);
    let before_log = e.ok(&["log", &issue]);
    let queue = e.ok(&["queue", "status"]);
    let replacement = worker_status(&e, "replacement");
    let config = std::fs::read(e.trk_dir().join("config.toml")).unwrap();
    let resource = e.repo().join("retained-resource");
    std::fs::write(&resource, "untouched").unwrap();
    let mut command = e.cmd();
    command.env("TRK_ACTOR", "agent:test:cleanup");
    let result = resume::success(command, &["worker", "forget", "legacy"]);
    assert_eq!(result["status"], "forgotten");
    assert_eq!(result["removed"], true);
    assert_eq!(result["actor"], "agent:test:cleanup");
    assert_eq!(result["history_retained"], true);
    assert_eq!(worker_status(&e, "replacement"), replacement);
    assert_eq!(e.ok(&["queue", "status"]), queue);
    assert_eq!(
        e.ok(&["show", &issue, "--with", "runs,claims"]),
        before_issue
    );
    assert_eq!(e.ok(&["log", &issue]), before_log);
    assert_eq!(
        std::fs::read(e.trk_dir().join("config.toml")).unwrap(),
        config
    );
    assert_eq!(std::fs::read_to_string(resource).unwrap(), "untouched");
    let list = assert_worker_read_models(&e);
    assert_eq!(list["workers"].as_array().unwrap().len(), 1);
    assert_eq!(
        e.run(&["worker", "status", "legacy"]).1["error"]["code"],
        "not_found"
    );
    let log = e.ok(&["log"]);
    for name in ["legacy", "missing"] {
        let result = e.ok(&["worker", "forget", name]);
        assert_eq!(result["status"], "absent");
        assert_eq!(result["removed"], false);
    }
    assert_eq!(e.ok(&["log"]), log);
    let output = e
        .std_cmd()
        .args(["--format", "pretty", "worker", "forget", "legacy"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("Worker legacy: absent")
    );
    configure(&e, "[workers.legacy]\nquery = 'type=bug'\nslots = 1\n");
    let reconfigured = worker_status(&e, "legacy");
    assert_eq!(reconfigured["intent"], "configured");
    assert_eq!(reconfigured["enabled"], false);
    assert!(reconfigured["last_failure"].is_null());
    assert!(reconfigured["last_dispatch"].is_null());
    retired_worker(&e, "pretty-retired");
    let output = e
        .std_cmd()
        .args(["--format", "pretty", "worker", "forget", "pretty-retired"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("Worker pretty-retired: forgotten")
    );
}

#[test]
fn worker_forget_refuses_configured_enabled_and_waiting_workers() {
    let e = Env::new();
    configure(&e, "[workers.owned]\nquery = 'type=bug'\nslots = 1\n");
    assert_eq!(
        e.run(&["worker", "forget", "owned"]).1["error"]["code"],
        "invalid_state"
    );
    let issue = e.create(&["Waiting ownership", "--type", "bug"]);
    e.ok(&["worker", "tick", "owned"]);
    as_actor(
        &e,
        &actor(&e, &issue),
        &["wait", &issue, "--reason", "retain ownership"],
    );
    configure(&e, "");
    retired_worker(&e, "enabled");
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            c.set_worker_enabled("enabled", true)
        })
        .unwrap();
    drop(store);
    for (name, code) in [("owned", "busy"), ("enabled", "invalid_state")] {
        let before = e.ok(&["log"]);
        let status = worker_status(&e, name);
        let (exit, error) = e.run(&["worker", "forget", name]);
        assert_ne!(exit, 0);
        assert_eq!(error["error"]["code"], code, "{error:#}");
        assert!(error["error"]["hint"].is_string());
        assert_eq!(worker_status(&e, name), status);
        assert_eq!(e.ok(&["log"]), before);
    }
}

#[test]
fn worker_forget_rechecks_lifecycle_changes_and_stale_ticks_cannot_recreate_it() {
    let e = Env::new();
    configure(&e, "");
    for change in ["configure", "enable", "admit"] {
        retired_worker(&e, "legacy");
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(e.trk_dir().join("queue-control.lock"))
            .unwrap();
        lock.lock().unwrap();
        let mut child = e
            .std_cmd()
            .args(["--json", "worker", "forget", "legacy"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            child.try_wait().unwrap().is_none(),
            "cleanup must wait for lifecycle lock"
        );
        if change == "configure" {
            configure(&e, "[workers.legacy]\nquery = 'type=bug'\nslots = 1\n");
        } else {
            let issue = e.create(&["Concurrent admission", "--type", "bug"]);
            let mut store =
                trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default())
                    .unwrap();
            store
                .write("human:alice@example.com", false, |c| {
                    if change == "enable" {
                        c.set_worker_enabled("legacy", true)?;
                    } else {
                        c.reserve_worker("legacy", 1, &issue, trk_core::ops::ClaimOpts::default())?;
                    }
                    Ok(())
                })
                .unwrap();
        }
        drop(lock);
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success());
        let error: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            error["error"]["code"],
            if change == "admit" {
                "busy"
            } else {
                "invalid_state"
            }
        );
        assert!(worker_status(&e, "legacy")["last_failure"].is_object());
        configure(&e, "");
        if change == "enable" {
            e.ok(&["worker", "stop", "legacy"]);
        }
    }
    // A tick which read configuration before retirement must reload it after
    // acquiring the same lifecycle lock, rather than repersisting diagnostics.
    configure(&e, "[workers.stale]\nquery = 'type=bug'\nslots = 1\n");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(e.trk_dir().join("worker-retirement.lock"))
        .unwrap();
    lock.lock().unwrap();
    let mut tick = e
        .std_cmd()
        .args(["--json", "worker", "tick", "stale"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert!(tick.try_wait().unwrap().is_none());
    configure(&e, "");
    drop(lock);
    let output = tick.wait_with_output().unwrap();
    assert!(!output.status.success());
    let error: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(error["error"]["code"], "not_found");
    assert_eq!(
        e.run(&["worker", "status", "stale"]).1["error"]["code"],
        "not_found"
    );
}

#[test]
fn worker_forget_waits_for_inflight_admission_diagnostics() {
    let e = Env::new();
    configure(&e, "");
    retired_worker(&e, "draining");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(e.trk_dir().join("worker-retirement.lock"))
        .unwrap();
    lock.lock_shared().unwrap();
    let mut cleanup = e
        .std_cmd()
        .args(["--json", "worker", "forget", "draining"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert!(cleanup.try_wait().unwrap().is_none());
    // This models final diagnostics written by the admission before it exits.
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            c.record_worker_dispatch("draining", &json!({"decision": "no_match"}))
        })
        .unwrap();
    drop(store);
    drop(lock);
    let output = cleanup.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["data"]["status"], "forgotten");
    assert_eq!(
        e.run(&["worker", "status", "draining"]).1["error"]["code"],
        "not_found"
    );
}

#[test]
fn worker_forget_stays_absent_across_supervisor_restart() {
    let e = Env::new();
    configure(&e, "[workers.replacement]\nquery = 'type=bug'\nslots = 1\n");
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["replacement"],
    };
    retired_worker(&e, "legacy");
    e.ok(&["worker", "start", "replacement"]);
    let supervisor = worker_status(&e, "replacement")["supervisor"].clone();
    e.ok(&["worker", "forget", "legacy"]);
    let after = worker_status(&e, "replacement")["supervisor"].clone();
    assert_eq!(after["pid"], supervisor["pid"]);
    assert_eq!(after["started_at"], supervisor["started_at"]);
    assert_eq!(worker_status(&e, "replacement")["enabled"], true);
    kill_worker_supervisor(&e);
    check_wait_until("supervisor observed down", || {
        worker_status(&e, "replacement")["supervisor"].is_null()
    });
    e.ok(&["worker", "start", "replacement"]);
    let list = e.ok(&["worker", "list"]);
    assert_eq!(list["workers"].as_array().unwrap().len(), 1);
    assert_eq!(list["workers"][0]["worker"], "replacement");
    let dashboard = e.ok(&["dashboard"]);
    assert!(
        !dashboard["workers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|worker| worker["worker"] == "legacy")
    );
    assert_eq!(
        e.run(&["worker", "status", "legacy"]).1["error"]["code"],
        "not_found"
    );
}

#[test]
fn server_restart_during_external_launch_never_replays_the_attempt() {
    let e = Env::new();
    configure(&e, "[workers.bugs]\nquery = 'type=bug'\nslots = 1\n");
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["bugs"],
    };
    let first = e.create(&["External side effect", "--type", "bug", "-p", "P0"]);
    let next = e.create(&["Must not start", "--type", "bug", "-p", "P1"]);
    let release = e.repo().join("interrupt");
    launcher_argv(
        &e,
        "start",
        &[
            "sh",
            "-c",
            "printf '%s\\n' \"$1\" >> \"$2\"; n=0; while [ ! -f \"$3\" ]; do n=$((n+1)); [ $n -lt 500 ] || exit 1; sleep .02; done; kill -KILL \"$PPID\"",
            "launch",
            "{name}",
            e.repo().join("launches").to_str().unwrap(),
            release.to_str().unwrap(),
        ],
    );
    e.ok(&["worker", "start", "bugs"]);
    await_launches(&e, 1);
    let before = worker_status(&e, "bugs");
    assert_eq!(before["attempts"][0]["phase"], "launching");
    kill_worker_supervisor(&e);
    check_wait_until("server killed during launch", || {
        worker_status(&e, "bugs")["status"] == "down"
    });
    e.ok(&["server", "start"]);
    assert_eq!(e.ok(&["worker", "admit", "bugs"])["busy"], true);
    std::fs::write(release, "").unwrap();
    check_wait_until("new server observes interrupted launch", || {
        worker_status(&e, "bugs")["last_dispatch"]["decision"] == "full"
    });
    let after = worker_status(&e, "bugs");
    assert_eq!(
        after["attempts"][0]["run_id"],
        before["attempts"][0]["run_id"]
    );
    assert_eq!(after["attempts"][0]["phase"], "launching");
    assert!(
        after["attempts"][0]["diagnostic"]
            .as_str()
            .unwrap()
            .contains("uncertain")
    );
    assert_eq!(e.ok(&["show", &next])["state"], "open");
    assert_eq!(launches(&e), [format!("trk-{first}")]);
}

#[test]
fn server_slot_follows_failed_landing_exact_repair_and_next_dispatch() {
    let e = Env::new();
    configure_branch_worker(&e);
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["bugs"],
    };
    git(&e.repo(), &["config", "user.name", "Worker landing test"]);
    git(&e.repo(), &["config", "user.email", "worker@example.test"]);
    writeln!(
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(e.repo().join(".git/info/exclude"))
            .unwrap(),
        "\n/launches"
    )
    .unwrap();
    e.configure(|config| {
        config["run"]
            .as_table_mut()
            .unwrap()
            .insert("verify".into(), "test -f repaired || exit 75".into());
    });
    let base = git(&e.repo(), &["rev-parse", "HEAD"]);
    let first = e.create(&["Needs repair", "--type", "bug", "-p", "P0"]);
    // This change requires the verified base, not just a free worker slot.
    let second = e.create(&["Next", "--type", "bug", "--blocked-by", &first, "-p", "P1"]);
    e.ok(&["worker", "start", "bugs"]);
    await_launches(&e, 1);
    let original = e.ok(&["show", &first])["claim"].clone();
    let worktree = Path::new(original["worktree"].as_str().unwrap());
    let commit = |name: &str| {
        std::fs::write(worktree.join(name), name).unwrap();
        git(worktree, &["add", "--", name]);
        git(worktree, &["commit", "-q", "-m", name]);
    };
    commit("initial");
    e.wait_named(&first, "local-merged", &[]);
    assert_eq!(worker_status(&e, "bugs")["attempts"][0]["state"], "waiting");
    assert_eq!(worker_status(&e, "bugs")["occupied"], 0);
    e.ok(&["queue", "start", "--no-gc"]);
    check_wait_until("repair after verification failure", || {
        e.ok(&["show", &first])["claim"]["authority_generation"] == 2
    });
    let repair = e.ok(&["show", &first]);
    for field in ["actor", "run_id", "worktree", "terminal"] {
        assert_eq!(repair["claim"][field], original[field]);
    }
    assert_eq!(repair["wake_count"], 1);
    assert_eq!(
        repair["gate_result"]["evidence"]["observation"]["outcome"],
        "needs_attention"
    );
    assert_eq!(git(&e.repo(), &["rev-parse", "HEAD"]), base);
    assert_eq!(launches(&e), [format!("trk-{first}")]);
    assert_eq!(worker_status(&e, "bugs")["occupied"], 1);
    commit("repaired");
    let verified = git(worktree, &["rev-parse", "HEAD"]);
    e.wait_named(&first, "local-merged", &[]);
    await_launches(&e, 2);
    assert_eq!(
        launches(&e),
        [format!("trk-{first}"), format!("trk-{second}")]
    );
    assert_eq!(e.ok(&["show", &first])["close_reason"], "done");
    assert_eq!(git(&e.repo(), &["rev-parse", "HEAD"]), verified);
    let next = e.ok(&["show", &second]);
    assert_eq!(
        git(
            Path::new(next["claim"]["worktree"].as_str().unwrap()),
            &["rev-parse", "HEAD"]
        ),
        verified
    );
}

#[test]
fn removed_worker_defers_human_and_chat_requests_until_policy_returns() {
    for chat in [false, true] {
        let e = Env::new();
        configure(&e, "[workers.pool]\nquery='state=open'\nslots=1\n");
        let messages = record_deliveries(&e);
        let id = e.create(&["Pending decision"]);
        e.ok(&["worker", "tick", "pool"]);
        let owner = actor(&e, &id);
        as_actor(&e, &owner, &["wait", &id, "-r", "Decide"]);
        let path = e.trk_dir().join("config.toml");
        let policy = std::fs::read(&path).unwrap();
        e.configure(|config| {
            config.remove("workers");
        });
        let request = if chat {
            as_actor(&e, &owner, &["resume", &id, "--chat-reply", "Proceed"])
        } else {
            e.ok(&["resume", &id, "--message", "Proceed"])
        };
        assert_eq!(request["outcome"], "queued");
        let pending = e.ok(&["show", &id]);
        assert_eq!(
            pending["waiting"]["resumption"],
            if chat { "chat" } else { "human" }
        );
        assert!(pending["claim"].is_null());
        assert!(!messages.exists());
        std::fs::write(path, policy).unwrap();
        check_wait_until("delivery after worker policy returns", || messages.exists());
        let resumed = e.ok(&["show", &id, "--with", "claims"]);
        assert_eq!(resumed["claim"]["actor"], owner);
        assert_eq!(resumed["claim"]["authority_generation"], 2);
        assert_eq!(resumed["claims"].as_array().unwrap().len(), 2);
    }
}

#[test]
fn interrupted_gate_admission_preserves_the_exact_result_until_restart() {
    let e = Env::new();
    configure(&e, "[workers.pool]\nquery='state=open'\nslots=1\n");
    let messages = record_deliveries(&e);
    let signal = e.repo().join("signal");
    // Only the explicit admission child below sees this test variable. Its
    // liveness probe signals its own parent before claim restoration.
    launcher_argv(
        &e,
        "exists",
        &[
            "sh",
            "-ec",
            "if [ -n \"$TRK_TEST_INTERRUPT\" ]; then echo \"$TRK_TEST_INTERRUPT\" >> \"$1\"; kill -s \"$TRK_TEST_INTERRUPT\" \"$PPID\"; fi",
            "probe",
            signal.to_str().unwrap(),
        ],
    );
    let id = e.create(&["Gate repair"]);
    let gate = e.gate(&id, "echo checked >> observations; exit 1");
    e.ok(&["worker", "tick", "pool"]);
    e.wait_named(&id, &gate, &[]);
    let path = e.trk_dir().join("config.toml");
    let policy = std::fs::read(&path).unwrap();
    e.configure(|config| {
        config.remove("workers");
    });
    let pass = e.ok(&["queue", "run", &id, "--no-gc"]);
    assert_eq!(pass["results"][0]["result"], "deferred", "{pass}");
    let waiting = e.ok(&["show", &id]);
    let result = &waiting["waiting"]["result"]["result_id"];
    assert!(result.is_string());
    e.ok(&["server", "stop"]);
    std::fs::write(path, policy).unwrap();
    let store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    let request = store.read(None, |c| c.resumption(&id)).unwrap().unwrap();
    for sig in ["INT", "TERM", "HUP"] {
        e.cmd()
            .env("TRK_TEST_INTERRUPT", sig)
            .env("TRK_ACTOR", &request.actor)
            .args([
                "--json",
                "worker",
                "admit",
                "pool",
                "--resumption",
                &request.seq.to_string(),
            ])
            .assert()
            .success();
        assert_eq!(
            std::fs::read_to_string(&signal).unwrap().lines().last(),
            Some(sig)
        );
        store
            .read(None, |c| {
                assert_eq!(c.next_resumption()?.unwrap().seq, request.seq);
                assert!(c.active_claim(&id)?.is_none());
                assert_eq!(c.issue(&id)?.wake_count, 0);
                assert_eq!(c.executions()?, [] as [trk_core::execution::Execution; 0]);
                assert!(c.check_lock()?.is_none());
                Ok(())
            })
            .unwrap();
        assert!(!messages.exists());
    }
    e.ok(&["server", "start"]);
    check_wait_until("retained wake delivered", || messages.exists());
    let resumed = e.ok(&["show", &id, "--with", "claims"]);
    assert_eq!(&resumed["gate_result"]["result_id"], result);
    assert_eq!(resumed["claim"]["authority_generation"], 2);
    assert_eq!(resumed["claims"].as_array().unwrap().len(), 2);
    assert_eq!(resumed["wake_count"], 1);
    assert_eq!(
        std::fs::read_to_string(e.repo().join("observations")).unwrap(),
        "checked\n"
    );
}

#[test]
fn blockers_satisfied_releases_one_slot_and_invalidates_stale_worker_wakes() {
    let e = Env::new();
    configure(&e, "[workers.pool]\nquery='state=open'\nslots=1\n");
    e.configure(|config| {
        config["workflows"]["worker"]
            .as_table_mut()
            .unwrap()
            .insert(
                "gates".into(),
                toml::Value::try_from(["std.gates.blockers-satisfied"]).unwrap(),
            );
    });
    let messages = record_deliveries(&e);
    let b = e.create(&["Continue B"]);
    e.ok(&["worker", "tick", "pool"]);
    let original = e.ok(&["show", &b])["claim"].clone();
    let a = e.create(&["Finish A", "--blocks", &b]);
    e.wait_named(
        &b,
        "blockers-satisfied",
        &["--reason", "Need A before continuing"],
    );
    let tick = || {
        e.at(
            &jiff::Timestamp::now().to_string(),
            &["worker", "tick", "pool"],
        )
    };
    assert_results(&tick(), &[(&a, "started")]);
    e.ok(&["dep", "remove", &a, "--blocks", &b]);
    let pass = e.ok(&["queue", "run", &b, "--no-gc"]);
    assert_eq!(pass["results"][0]["result"], "deferred", "{pass}");
    let queued = e.ok(&["show", &b]);
    assert_eq!(queued["waiting"]["resumption"], "gate");
    assert!(queued["claim"].is_null());
    e.ok(&["dep", "add", &a, "--blocks", &b]);
    let pending = e.ok(&["show", &b]);
    assert!(pending["waiting"]["resumption"].is_null());
    assert_eq!(
        pending["waiting"]["result"]["evidence"]["observation"]["outcome"],
        "pending"
    );
    assert_eq!(worker_status(&e, "pool")["resumptions"], json!([]));
    assert!(!messages.exists());
    as_actor(&e, &actor(&e, &a), &["close", &a]);
    let busy = e.create(&["Use capacity before queue admission"]);
    assert_results(&tick(), &[(&busy, "started")]);
    assert_eq!(
        e.ok(&["queue", "run", &b, "--no-gc"])["results"][0]["result"],
        "deferred"
    );
    e.ok(&["server", "stop"]);
    e.ok(&["server", "start"]);
    assert_eq!(worker_status(&e, "pool")["resumptions"], json!([b]));
    assert!(!messages.exists());
    as_actor(&e, &actor(&e, &busy), &["close", &busy]);
    check_wait_until("blocker continuation", || {
        std::fs::read_to_string(&messages).is_ok_and(|m| m.contains("gate-pass-wake"))
    });
    let resumed = e.ok(&["show", &b, "--with", "claims"]);
    assert_eq!(resumed["claim"]["run_id"], original["run_id"]);
    assert_eq!(resumed["claim"]["authority_generation"], 2);
    assert_eq!(resumed["claims"].as_array().unwrap().len(), 2);
    assert_ne!(
        resumed["gate_result"]["result_id"],
        queued["waiting"]["result"]["result_id"]
    );
    assert_eq!(worker_status(&e, "pool")["occupied"], 1);
    assert_eq!(
        std::fs::read_to_string(messages)
            .unwrap()
            .matches("gate-pass-wake")
            .count(),
        1
    );
    let denied = e.run(&[
        "wait",
        &b,
        "--as",
        &actor(&e, &b),
        "--gate",
        "blockers-satisfied",
        "-r",
        "repeat",
    ]);
    assert_ne!(denied.0, 0);
    assert!(
        denied.1.to_string().contains("--allow-pass-wake"),
        "{denied:?}"
    );
}

#[test]
fn worker_timer_queues_until_capacity_returns_and_preserves_one_shot_allowance() {
    let e = Env::new();
    configure(&e, "[workers.pool]\nquery='state=open'\nslots=1\n");
    e.configure(|config| {
        config["workflows"]["worker"]
            .as_table_mut()
            .unwrap()
            .insert(
                "gates".into(),
                toml::Value::try_from(["std.gates.timer"]).unwrap(),
            );
    });
    let messages = record_deliveries(&e);
    let first = e.create(&["Timer"]);
    e.ok(&["worker", "tick", "pool"]);
    let original = actor(&e, &first);
    let timer = ["--param", "after=\"1m\""];
    e.wait_named(&first, "timer", &timer);
    let second = e.create(&["Use idle capacity"]);
    let now = jiff::Timestamp::now().to_string();
    let tick = e.at(&now, &["worker", "tick", "pool"]);
    assert_results(&tick, &[(&second, "started")]);
    let due = e.at("2026-11-20T10:02:00Z", &["queue", "run", &first, "--no-gc"]);
    assert_eq!(due["results"][0]["result"], "deferred", "{due}");
    assert!(e.ok(&["show", &first])["claim"].is_null());
    assert!(!messages.exists());
    as_actor(&e, &actor(&e, &second), &["close", &second]);
    check_wait_until("timer delivery", || {
        std::fs::read_to_string(&messages).is_ok_and(|m| m.contains("gate-pass-wake"))
    });
    let claim = &e.ok(&["show", &first])["claim"];
    assert_eq!(claim["actor"], original);
    assert_eq!(claim["authority_generation"], 2);
    let denied = e.run(&[
        "wait", &first, "--as", &original, "--gate", "timer", "--param", timer[1], "-r", "repeat",
    ]);
    assert_ne!(denied.0, 0);
    assert!(
        denied.1.to_string().contains("--allow-pass-wake"),
        "{denied:?}"
    );
}

#[test]
fn server_prioritizes_deferred_gate_pass_over_new_work_after_restart() {
    deferred_gate_wake(true);
}

#[test]
fn server_prioritizes_deferred_gate_failure_over_new_work_after_restart() {
    deferred_gate_wake(false);
}

fn deferred_gate_wake(pass: bool) {
    let e = Env::new();
    configure(&e, "[workers.review]\nquery = 'epic=review'\nslots = 1\n");
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["review"],
    };
    let messages = record_deliveries(&e);
    e.configure(|config| config["queue"]["max_wakes"] = i64::from(!pass).into());
    e.ok(&["epic", "create", "review"]);
    let first = e.create(&["Needs review", "--epic", "review", "-p", "P1"]);
    let gate = e.gate(
        &first,
        &format!("echo checked >> observations; exit {}", u8::from(!pass)),
    );
    e.ok(&["worker", "start", "review"]);
    await_launches(&e, 1);
    let original = e.ok(&["show", &first])["claim"].clone();
    let second = e.create(&["Use free slot", "--epic", "review"]);
    e.wait_named(
        &first,
        &gate,
        &[
            "--on-pass",
            "wake",
            "--reason",
            "Inspect the observed result",
        ],
    );
    await_launches(&e, 2);
    let third = e.create(&["Higher priority", "--epic", "review", "-p", "P0"]);
    let wake = e.at(
        &jiff::Timestamp::now().to_string(),
        &["queue", "run", &first, "--no-gc"],
    );
    assert_eq!(wake["results"][0]["result"], "deferred", "{wake}");
    assert_eq!(wake["results"][0]["wake"]["status"], "deferred");
    let pending = e.ok(&["show", &first, "--with", "claims"]);
    assert_eq!(pending["state"], "waiting");
    assert_eq!(pending["waiting"]["resumption"], "gate");
    let duration = &wake["results"][0]["duration_ms"];
    assert!(duration.is_u64());
    assert_eq!(&pending["waiting"]["result"]["duration_ms"], duration);
    assert!(pending["claim"].is_null());
    assert_eq!(pending["claims"].as_array().unwrap().len(), 1);
    assert!(pending.get("wake_count").is_none());
    assert!(!messages.exists());

    e.ok(&["server", "stop"]);
    e.ok(&["server", "start"]);
    let waiting = worker_status(&e, "review");
    assert_eq!(waiting["queue"]["enabled"], false);
    assert_eq!(waiting["owned"], 2);
    assert_eq!(waiting["occupied"], 1);
    assert_eq!(waiting["resumptions"], json!([first]));
    assert!(waiting["attempts"].as_array().unwrap().iter().any(|a| {
        a["issue"] == first && a["run_id"] == original["run_id"] && a["occupies_slot"] == false
    }));
    assert_eq!(
        e.ok(&["queue", "run", &first, "--no-gc"])["results"],
        json!([])
    );
    assert!(!messages.exists());
    as_actor(&e, &actor(&e, &second), &["close", &second]);
    check_wait_until("saved gate delivery before fresh admission", || {
        e.ok(&["dashboard"])["condition_runs"][0]["result"] == "woken"
    });
    assert_eq!(
        &e.ok(&["dashboard"])["condition_runs"][0]["duration_ms"],
        duration
    );
    let repaired = e.ok(&["show", &first, "--with", "claims"]);
    let observed = &pending["waiting"]["result"]["result_id"];
    assert!(observed.is_string(), "{pending}");
    assert_eq!(&repaired["gate_result"]["result_id"], observed);
    assert_eq!(repaired["claim"]["run_id"], original["run_id"]);
    assert_eq!(repaired["claim"]["actor"], original["actor"]);
    assert_eq!(repaired["claim"]["authority_generation"], 2);
    assert_eq!(repaired["claims"].as_array().unwrap().len(), 2);
    if pass {
        assert!(repaired.get("wake_count").is_none());
        let rejected = e.err(
            &[
                "wait",
                &first,
                "--as",
                original["actor"].as_str().unwrap(),
                "--gate",
                &gate,
                "--reason",
                "Repeat without authorization",
                "--on-pass",
                "wake",
            ],
            4,
            "invalid_state",
        );
        assert!(
            rejected["message"]
                .as_str()
                .unwrap()
                .contains("--allow-pass-wake")
        );
    } else {
        assert_eq!(repaired["wake_count"], 1);
    }
    assert_eq!(e.ok(&["show", &third])["state"], "open");
    let status = worker_status(&e, "review");
    assert_eq!(status["resumptions"], json!([]));
    assert_eq!(status["occupied"], 1);
    assert_eq!(status["attempts"][0]["issue"], first);
    as_actor(
        &e,
        &actor(&e, &first),
        &["release", &first, "-m", "Back to backlog"],
    );
    await_launches(&e, 3);
    assert_eq!(worker_status(&e, "review")["attempts"][0]["issue"], third);
    assert_eq!(e.ok(&["show", &first])["state"], "open");
    assert_eq!(
        launches(&e),
        [
            format!("trk-{first}"),
            format!("trk-{second}"),
            format!("trk-{third}")
        ]
    );
    assert_eq!(
        std::fs::read_to_string(e.repo().join("observations")).unwrap(),
        "checked\n"
    );
    let sent = std::fs::read_to_string(messages).unwrap();
    let source = if pass { "gate-pass-wake" } else { "gate-wake" };
    assert_eq!(sent.matches(source).count(), 1, "{sent}");
    assert!(sent.starts_with(original["terminal"].as_str().unwrap()));
}

fn record_deliveries(e: &Env) -> PathBuf {
    let messages = e.repo().join("deliveries");
    launcher_argv(
        e,
        "send",
        &[
            "sh",
            "-c",
            "printf '%s\\n%s\\n' \"$1\" \"$2\" >> \"$3\"; test ! -f \"$3.reject\"",
            "deliver",
            "{name}",
            "{text}",
            messages.to_str().unwrap(),
        ],
    );
    messages
}

#[test]
fn one_shot_resume_spawn_failure_backs_off_only_that_request_across_restart() {
    let e = Env::new();
    configure(
        &e,
        "[capacity]\nslots=1\n[workers.pool]\nquery='state=open'\nslots=1\n",
    );
    let messages = record_deliveries(&e);
    let first = e.create(&["Waiting"]);
    let now = jiff::Timestamp::now().to_string();
    let tick = ["worker", "tick", "pool"];
    assert_results(&e.at(&now, &tick), &[(&first, "started")]);
    let owner = actor(&e, &first);
    as_actor(&e, &owner, &["wait", &first, "-r", "Choose"]);
    let second = e.create(&["Using the slot"]);
    assert_results(&e.at(&now, &tick), &[(&second, "started")]);

    // A non-regular log prevents spawning an admission child. The accepted
    // request must survive without enabling the worker or restoring a claim.
    std::fs::create_dir(e.trk_dir().join("queue.log")).unwrap();
    let queued = e.ok(&["resume", &first, "--message", "Continue"]);
    assert_eq!(queued["outcome"], "queued");
    as_actor(&e, &actor(&e, &second), &["close", &second]);
    check_wait_until("one-shot continuation backoff", || {
        worker_status(&e, "pool")["attempts"][0]["resumption_failure"].is_object()
    });
    e.ok(&["server", "stop"]);
    let status = worker_status(&e, "pool");
    assert_eq!(status["enabled"], false);
    assert_eq!(status["resumptions"], json!([first]));
    assert_eq!(status["occupied"], 0);
    let failure = &status["attempts"][0]["resumption_failure"];
    assert_eq!(failure["consecutive_failures"], 1);
    assert!(
        failure["message"]
            .as_str()
            .unwrap()
            .contains("regular queue log")
    );
    assert!(!messages.exists());

    // Reopen on both sides of the persisted deadline, with no wall-clock wait.
    let mut store = trk_core::Store::open(
        &e.trk_dir().join("trk.db"),
        trk_core::StoreOpts {
            worker_capacity: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    let at: jiff::Timestamp = failure["at"].as_str().unwrap().parse().unwrap();
    let retry = failure["next_retry_at"]
        .as_str()
        .unwrap()
        .parse::<jiff::Timestamp>()
        .unwrap();
    assert_eq!(retry - at, jiff::SignedDuration::from_secs(10));
    store.opts.now = Some(at);
    store
        .read(None, |c| {
            assert!(c.active_claim(&first)?.is_none());
            assert!(c.next_resumption()?.is_none());
            assert_eq!(c.worker_available("pool", 1)?, 1);
            Ok(())
        })
        .unwrap();
    store.opts.now = Some(retry);
    store
        .read(None, |c| {
            assert_eq!(c.next_resumption()?.unwrap().issue, first);
            assert_eq!(c.worker_available("pool", 1)?, 0);
            Ok(())
        })
        .unwrap();
}

#[test]
fn one_shot_worker_resumes_after_lease_expiry_without_another_writer() {
    let e = Env::new();
    configure(&e, "[workers.pool]\nquery='state=open'\nslots=1\n");
    let messages = record_deliveries(&e);
    let first = e.create(&["Waiting", "-p", "P0"]);
    let second = e.create(&["Short-lived claim", "-p", "P1"]);
    // The CLI sees two live leases while the independent server clock is
    // already past the second lease. Only observe after submitting resume.
    let past = (jiff::Timestamp::now() - jiff::SignedDuration::from_hours(48)).to_string();
    let tick = ["worker", "tick", "pool"];
    assert_results(&e.at(&past, &tick), &[(&first, "started")]);
    let owner = actor(&e, &first);
    e.at(&past, &["--as", &owner, "wait", &first, "-r", "Choose"]);
    assert_results(&e.at(&past, &tick), &[(&second, "started")]);
    let request = e.at(&past, &["resume", &first, "--message", "Continue"]);
    assert_eq!(request["outcome"], "queued");
    check_wait_until("queued delivery after expiry", || messages.exists());
    let now = jiff::Timestamp::now().to_string();
    assert_eq!(e.at(&now, &["show", &second])["state"], "open");
    assert_eq!(
        e.at(&now, &["show", &first])["claim"]["authority_generation"],
        2
    );
}

#[test]
fn worker_human_and_chat_resumes_preempt_fresh_work_across_installation_capacity() {
    for source in ["human", "chat", "rejected"] {
        let e = Env::new();
        configure(
            &e,
            "[capacity]\nslots=1\n[workers.a]\nquery='type=bug'\nslots=1\n[workers.b]\nquery='type=change'\nslots=1\n",
        );
        let messages = record_deliveries(&e);
        if source == "rejected" {
            std::fs::write(messages.with_extension("reject"), "").unwrap();
        }
        let first = e.create(&["Human decision", "--type", "bug"]);
        let second = e.create(&["Other worker"]);
        let now = jiff::Timestamp::now().to_string();
        assert_results(
            &e.at(&now, &["worker", "tick", "a"]),
            &[(&first, "started")],
        );
        let original = e.ok(&["show", &first])["claim"].clone();
        let original_actor = original["actor"].as_str().unwrap();
        as_actor(
            &e,
            original_actor,
            &["wait", &first, "-r", "Choose an option"],
        );
        assert_results(
            &e.at(&now, &["worker", "tick", "b"]),
            &[(&second, "started")],
        );
        let third = e.create(&["New high priority", "-p", "P0"]);
        let message = "Continue with option B.";
        e.err(
            &["resume", &first, "--as", original_actor, message],
            5,
            "not_permitted",
        );
        let queued = if source == "chat" {
            as_actor(
                &e,
                original_actor,
                &["resume", &first, "--chat-reply", message],
            )
        } else {
            e.ok(&["resume", &first, "--message", message])
        };
        assert_eq!(queued["outcome"], "queued", "{queued}");
        assert_eq!(queued["delivered"], false);
        let duplicate = e.run(&["resume", &first, "Supersede the first instructions"]);
        assert_ne!(duplicate.0, 0, "{duplicate:?}");
        let pending = e.ok(&["show", &first, "--with", "claims,notes"]);
        assert!(
            pending["notes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["body"].as_str().unwrap().ends_with(message))
        );
        assert_eq!(pending["state"], "waiting");
        assert_eq!(
            pending["waiting"]["resumption"],
            if source == "chat" { "chat" } else { "human" }
        );
        assert!(pending["claim"].is_null());
        assert_eq!(pending["claims"].as_array().unwrap().len(), 1);
        assert!(!messages.exists());
        let status = worker_status(&e, "a");
        assert_eq!(status["owned"], 1);
        assert_eq!(status["occupied"], 0);
        assert_eq!(status["available"], 0);
        assert_eq!(status["resumptions"], json!([first]));
        assert_eq!(status["enabled"], false);
        if source != "rejected" {
            // A new launcher preference cannot redirect a queued delivery.
            e.configure(|config| {
                config["launcher"]["profiles"]
                    .as_table_mut()
                    .unwrap()
                    .insert(
                        "other".into(),
                        toml::Value::try_from(json!({
                            "start": ["false"], "exists": ["false"], "send": ["false"]
                        }))
                        .unwrap(),
                    );
                config["launcher"]["use"] = toml::Value::try_from(["other"]).unwrap();
            });
        }

        as_actor(&e, &actor(&e, &second), &["close", &second]);
        // Even before the next server pass takes authority, the last global
        // slot belongs to the continuation rather than a fresh admission.
        if source != "rejected" {
            let tick = e.at(&now, &["worker", "tick", "b"]);
            assert_eq!(tick["available"], 0, "{tick}");
            assert_results(&tick, &[]);
        }
        check_wait_until(
            &format!("server drains {source} resume without enabling workers or queue"),
            || {
                let shown = e.ok(&["show", &first, "--with", "events"]);
                let result = if source == "rejected" {
                    "failed"
                } else {
                    "delivered"
                };
                shown["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|event| event["payload"]["wait_delivery"]["status"] == result)
            },
        );
        let after = e.ok(&["show", &first, "--with", "all"]);
        let claims = after["claims"].as_array().unwrap();
        assert_eq!(claims.len(), 2, "{after}");
        assert_eq!(claims[1]["actor"], original["actor"]);
        assert_eq!(claims[1]["run_id"], original["run_id"]);
        assert_eq!(claims[1]["authority_generation"], 2);
        assert!(after.get("wake_count").is_none());
        assert_eq!(worker_status(&e, "a")["resumptions"], json!([]));
        assert_eq!(e.ok(&["show", &third])["state"], "open");
        if source == "rejected" {
            assert!(after["claim"].is_null());
            assert!(claims[1]["released_at"].is_string());
            assert_eq!(worker_status(&e, "a")["occupied"], 0);
            assert_results(
                &e.at(&now, &["worker", "tick", "b"]),
                &[(&third, "started")],
            );
        } else {
            assert_eq!(after["claim"]["run_id"], original["run_id"]);
            assert_eq!(worker_status(&e, "a")["occupied"], 1);
            let sent = std::fs::read_to_string(messages).unwrap();
            assert!(sent.starts_with(original["terminal"].as_str().unwrap()));
            assert_eq!(sent.matches(message).count(), 1);
            assert!(sent.contains(&format!("source={source}-resume")), "{sent}");
        }
    }
}

#[test]
fn legacy_exclusion_precedes_dispatch_and_removed_workers_keep_global_capacity() {
    let e = Env::new();
    configure(
        &e,
        "[capacity]\nslots=1\n[workers.a]\nquery='type=bug'\nslots=1\n[workers.b]\nquery='type=change'\nslots=1\n",
    );
    let _cleanup = SupervisedWorkers {
        env: &e,
        names: &["a", "b"],
    };
    let bug = e.create(&["Bug", "--type", "bug"]);
    let other = e.create(&["Change"]);
    let path = e.trk_dir().join("queue-supervisor.lock");
    let legacy = std::fs::File::create(&path).unwrap();
    legacy.try_lock().unwrap();
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    store
        .write("human:operator@example.org", false, |c| {
            c.set_worker_enabled("a", true)
        })
        .unwrap();
    e.ok(&["server", "start"]);
    let status = worker_status(&e, "a");
    assert_eq!(status["status"], "conflict");
    assert!(
        status["next_action"]
            .as_str()
            .unwrap()
            .contains("old binary")
    );
    assert_eq!(e.run(&["worker", "start", "b"]).1["error"]["code"], "busy");
    assert_eq!(worker_status(&e, "b")["enabled"], false);
    assert_eq!(e.run(&["worker", "admit", "a"]).1["error"]["code"], "busy");
    assert_eq!(launches(&e), [] as [String; 0]);
    drop(legacy);
    await_launches(&e, 1);
    assert_eq!(
        e.ok(&["show", &bug])["claim"]["on_behalf_of"],
        "human:operator@example.org"
    );
    assert!(matches!(
        std::fs::File::open(path).unwrap().try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    e.ok(&["server", "stop"]);
    e.configure(|cfg| {
        cfg["workers"].as_table_mut().unwrap().remove("a");
    });
    e.ok(&["worker", "start", "b"]);
    check_wait_until("removed configuration isolated", || {
        worker_status(&e, "a")["last_failure"]["next_retry_at"].is_string()
            && worker_status(&e, "b")["last_dispatch"]["decision"] == "full"
    });
    let removed = worker_status(&e, "a");
    assert_eq!(removed["status"], "unconfigured");
    assert_eq!(removed["occupied"], 1);
    assert_eq!(launches(&e), [format!("trk-{bug}")]);
    as_actor(&e, &actor(&e, &bug), &["close", &bug]);
    await_launches(&e, 2);
    assert_eq!(launches(&e)[1], format!("trk-{other}"));
}
