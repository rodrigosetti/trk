use super::*;

fn configure(e: &Env, views: &str) {
    e.configure(|config| {
        config.insert("launcher".into(), toml::Value::try_from(json!({
            "use": ["shell"],
            "profiles": {"shell": {
                "start": ["sh", "-c", "printf '%s\\n' \"$1\" >> launches", "trk-launch", "{name}"]
            }}
        })).unwrap());
        config["harnesses"].as_table_mut().unwrap().insert(
            "omp".into(),
            toml::Value::try_from(json!({
                "command": "sh", "args": ["-c", "exit 0"],
                "tool_policy": {"unrestricted": []}, "integrations": [], "briefing": "arg"
            }))
            .unwrap(),
        );
        config.insert(
            "compute".into(),
            toml::Value::try_from(json!({
                "default": "compute.test", "profiles": {"test": {"harness": "harnesses.omp"}}
            }))
            .unwrap(),
        );
        config.extend(toml::from_str::<toml::Table>(views).unwrap());
    });
}

#[test]
fn run_query_filters_and_orders_like_ready_and_starts_only_one_session() {
    let e = Env::new();
    configure(&e, "");
    let unrelated = e.create(&["Unrelated urgent change", "-p", "P0"]);
    e.create(&["Low-priority bug", "--type", "bug", "-p", "P2"]);
    let tied_a = e.create(&["First old bug", "--type", "bug", "-p", "P1"]);
    let tied_b = e.create(&["Second old bug", "--type", "bug", "-p", "P1"]);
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
    );
    let urgent = e.at(
        "2026-11-20T12:00:00Z",
        &[
            "create",
            "--repo",
            ".",
            "Urgent bug",
            "--type",
            "bug",
            "-p",
            "P0",
        ],
    );
    let query = "type=bug priority<=P1";
    let ready = e.ok(&["ready", query]);
    let mut tied = [tied_a, tied_b];
    tied.sort();
    assert_eq!(
        ready
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].clone())
            .collect::<Vec<_>>(),
        vec![
            urgent["id"].clone(),
            json!(tied[0]),
            json!(tied[1]),
            newer["id"].clone()
        ]
    );
    let preview = e.ok(&[
        "run",
        "--query",
        query,
        "--harness",
        "harnesses.omp",
        "--dry-run",
        "--full",
    ]);
    assert_eq!(preview["issue"]["id"], urgent["id"]);
    let id = urgent["id"].as_str().unwrap();
    assert_eq!(e.ok(&["show", id, "--with", "claims"])["claims"], json!([]));
    assert!(!Path::new(preview["workspace"]["worktree"].as_str().unwrap()).exists());
    assert!(!Path::new(preview["identity"]["session_dir"].as_str().unwrap()).exists());
    assert!(!e.repo().join("launches").exists());

    let launched = e.ok(&["run", "--query", query, "--harness", "harnesses.omp"]);
    assert_eq!(launched["issue"], preview["issue"]["id"]);
    assert_eq!(e.ok(&["show", id])["state"], "claimed");
    assert_eq!(e.ok(&["sessions"]).as_array().unwrap().len(), 1);
    assert_eq!(
        std::fs::read_to_string(e.repo().join("launches")).unwrap(),
        format!("{}\n", launched["terminal"].as_str().unwrap())
    );
    assert_eq!(e.ok(&["show", &unrelated])["state"], "open");
    assert_eq!(
        e.ok(&[
            "run",
            "--query",
            query,
            "--harness",
            "harnesses.omp",
            "--dry-run",
            "--full"
        ])["issue"]["id"],
        tied[0]
    );
}

#[test]
fn run_query_uses_saved_view_ordering_and_extra_filters() {
    let e = Env::new();
    configure(
        &e,
        r#"
[views.bugs]
query = "type=bug"
sort = "-created"
fields = ["title"]
limit = 20
"#,
    );
    e.create(&["Older urgent bug", "--type", "bug", "-p", "P0"]);
    let newest = e.at(
        "2026-11-20T11:00:00Z",
        &[
            "create",
            "--repo",
            ".",
            "Newest urgent bug",
            "--type",
            "bug",
            "-p",
            "P1",
        ],
    );
    e.at(
        "2026-11-20T12:00:00Z",
        &[
            "create",
            "--repo",
            ".",
            "Excluded low-priority bug",
            "--type",
            "bug",
            "-p",
            "P3",
        ],
    );
    e.at(
        "2026-11-20T13:00:00Z",
        &["create", "--repo", ".", "Unrelated newer change"],
    );
    let query = "@bugs priority<=P1";
    let ready = e.ok(&["ready", query, "--fields", "id"]);
    assert_eq!(ready[0]["id"], newest["id"]);
    let preview = e.ok(&[
        "run",
        "--query",
        query,
        "--harness",
        "harnesses.omp",
        "--dry-run",
        "--full",
    ]);
    assert_eq!(preview["issue"]["id"], ready[0]["id"]);
    assert_eq!(
        preview["agent"]["reference"]["identity"]["name"],
        "implementer"
    );
    let launched = e.ok(&[
        "run",
        "--query",
        query,
        "--harness",
        "harnesses.omp",
        "--print",
        "--full",
    ]);
    assert_eq!(launched["issue"]["id"], preview["issue"]["id"]);
    assert_eq!(e.ok(&["sessions"]).as_array().unwrap().len(), 1);
}

#[test]
fn run_query_cannot_override_readiness() {
    let e = Env::new();
    configure(&e, "");
    let prerequisite = e.create(&["Unrelated ready blocker"]);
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
    e.ok(&["wait", &waiting, "--reason", "Decision"]);
    let closed = e.create(&["Closed bug", "--type", "bug"]);
    e.ok(&["close", &closed]);
    for query in [
        "type=bug",
        "blocked",
        "!ready",
        "state=claimed",
        "state=waiting",
        "state=closed",
    ] {
        for mode in ["--dry-run", "--print"] {
            e.err(
                &["run", "--query", query, "--harness", "harnesses.omp", mode],
                3,
                "not_found",
            );
        }
    }
    assert_eq!(e.ok(&["show", &prerequisite])["state"], "open");
    assert_eq!(e.ok(&["show", &blocked])["state"], "open");
    assert!(!e.trk_dir().join("worktrees").exists());
    assert!(!e.trk_dir().join("sessions").exists());
    assert!(!e.repo().join("launches").exists());
}

#[test]
fn run_query_errors_never_fall_back_to_unfiltered_ready_work() {
    let e = Env::new();
    configure(
        &e,
        r#"
[views.invalid]
query = "unknown=value"
[views.bad_sort]
query = ""
sort = "unknown"
[views.empty]
query = "type=bug"
[views.zero]
query = ""
limit = 0
"#,
    );
    let unrelated = e.create(&["Ready fallback must not launch"]);
    for (query, exit, code) in [
        ("unknown=value", 2, "bad_query"),
        ("priority=", 2, "bad_query"),
        ("@invalid", 2, "bad_query"),
        ("@bad_sort", 2, "bad_args"),
        ("@missing", 3, "not_found"),
        ("@empty", 3, "not_found"),
        ("@zero", 3, "not_found"),
        ("type=bug", 3, "not_found"),
    ] {
        for mode in ["--dry-run", "--print"] {
            e.err(
                &["run", "--query", query, "--harness", "harnesses.omp", mode],
                exit,
                code,
            );
        }
    }
    e.cmd()
        .args(["--json", "run", &unrelated, "--query", "ready"])
        .assert()
        .code(2)
        .stdout("");
    assert_eq!(
        e.ok(&["show", &unrelated, "--with", "claims"])["claims"],
        json!([])
    );
    assert!(!e.trk_dir().join("worktrees").exists());
    assert!(!e.trk_dir().join("sessions").exists());
    assert!(!e.repo().join("launches").exists());
}

#[test]
fn run_query_losing_a_competing_claim_does_not_launch_or_fall_back() {
    let e = Env::new();
    configure(&e, "");
    let selected = e.create(&["First bug", "--type", "bug", "-p", "P0"]);
    let fallback = e.create(&["Second bug", "--type", "bug", "-p", "P1"]);
    // The launcher availability probe runs after selection, before the run's claim.
    // Claim in that separate CLI process to exercise contention deterministically.
    let path = e.trk_dir().join("config.toml");
    let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["launcher"]["profiles"]["shell"]
        .as_table_mut()
        .unwrap()
        .insert(
            "available".into(),
            toml::Value::try_from(vec![
                assert_cmd::cargo::cargo_bin("trk")
                    .to_string_lossy()
                    .into_owned(),
                "claim".into(),
                selected.clone(),
                "--json".into(),
            ])
            .unwrap(),
        );
    std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();

    let error = e.err(
        &["run", "--query", "type=bug", "--harness", "harnesses.omp"],
        5,
        "claimed_by_other",
    );
    assert_eq!(error["issue"], selected);
    let issue = e.ok(&["show", &selected, "--with", "claims"]);
    assert_eq!(issue["claim"]["actor"], "human:alice@example.com");
    assert_eq!(issue["claims"].as_array().unwrap().len(), 1);
    assert_eq!(
        e.ok(&["show", &fallback, "--with", "claims"])["claims"],
        json!([])
    );
    assert!(!e.trk_dir().join("worktrees").join(&fallback).exists());
    assert!(!e.repo().join("launches").exists());
}

fn set_launcher_argv(e: &Env, key: &str, argv: Vec<String>) {
    let path = e.trk_dir().join("config.toml");
    let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["launcher"]["profiles"]["shell"]
        .as_table_mut()
        .unwrap()
        .insert(key.into(), toml::Value::try_from(argv).unwrap());
    std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
}

#[test]
fn run_batch_bounds_and_dry_run_follow_ready_without_reserving_work() {
    let e = Env::new();
    configure(&e, "");
    e.create(&["Normal", "-p", "P2"]);
    e.create(&["Urgent", "-p", "P0"]);
    e.create(&["First high priority", "-p", "P1"]);
    e.at(
        "2026-11-20T11:00:00Z",
        &["create", "--repo", ".", "Newer high priority", "-p", "P1"],
    );
    let ready = e.ok(&["ready"]);
    let before = e.ok(&["log"]);
    let preview = e.ok(&[
        "run",
        "--limit",
        "3",
        "--harness",
        "harnesses.omp",
        "--dry-run",
    ]);
    assert_eq!(preview["limit"], 3);
    assert_eq!(preview["dry_run"], true);
    for (result, issue) in preview["results"]
        .as_array()
        .unwrap()
        .iter()
        .zip(ready.as_array().unwrap().iter())
    {
        assert_eq!(result["issue"], issue["id"]);
        assert_eq!(result["status"], "preview");
        assert!(!Path::new(result["data"]["workspace"]["worktree"].as_str().unwrap()).exists());
        assert!(!Path::new(result["data"]["session_dir"].as_str().unwrap()).exists());
        assert_eq!(result["data"]["issue"], issue["id"]);
        assert_eq!(result["data"]["status"], "preview");
        assert!(result["data"]["run_id"].is_null());
        assert!(result["data"].get("plan").is_none());
        assert!(result["data"].get("briefing").is_none());
    }
    assert_eq!(preview["results"].as_array().unwrap().len(), 3);
    assert_eq!(e.ok(&["log"]), before);
    assert!(!e.trk_dir().join("worktrees").exists());
    assert!(!e.trk_dir().join("sessions").exists());
    assert!(!e.repo().join("launches").exists());

    let launched = e.ok(&["run", "--limit", "3", "--harness", "harnesses.omp"]);
    let results = launched["results"].as_array().unwrap();
    assert_eq!(results.len(), 3);
    let mut actors = std::collections::HashSet::new();
    let mut expected_launches = String::new();
    for (result, issue) in results.iter().zip(ready.as_array().unwrap()) {
        let id = issue["id"].as_str().unwrap();
        expected_launches.push_str(result["data"]["terminal"].as_str().unwrap());
        expected_launches.push('\n');
        assert_eq!(result["issue"], id);
        assert_eq!(result["status"], "started");
        assert!(actors.insert(result["data"]["actor"].as_str().unwrap()));
        assert_eq!(result["data"]["issue"], id);
        assert_eq!(result["data"]["status"], "started");
        assert_eq!(result["data"]["briefing_delivery"], "harness_invocation");
        assert!(result["data"].get("plan").is_none());
        assert!(result["data"].get("launcher_output").is_none());
        assert_eq!(
            e.ok(&["show", id])["claim"]["actor"],
            result["data"]["actor"]
        );
    }
    assert_eq!(
        std::fs::read_to_string(e.repo().join("launches")).unwrap(),
        expected_launches
    );
    let remaining = ready[3]["id"].as_str().unwrap();
    assert_eq!(
        e.ok(&["show", remaining, "--with", "claims"])["claims"],
        json!([])
    );
    // This is a one-shot bound, not a cap on existing sessions.
    let partial = e.ok(&["run", "--limit", "3", "--harness", "harnesses.omp"]);
    assert_eq!(partial["results"].as_array().unwrap().len(), 1);
    assert_eq!(partial["results"][0]["issue"], remaining);
    assert_eq!(partial["results"][0]["status"], "started");
    assert_eq!(e.ok(&["sessions"]).as_array().unwrap().len(), 4);
    e.err(
        &["run", "--limit", "3", "--harness", "harnesses.omp"],
        3,
        "not_found",
    );
}

#[test]
fn run_batch_query_uses_view_order_and_bounds_and_starts_partial_matches() {
    let e = Env::new();
    configure(
        &e,
        r#"
[views.bugs]
query = "type=bug"
sort = "-created"
limit = 2
"#,
    );
    let unrelated = e.create(&["Unrelated urgent change", "-p", "P0"]);
    let older = e.create(&["Older bug", "--type", "bug", "-p", "P1"]);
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
    );
    let newest = e.at(
        "2026-11-20T12:00:00Z",
        &[
            "create",
            "--repo",
            ".",
            "Newest low-priority bug",
            "--type",
            "bug",
            "-p",
            "P3",
        ],
    );
    let preview = e.ok(&[
        "run",
        "--query",
        "@bugs",
        "--limit",
        "5",
        "--harness",
        "harnesses.omp",
        "--dry-run",
    ]);
    assert_eq!(preview["results"].as_array().unwrap().len(), 2);
    assert_eq!(preview["results"][0]["issue"], newest["id"]);
    assert_eq!(preview["results"][1]["issue"], newer["id"]);
    let launched = e.ok(&[
        "run",
        "--query",
        "@bugs priority<=P1",
        "--limit",
        "5",
        "--harness",
        "harnesses.omp",
    ]);
    assert_eq!(launched["results"].as_array().unwrap().len(), 2);
    assert_eq!(launched["results"][0]["issue"], newer["id"]);
    assert_eq!(
        launched["results"][0]["data"]["repository"],
        newer["repository"]
    );
    assert_eq!(launched["results"][1]["issue"], older);
    assert_eq!(e.ok(&["show", &unrelated])["state"], "open");
    assert_eq!(
        e.ok(&["show", newest["id"].as_str().unwrap()])["state"],
        "open"
    );
    // --print reports prepared claims rather than claiming they were launched.
    let prepared = e.ok(&[
        "run",
        "--query",
        "type=bug",
        "--limit",
        "2",
        "--harness",
        "harnesses.omp",
        "--print",
    ]);
    assert_eq!(prepared["results"].as_array().unwrap().len(), 1);
    assert_eq!(prepared["results"][0]["issue"], newest["id"]);
    assert_eq!(prepared["results"][0]["status"], "prepared");
    assert_eq!(prepared["results"][0]["data"]["status"], "prepared");
    assert_eq!(
        prepared["results"][0]["data"]["repository"],
        newest["repository"]
    );
    assert_eq!(
        prepared["results"][0]["data"]["briefing_delivery"],
        "not_started"
    );
    assert!(prepared["results"][0]["data"].get("plan").is_none());
    assert_eq!(
        std::fs::read_to_string(e.repo().join("launches"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

#[test]
fn run_batch_rejects_invalid_limits_and_single_target_conflicts_before_side_effects() {
    let e = Env::new();
    configure(&e, "");
    let id = e.create(&["Must remain untouched"]);
    e.err(&["run", "--limit", "0"], 2, "bad_args");
    for args in [
        vec!["run", "--limit=-1"],
        vec!["run", &id, "--limit", "1"],
        vec!["run", &id, "--limit", "2", "--dry-run"],
    ] {
        e.cmd()
            .args(["--json"])
            .args(args)
            .assert()
            .code(2)
            .stdout("");
    }
    for mode in [None, Some("--dry-run"), Some("--print")] {
        let mut args = vec!["run", "--query", "ready", "--limit", "2", "--foreground"];
        if let Some(mode) = mode {
            args.push(mode);
        }
        e.err(&args, 2, "bad_args");
    }
    for query in ["type=bug", "@missing"] {
        e.err(&["run", "--query", query, "--limit", "2"], 3, "not_found");
    }
    e.err(
        &["run", "--query", "unknown=value", "--limit", "2"],
        2,
        "bad_query",
    );
    assert_eq!(
        e.ok(&["show", &id, "--with", "claims"])["claims"],
        json!([])
    );
    assert!(!e.trk_dir().join("worktrees").exists());
    assert!(!e.trk_dir().join("sessions").exists());
    assert!(!e.repo().join("launches").exists());
    let single = e.ok(&[
        "run",
        "--limit",
        "1",
        "--foreground",
        "--harness",
        "harnesses.omp",
    ]);
    assert_eq!(single["issue"], id);
    assert_eq!(single["exit_code"], 0);
    assert_eq!(e.ok(&["show", &id])["state"], "open");
}

#[test]
fn run_batch_revalidates_later_readiness_without_claiming_the_whole_batch() {
    let e = Env::new();
    configure(&e, "");
    let first = e.create(&["First", "-p", "P0"]);
    let blocked = e.create(&["Becomes blocked", "-p", "P1"]);
    let third = e.create(&["Still ready", "-p", "P2"]);
    let fallback = e.create(&["Outside the batch", "-p", "P3"]);
    set_launcher_argv(&e, "start", vec![
        "sh".into(), "-c".into(),
        "if [ \"$1\" = \"trk-$3\" ]; then \"$2\" dep add \"$3\" --blocks \"$4\" --json >/dev/null || exit; \"$2\" show \"$5\" --json > later.json || exit; fi; printf '%s\\n' \"$1\" >> launches".into(),
        "trk-launch".into(), "{name}".into(),
        assert_cmd::cargo::cargo_bin("trk").to_string_lossy().into_owned(),
        first.clone(), blocked.clone(), third.clone(),
    ]);

    let error = e.err(
        &["run", "--limit", "3", "--harness", "harnesses.omp"],
        5,
        "blocked",
    );
    assert_eq!(error["results"][0]["issue"], first);
    assert_eq!(error["results"][0]["status"], "started");
    assert_eq!(error["results"][1]["issue"], blocked);
    assert_eq!(error["results"][1]["error"]["code"], "blocked");
    assert_eq!(error["results"][2]["issue"], third);
    assert_eq!(error["results"][2]["status"], "started");
    let later: Value =
        serde_json::from_str(&std::fs::read_to_string(e.repo().join("later.json")).unwrap())
            .unwrap();
    assert_eq!(later["data"]["state"], "open");
    assert!(later["data"]["claim"].is_null());
    assert_eq!(e.ok(&["show", &first])["state"], "claimed");
    assert_eq!(e.ok(&["show", &third])["state"], "claimed");
    for id in [&blocked, &fallback] {
        assert_eq!(e.ok(&["show", id, "--with", "claims"])["claims"], json!([]));
        assert!(!e.trk_dir().join("worktrees").join(id).exists());
    }
    assert_eq!(
        std::fs::read_to_string(e.repo().join("launches")).unwrap(),
        format!("trk-{first}\ntrk-{third}\n")
    );
}

#[test]
fn run_batch_reports_partial_launch_failure_and_keeps_successes_in_json_and_pretty() {
    for json_output in [true, false] {
        let e = Env::new();
        configure(&e, "");
        let first = e.create(&["First succeeds", "-p", "P0"]);
        let failed = e.create(&["Launcher rejects this issue", "-p", "P1"]);
        let third = e.create(&["Continues after failure", "-p", "P2"]);
        set_launcher_argv(&e, "start", vec![
            "sh".into(), "-c".into(),
            "if [ \"$1\" = \"$2\" ]; then echo rejected >&2; exit 23; fi; printf '%s\\n' \"$1\" >> launches".into(),
            "trk-launch".into(), "{name}".into(), format!("trk-{failed}"),
        ]);
        let mut command = e.cmd();
        if json_output {
            command.arg("--json");
        }
        if !json_output {
            command.args(["--format", "pretty"]);
        }
        let output = command
            .args(["run", "--limit", "3", "--harness", "harnesses.omp"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        if json_output {
            let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(envelope["ok"], false);
            let results = envelope["error"]["results"].as_array().unwrap();
            assert_eq!(results.len(), 3);
            for (result, id, status) in [
                (&results[0], &first, "started"),
                (&results[1], &failed, "failed"),
                (&results[2], &third, "started"),
            ] {
                assert_eq!(result["issue"], *id);
                assert_eq!(result["status"], status);
            }
            for result in [&results[0], &results[2]] {
                assert_eq!(result["data"]["issue"], result["issue"]);
                assert_eq!(result["data"]["status"], "started");
                assert!(result["data"].get("plan").is_none());
                assert!(result["data"].get("launcher_output").is_none());
            }
            assert_eq!(results[1]["error"]["issue"], failed);
            assert!(
                results[1]["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("rejected")
            );
        } else {
            let text = String::from_utf8(output.stderr).unwrap();
            for (id, status) in [
                (&first, "started"),
                (&failed, "failed"),
                (&third, "started"),
            ] {
                assert!(text.contains(&format!("{id}: {status}")), "{text}");
            }
            assert!(text.contains("rejected"));
        }
        assert_eq!(e.ok(&["show", &first])["state"], "claimed");
        assert_eq!(e.ok(&["show", &third])["state"], "claimed");
        assert_eq!(e.ok(&["show", &failed])["state"], "claimed");
        assert_eq!(
            std::fs::read_to_string(e.repo().join("launches")).unwrap(),
            format!("trk-{first}\ntrk-{third}\n")
        );
    }
}

#[test]
fn run_batch_competing_callers_launch_each_selected_issue_at_most_once() {
    let e = Env::new();
    configure(&e, "");
    let first = e.create(&["Contended first", "-p", "P0"]);
    let second = e.create(&["Contended second", "-p", "P1"]);
    let fallback = e.create(&["Not selected", "-p", "P2"]);
    // Both processes must finish selection before either can claim. The bounded
    // probe also fails promptly if a process exits before reaching the barrier.
    set_launcher_argv(&e, "available", vec![
        "sh".into(), "-c".into(),
        "touch \"probe-$BATCH_CALLER\"; n=0; while [ ! -f probe-a ] || [ ! -f probe-b ]; do n=$((n+1)); [ \"$n\" -lt 200 ] || exit 1; sleep 0.01; done".into(),
    ]);
    let a = e
        .std_cmd()
        .env("BATCH_CALLER", "a")
        .args([
            "--json",
            "run",
            "--limit",
            "2",
            "--harness",
            "harnesses.omp",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let b = e
        .std_cmd()
        .env("BATCH_CALLER", "b")
        .args([
            "--json",
            "run",
            "--limit",
            "2",
            "--harness",
            "harnesses.omp",
        ])
        .output()
        .unwrap();
    let a = a.wait_with_output().unwrap();
    let mut successes = std::collections::HashMap::new();
    for (status, stdout) in [(a.status, a.stdout), (b.status, b.stdout)] {
        let envelope: Value = serde_json::from_slice(&stdout).unwrap();
        let batch = if status.success() {
            &envelope["data"]
        } else {
            &envelope["error"]
        };
        let results = batch["results"]
            .as_array()
            .unwrap_or_else(|| panic!("batch result missing: {envelope:#}"));
        assert_eq!(results.len(), 2, "{envelope:#}");
        for (result, id) in results.iter().zip([&first, &second]) {
            assert_eq!(result["issue"], *id);
            if result["status"] == "started" {
                *successes.entry(id.clone()).or_insert(0) += 1;
            } else {
                assert_eq!(result["status"], "failed");
            }
        }
    }
    for id in [&first, &second] {
        assert_eq!(successes.get(id), Some(&1));
        let issue = e.ok(&["show", id, "--with", "claims"]);
        assert_eq!(issue["state"], "claimed");
        assert_eq!(issue["claims"].as_array().unwrap().len(), 1);
    }
    let mut launches: Vec<_> = std::fs::read_to_string(e.repo().join("launches"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    launches.sort();
    let mut expected = vec![format!("trk-{first}"), format!("trk-{second}")];
    expected.sort();
    assert_eq!(launches, expected);
    assert_eq!(
        e.ok(&["show", &fallback, "--with", "claims"])["claims"],
        json!([])
    );
    assert!(!e.trk_dir().join("worktrees").join(&fallback).exists());
}

#[test]
fn tag_queries_compose_with_views_preserve_readiness_and_limit_distinct_issues() {
    let e = Env::new();
    configure(
        &e,
        r#"
[tags]
a = "First"
b = "Second"
[views.tagged]
query = "tag in (a,b) type=bug"
limit = 2
"#,
    );
    e.ok(&["epic", "create", "backend"]);
    let both = e.create(&[
        "Both", "--tag", "a", "--tag", "b", "--type", "bug", "--epic", "backend", "-p", "P0",
    ]);
    let next = e.at(
        "2026-11-20T11:00:00Z",
        &[
            "create", "--repo", ".", "Next", "--tag", "a", "--type", "bug", "--epic", "backend",
            "-p", "P1",
        ],
    );
    e.create(&[
        "Low", "--tag", "b", "--type", "bug", "--epic", "backend", "-p", "P3",
    ]);
    e.create(&["Wrong type", "--tag", "a", "--epic", "backend", "-p", "P0"]);
    e.create(&["Wrong epic", "--tag", "a", "--type", "bug", "-p", "P0"]);
    let blocker = e.create(&["Blocker"]);
    e.create(&[
        "Blocked",
        "--tag",
        "a",
        "--type",
        "bug",
        "--epic",
        "backend",
        "-p",
        "P0",
        "--blocked-by",
        &blocker,
    ]);
    for state in ["claimed", "waiting", "closed"] {
        let id = e.create(&[
            state, "--tag", "a", "--type", "bug", "--epic", "backend", "-p", "P0",
        ]);
        match state {
            "claimed" => {
                e.ok(&["claim", &id]);
            }
            "waiting" => {
                e.ok(&["claim", &id]);
                e.ok(&["wait", &id, "--reason", "Decision"]);
            }
            _ => {
                e.ok(&["close", &id]);
            }
        }
    }
    let query = "@tagged epic=backend priority<=P1";
    let inline = "tag in (a,b) type=bug epic=backend priority<=P1";
    assert_eq!(
        e.ok(&["list", query, "--limit", "20"]),
        e.ok(&["list", inline, "--limit", "20"]),
    );
    let expected = json!([{"id": both}, {"id": next["id"]}]);
    assert_eq!(e.ok(&["ready", query, "--fields", "id"]), expected);
    assert_eq!(e.ok(&["ready", inline, "--fields", "id"]), expected);
    assert_eq!(
        e.ok(&[
            "list",
            "tag in (a,b) ready type=bug epic=backend priority<=P1",
            "--limit",
            "1",
            "--fields",
            "id",
        ]),
        json!([{"id": both}]),
    );
    let preview = e.ok(&[
        "run",
        "--query",
        query,
        "--limit",
        "3",
        "--harness",
        "harnesses.omp",
        "--dry-run",
    ]);
    assert_eq!(preview["results"].as_array().unwrap().len(), 2);
    for (result, issue) in preview["results"]
        .as_array()
        .unwrap()
        .iter()
        .zip(expected.as_array().unwrap())
    {
        assert_eq!(result["issue"], issue["id"]);
    }
    let launched = e.ok(&[
        "run",
        "--query",
        query,
        "--limit",
        "3",
        "--harness",
        "harnesses.omp",
    ]);
    assert_eq!(launched["results"].as_array().unwrap().len(), 2);
    for (result, issue) in launched["results"]
        .as_array()
        .unwrap()
        .iter()
        .zip(expected.as_array().unwrap())
    {
        assert_eq!(result["issue"], issue["id"]);
        assert_eq!(result["status"], "started");
    }
}

#[test]
fn run_tag_query_revalidates_each_admission_without_replacing_lost_matches() {
    let e = Env::new();
    configure(&e, "[tags]\nvisual-proof = 'Inspect the surface'\n");
    let first = e.create(&["First", "--tag", "visual-proof", "-p", "P0"]);
    let removed = e.create(&["Retagged", "--tag", "visual-proof", "-p", "P1"]);
    let third = e.create(&["Third", "--tag", "visual-proof", "-p", "P2"]);
    let fallback = e.create(&["Outside batch", "--tag", "visual-proof", "-p", "P3"]);
    set_launcher_argv(
        &e,
        "start",
        vec![
            "sh".into(),
            "-c".into(),
            "if [ \"$1\" = \"trk-$3\" ]; then \"$2\" edit \"$4\" --remove-tag visual-proof --json >/dev/null || exit; fi; printf '%s\\n' \"$1\" >> launches".into(),
            "trk-launch".into(),
            "{name}".into(),
            assert_cmd::cargo::cargo_bin("trk").to_string_lossy().into_owned(),
            first.clone(),
            removed.clone(),
        ],
    );
    let error = e.err(
        &[
            "run",
            "--query",
            "tag=visual-proof",
            "--limit",
            "3",
            "--harness",
            "harnesses.omp",
        ],
        4,
        "invalid_state",
    );
    assert_eq!(error["results"][0]["issue"], first);
    assert_eq!(error["results"][0]["status"], "started");
    assert_eq!(error["results"][1]["issue"], removed);
    assert_eq!(error["results"][1]["error"]["code"], "invalid_state");
    assert_eq!(error["results"][2]["issue"], third);
    assert_eq!(error["results"][2]["status"], "started");
    for id in [&removed, &fallback] {
        assert_eq!(e.ok(&["show", id, "--with", "claims"])["claims"], json!([]));
    }
    assert_eq!(
        std::fs::read_to_string(e.repo().join("launches")).unwrap(),
        format!("trk-{first}\ntrk-{third}\n"),
    );
}
