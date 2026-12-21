use super::*;

fn claim_shared_landing(ui: &WaitingUi, id: &str) {
    let session = uuid::Uuid::new_v4().to_string();
    let directory = ui.e.trk_dir().join("sessions").join(&session);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        directory.join("herdr-session.json"),
        serde_json::to_vec(&json!({
            "terminal": "exact-origin",
            "space": "origin",
            "shared": true,
        }))
        .unwrap(),
    )
    .unwrap();
    let mut store = trk_core::Store::open(
        &ui.e.trk_dir().join("trk.db"),
        trk_core::StoreOpts {
            now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    store
        .write(&format!("agent:omp:{session}"), false, |c| {
            c.claim(
                id,
                trk_core::ops::ClaimOpts {
                    worktree: Some(
                        ui.e.trk_dir()
                            .join("worktrees")
                            .join(id)
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    host: Some(local_host()),
                    terminal: Some("exact-origin".into()),
                    launcher: Some("herdr".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    ui.e.wait_named(id, "local-merged", &[]);
}

fn shared_landing(ui: &WaitingUi) -> String {
    let id = ui.e.create(&["Issue title"]);
    let worktree = ui.e.trk_dir().join("worktrees").join(&id);
    assert!(
        StdCommand::new("git")
            .current_dir(ui.e.repo())
            .args(["worktree", "add", "-q", "-b", &format!("trk/{id}")])
            .arg(&worktree)
            .status()
            .unwrap()
            .success()
    );
    claim_shared_landing(ui, &id);
    id
}

fn assert_unroutable_gate(ui: &WaitingUi, id: &str, reason: &str) {
    let before = ui.e.ok(&["show", id, "--with", "claims"]);
    let gate = ui.e.gate(id, "touch \"$TRK_REPO/unroutable-handler-ran\"");
    let output =
        ui.e.cmd()
            .env("TRK_ACTOR", before["claim"]["actor"].as_str().unwrap())
            .args([
                "--json",
                "wait",
                id,
                "--gate",
                &gate,
                "--reason",
                "needs a route",
            ])
            .output()
            .unwrap();
    let rejected: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(!output.status.success(), "{rejected}");
    assert_eq!(rejected["error"]["code"], "invalid_field");
    assert_eq!(
        rejected["error"]["message"],
        format!("on_pass wake is unroutable: {reason}")
    );
    let after = ui.e.ok(&["show", id, "--with", "claims"]);
    assert_eq!(after["state"], "claimed");
    assert_eq!(after["claim"], before["claim"]);
    assert_eq!(after["claims"], before["claims"]);
    assert_eq!(after["waiting"], Value::Null);
    let queue = ui.e.ok(&["queue", "run"]);
    assert_eq!(queue["busy"], false, "{queue}");
    assert_eq!(queue["results"], json!([]), "{queue}");
    assert!(!ui.e.repo().join("unroutable-handler-ran").exists());
    assert_eq!(ui.text("messages"), "");
}

fn pass_wait(ui: &WaitingUi, check: &str, alive: bool) -> String {
    let id = ui.e.create(&["Post-pass work"]);
    ui.claim(&id, "exact-origin", alive);
    ui.e.wait_gate(
        &id,
        check,
        &[
            "--on-pass",
            "wake",
            "--reason",
            "verify the installed binary after landing",
        ],
    );
    id
}

#[test]
fn passing_check_wakes_with_no_failure_budget_and_original_actor_can_close() {
    let ui = WaitingUi::new();
    ui.e.set_config("max_wakes = 5", "max_wakes = 0");
    let id = pass_wait(&ui, "exit 0", true);
    let original = ui.e.ok(&["show", &id, "--with", "claims"])["claims"][0].clone();
    let result = ui.check(&id, "");
    assert_eq!(result["result"], "pass_woken");
    assert_eq!(result["state"], "claimed");
    let issue = ui.e.ok(&["show", &id]);
    assert_eq!(issue["claim"]["actor"], original["actor"]);
    assert_eq!(issue["claim"]["terminal"], original["terminal"]);
    assert!(issue.get("wake_count").is_none());
    assert_eq!(issue["close_reason"], Value::Null);
    let messages = ui.text("messages");
    assert!(messages.starts_with("exact-origin\n"), "{messages}");
    assert!(messages.contains("gate-pass-wake"), "{messages}");
    assert!(
        messages.contains("verify the installed binary after landing"),
        "{messages}"
    );
    assert_eq!(ui.text("tab-name"), "Reviewed title");
    assert_eq!(ui.text("renames"), "");
    let mut command = ui.cmd();
    command.env("TRK_ACTOR", original["actor"].as_str().unwrap());
    assert_eq!(resume::success(command, &["close", &id])["state"], "closed");
}

#[test]
fn pass_woken_session_can_wait_for_another_check_without_a_wake_loop() {
    let ui = WaitingUi::new();
    let id = pass_wait(&ui, "exit 0", true);
    assert_eq!(ui.check(&id, "")["result"], "pass_woken");
    let actor = ui.e.ok(&["show", &id])["claim"]["actor"]
        .as_str()
        .unwrap()
        .to_owned();
    let messages = ui.text("messages");
    let mut command = ui.cmd();
    command.env("TRK_ACTOR", actor);
    resume::success(command, &["close", &id, "-m", "Post-pass work finished"]);
    assert_eq!(ui.e.ok(&["show", &id])["state"], "closed");
    let after = ui.text("messages");
    assert!(after.starts_with(&messages));
    assert_eq!(after.matches("gate-pass-wake").count(), 1, "{after}");
    assert_eq!(ui.text("tab-name"), "[closed] Reviewed title");
    assert_eq!(ui.text("space-name"), "Project");
}

#[test]
fn passing_check_reopens_with_pending_work_when_wake_is_unavailable_or_fails() {
    for mode in [
        "missing",
        "unavailable",
        "no-send",
        "send-error",
        "send-rejected",
    ] {
        let ui = WaitingUi::new();
        let id = pass_wait(&ui, "exit 0", false);
        match mode {
            "no-send" => ui.e.configure(|config| { let replacement: toml::Table = toml::from_str("").unwrap(); let profile = config["launcher"]["profiles"]["herdr"].as_table_mut().unwrap(); profile.remove("send"); profile.extend(replacement); }),
            "send-error" => ui.e.configure(|config| { config["launcher"]["profiles"]["herdr"]["send"][0] = "missing-send-program".into(); }),
            "send-rejected" => ui.e.configure(|config| { let replacement: toml::Table = toml::from_str(r#"send       = ["sh", "-c", "echo attempt >> \"$TRK_TEST_UI/attempts\"; exit 1"]"#).unwrap(); let profile = config["launcher"]["profiles"]["herdr"].as_table_mut().unwrap(); profile.remove("send"); profile.extend(replacement); }),
            _ => {}
        }
        let result = ui.check(&id, mode);
        assert_eq!(result["result"], "pass_reopened", "{mode}: {result}");
        assert_eq!(result["state"], "open", "{mode}: {result}");
        let expected = match mode {
            "missing" => "gone_terminal",
            "unavailable" => "liveness_unknown",
            "no-send" => "send_unavailable",
            _ => "delivery_failed",
        };
        assert_eq!(result["wake"]["status"], expected, "{mode}: {result}");
        let issue = ui.e.ok(&["show", &id, "--with", "notes,claims"]);
        assert_eq!(issue["claim"], Value::Null, "{mode}: {issue}");
        assert_eq!(issue["close_reason"], Value::Null, "{mode}: {issue}");
        assert!(
            issue["notes"].as_array().unwrap().iter().any(|note| {
                let body = note["body"].as_str().unwrap();
                body.contains("verify the installed binary after landing")
            }),
            "{mode}: {issue}"
        );
        assert_eq!(ui.text("messages"), "", "{mode}");
        assert_eq!(ui.text("renames"), "", "{mode}");
        assert_eq!(
            ui.text("attempts").lines().count(),
            if mode == "send-rejected" { 10 } else { 0 },
            "{mode}"
        );
    }
}

#[test]
fn waiting_check_marks_only_the_origin_tab_once_and_preserves_notifications() {
    let ui = WaitingUi::new();
    let id = shared_landing(&ui);
    let replacement = ui.e.create(&["Replacement session"]);
    ui.claim(&replacement, "new-session", true);

    let result = ui.check(&id, "");
    assert_eq!(result["result"], "passed");
    assert_eq!(result["state"], "closed");
    assert_eq!(ui.e.ok(&["show", &id])["close_reason"], "done");
    assert_eq!(ui.text("tab-name"), "[closed] Reviewed title");
    assert_eq!(ui.text("space-name"), "Project");
    let messages = ui.text("messages");
    assert!(messages.starts_with("exact-origin\n"), "{messages}");
    assert_eq!(ui.e.ok(&["show", &replacement])["state"], "claimed");

    ui.e.ok(&["reopen", &id]);
    // A new tracked actor may use the same terminal; the retired actor cannot
    // reclaim after reopen. Preserve recorded shared-space ownership.
    claim_shared_landing(&ui, &id);
    assert_eq!(ui.check(&id, "")["state"], "closed");
    assert_eq!(ui.text("tab-name"), "[closed] Reviewed title");
    assert_eq!(ui.text("space-name"), "Project");
    assert_eq!(ui.text("renames"), "renamed\n");
}

#[test]
fn waiting_check_normalizes_edge_markers_and_preserves_embedded_literal_text() {
    for (title, expected) in [
        (
            "Append [closed] to task titles",
            "[closed] Append [closed] to task titles",
        ),
        ("Reviewed title [closed]", "[closed] Reviewed title"),
        (
            "Reviewed title [closed] [closed]",
            "[closed] Reviewed title",
        ),
        ("[closed] Reviewed title", "[closed] Reviewed title"),
        (
            "[closed] Reviewed title [closed]",
            "[closed] Reviewed title",
        ),
        (
            "Append [closed] to titles [closed]",
            "[closed] Append [closed] to titles",
        ),
    ] {
        let ui = WaitingUi::new();
        std::fs::write(ui.e.dir.path().join("tab-name"), title).unwrap();
        let id = shared_landing(&ui);
        assert_eq!(ui.check(&id, "")["state"], "closed");
        assert_eq!(ui.text("tab-name"), expected);
        assert_eq!(ui.text("space-name"), "Project");
        assert_eq!(
            ui.text("renames"),
            if title == expected { "" } else { "renamed\n" },
            "{title}"
        );
    }
}

#[test]
fn failed_and_retrying_waiting_checks_do_not_mark_tabs_closed() {
    for (exit, result, state) in [(1, "woken", "claimed"), (75, "retry", "waiting")] {
        let ui = WaitingUi::new();
        ui.e.set_config("max_wakes = 5", "");
        let id = ui.waiting(&format!("echo failure evidence; exit {exit}"), true);
        let out = ui.check(&id, "");
        assert_eq!(out["result"], result);
        assert_eq!(out["state"], state);
        assert_eq!(ui.text("tab-name"), "Reviewed title");
        assert_eq!(ui.text("space-name"), "Project");
        assert_eq!(ui.text("renames"), "");
        let messages = ui.text("messages");
        if exit == 1 {
            assert!(messages.starts_with("exact-origin\n"), "{messages}");
            assert!(messages.contains("wake 1 of 5"), "{messages}");
            assert!(messages.contains("failure evidence"), "{messages}");
            assert!(
                messages.contains("Gate observation: needs_attention"),
                "{messages}"
            );
            let issue = ui.e.ok(&["show", &id, "--with", "events,claims,notes"]);
            assert_eq!(issue["claim"]["terminal"], "exact-origin");
            let claims = issue["claims"].as_array().unwrap();
            assert_eq!(claims[0]["actor"], claims[1]["actor"]);
            assert_eq!(
                issue["gate_result"]["evidence"]["observation"]["outcome"],
                "needs_attention"
            );
        } else {
            assert_eq!(messages, "");
        }
    }
}

#[test]
fn wake_budget_is_shown_in_both_active_states_and_caps_delivered_wakes() {
    let ui = WaitingUi::new();
    ui.e.set_config("max_wakes = 5", "max_wakes = 2");
    let check = "echo capped failure evidence; exit 1";
    let id = ui.waiting(check, true);
    assert!(ui.e.ok(&["show", &id]).get("wake_count").is_none());
    for count in 1..=2 {
        assert_eq!(ui.check(&id, "")["result"], "woken");
        let issue = ui.e.ok(&["show", &id]);
        assert_eq!(issue["state"], "claimed");
        assert_eq!(issue["wake_count"], count);
        let messages = ui.text("messages");
        assert!(
            messages.contains(&format!("wake {count} of 2")),
            "{messages}"
        );
        for state in ["claimed", "waiting"] {
            if state == "waiting" {
                ui.e.wait_gate(&id, check, &[]);
            }
            let issue = ui.e.ok(&["show", &id]);
            assert_eq!(issue["state"], state);
            assert_eq!(issue["wake_count"], count);
            let out =
                ui.e.cmd()
                    .args(["--format", "pretty", "show", &id])
                    .output()
                    .unwrap();
            assert!(out.status.success());
            let pretty = String::from_utf8(out.stdout).unwrap();
            assert!(
                pretty
                    .lines()
                    .any(|line| { line.contains("wakes") && line.contains(&count.to_string()) }),
                "{pretty}"
            );
        }
    }
    let messages = ui.text("messages");
    let result = ui.check(&id, "");
    assert_eq!(result["result"], "failed");
    assert_eq!(result["state"], "open");
    assert_eq!(result["wake"]["status"], "wake_cap_exhausted");
    assert_eq!(ui.text("messages"), messages);
    let issue = ui.e.ok(&["show", &id, "--with", "notes"]);
    assert!(issue.get("wake_count").is_none());
    let observation = &issue["gate_result"]["evidence"]["observation"];
    assert_eq!(observation["outcome"], "needs_attention");
    assert!(
        observation["summary"]
            .as_str()
            .unwrap()
            .contains("capped failure evidence"),
        "{issue}"
    );
}

#[test]
fn zero_wake_budget_never_delivers_failure_wakes_to_a_live_waiting_session() {
    let ui = WaitingUi::new();
    ui.e.set_config("max_wakes = 5", "max_wakes = 0");
    let id = ui.waiting("echo disabled wake evidence; exit 1", true);
    let result = ui.check(&id, "");
    assert_eq!(result["result"], "failed");
    assert_eq!(result["state"], "open");
    assert_eq!(result["wake"]["status"], "wake_cap_exhausted");
    assert_eq!(ui.text("messages"), "");
    let issue = ui.e.ok(&["show", &id, "--with", "claims"]);
    assert!(issue.get("wake_count").is_none());
    assert_eq!(issue["claims"].as_array().unwrap().len(), 1);
}

#[test]
fn failed_waiting_checks_reopen_when_session_is_gone_or_wake_cannot_be_sent() {
    for mode in [
        "no-send",
        "missing",
        "unavailable",
        "send-error",
        "send-rejected",
    ] {
        let ui = WaitingUi::new();
        let id = ui.waiting("echo failure evidence; exit 2", false);
        match mode {
            "no-send" => ui.e.configure(|config| { let replacement: toml::Table = toml::from_str("").unwrap(); let profile = config["launcher"]["profiles"]["herdr"].as_table_mut().unwrap(); profile.remove("send"); profile.extend(replacement); }),
            "send-error" => ui.e.configure(|config| { config["launcher"]["profiles"]["herdr"]["send"][0] = "missing-send-program".into(); }),
            "send-rejected" => ui.e.configure(|config| { let replacement: toml::Table = toml::from_str(r#"send       = ["sh", "-c", "echo attempt >> \"$TRK_TEST_UI/attempts\"; exit 1"]"#).unwrap(); let profile = config["launcher"]["profiles"]["herdr"].as_table_mut().unwrap(); profile.remove("send"); profile.extend(replacement); }),
            _ => {}
        }
        let result = ui.check(&id, mode);
        assert_eq!(result["result"], "failed", "{mode}: {result}");
        assert_eq!(result["state"], "open", "{mode}: {result}");
        let expected = match mode {
            "missing" => "gone_terminal",
            "unavailable" => "liveness_unknown",
            "no-send" => "send_unavailable",
            _ => "delivery_failed",
        };
        assert_eq!(result["wake"]["status"], expected, "{mode}: {result}");
        assert!(
            result["wake"]["next_action"]
                .as_str()
                .unwrap()
                .contains(&format!("trk run {id}"))
        );
        if mode == "send-error" {
            assert!(
                result["wake"]["detail"]
                    .as_str()
                    .unwrap()
                    .contains("missing-send-program"),
                "{result}"
            );
        }
        let dashboard = resume::success(ui.cmd(), &["dashboard"]);
        assert_eq!(dashboard["condition_runs"][0]["wake"], result["wake"]);
        let row = dashboard["issues"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap();
        assert_eq!(row["wake"], result["wake"]);
        let attention = row["attention"].to_string();
        assert!(!attention.contains("decision"), "{row}");
        assert!(attention.contains("trk run"), "{row}");
        assert!(
            result["output"]
                .as_str()
                .unwrap()
                .contains("failure evidence")
        );
        let issue = ui.e.ok(&["show", &id, "--with", "events,claims,notes"]);
        assert_eq!(issue["claim"], Value::Null, "{mode}: {issue}");
        assert_eq!(issue["derived"]["ready"], true, "{mode}: {issue}");
        assert!(
            issue["notes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| { n["body"].as_str().unwrap().contains("failure evidence") })
        );
        assert!(
            issue["notes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["wake"] == result["wake"])
        );
        let claims = issue["claims"].as_array().unwrap();
        if mode.starts_with("send-") {
            assert_eq!(claims.len(), 2, "{mode}: {claims:?}");
            assert!(claims[1]["released_at"].is_string(), "{mode}: {claims:?}");
        } else {
            assert_eq!(claims.len(), 1, "{mode}: {claims:?}");
        }
        assert_eq!(ui.text("messages"), "", "{mode}");
        assert_eq!(ui.text("renames"), "", "{mode}");
        assert_eq!(
            ui.text("attempts").lines().count(),
            if mode == "send-rejected" { 10 } else { 0 },
            "{mode}"
        );
    }
}

#[test]
fn timed_out_waiting_check_wakes_its_live_session() {
    let ui = WaitingUi::new();
    ui.e.configure(|config| {
        config["queue"]["timeout"] = "1s".into();
    });
    let id = ui.waiting("echo timeout evidence; sleep 30", true);
    let result = ui.check(&id, "");
    assert_eq!(result["result"], "woken");
    assert_eq!(result["state"], "claimed");
    assert_eq!(result["timed_out"], true);
    let message = ui.text("messages");
    assert!(message.contains("timeout"), "{message}");
}

#[test]
fn waiting_check_ui_and_message_failures_are_independent_and_nonfatal() {
    for mode in [
        "dormant",
        "no-send",
        "send",
        "rename",
        "unavailable",
        "missing",
        "headless",
    ] {
        let ui = WaitingUi::new();
        match mode {
            "no-send" => ui.e.configure(|config| {
                let replacement: toml::Table = toml::from_str("").unwrap();
                let profile = config["launcher"]["profiles"]["herdr"]
                    .as_table_mut()
                    .unwrap();
                profile.remove("send");
                profile.extend(replacement);
            }),
            "send" => ui.e.configure(|config| {
                config["launcher"]["profiles"]["herdr"]["send"][0] = "missing-send-program".into();
            }),
            "headless" => ui.e.configure(|config| {
                let profile = config["launcher"]["profiles"]["herdr"]
                    .as_table_mut()
                    .unwrap();
                profile.remove("driver");
                profile.insert("start".into(), toml::Value::try_from(["true"]).unwrap());
            }),
            _ => {}
        }
        let id = shared_landing(&ui);
        assert_eq!(ui.check(&id, mode)["state"], "closed", "{mode}");
        assert_eq!(ui.e.ok(&["show", &id])["state"], "closed", "{mode}");
        let renamed = matches!(mode, "dormant" | "no-send" | "send");
        assert_eq!(
            ui.text("tab-name"),
            if renamed {
                "[closed] Reviewed title"
            } else {
                "Reviewed title"
            },
            "{mode}"
        );
        assert_eq!(ui.text("space-name"), "Project", "{mode}");
        let notified = matches!(mode, "dormant" | "rename");
        assert_eq!(!ui.text("messages").is_empty(), notified, "{mode}");
    }
}

#[test]
fn headless_gate_is_rejected_without_waking_an_older_session() {
    let ui = WaitingUi::new();
    let id = ui.e.create(&["Headless wait"]);
    ui.claim(&id, "exact-origin", true);
    let mut store = trk_core::Store::open(
        &ui.e.trk_dir().join("trk.db"),
        trk_core::StoreOpts {
            now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            c.release_claim(&id, true, None)
        })
        .unwrap();
    let detached = store
        .write("agent:omp:headless-replacement", false, |c| {
            c.claim(&id, trk_core::ops::ClaimOpts::default())
        })
        .unwrap();
    assert_unroutable_gate(&ui, &id, "the selected session has no terminal");
    assert_eq!(
        store
            .read(None, |c| c.active_claim(&id))
            .unwrap()
            .unwrap()
            .id,
        detached.id
    );
}

fn due_watcher(e: &Env) -> CheckRunner {
    // Unlike Env's usual frozen clock, retries must become due as time passes.
    let child = StdCommand::new(assert_cmd::cargo::cargo_bin("trk"))
        .current_dir(e.repo())
        .env("HOME", e.dir.path().join("home"))
        .env("TRK_USER_DIR", e.user_dir())
        .env("TRK_HOME", e.trk_dir())
        .env("TRK_ACTOR", "human:alice@example.com")
        .env_remove("TRK_NOW")
        .env_remove("TRK_FORMAT")
        .env_remove("TRK_DIR")
        .args(["queue", "run", "--watch", "1h", "--no-gc"])
        .stdout(std::fs::File::create(e.repo().join("watch-output")).unwrap())
        .stderr(std::fs::File::create(e.repo().join("watch-error")).unwrap())
        .process_group(0)
        .spawn()
        .unwrap();
    CheckRunner {
        child,
        group_file: e.repo().join("check-shell"),
    }
}

fn assert_prompt_check(path: &Path, due: jiff::Timestamp) {
    let deadline = due + jiff::SignedDuration::from_millis(1250);
    while !path.exists() {
        assert!(
            jiff::Timestamp::now() < deadline,
            "{} did not start within about a second of {due}\nstdout: {}\nstderr: {}",
            path.display(),
            std::fs::read_to_string(path.parent().unwrap().join("watch-output"))
                .unwrap_or_default(),
            std::fs::read_to_string(path.parent().unwrap().join("watch-error")).unwrap_or_default()
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn gates_reject_unknown_hosts_and_missing_launcher_routes_without_releasing_claims() {
    for (route, reason) in [
        ("unknown-host", "the selected session has no known host"),
        (
            "nonlocal-host",
            "the selected session host is unknown or nonlocal",
        ),
        (
            "missing-launcher",
            "the selected launcher has no configured send route",
        ),
        (
            "no-send",
            "the selected launcher has no configured send route",
        ),
    ] {
        let ui = WaitingUi::new();
        if route == "no-send" {
            ui.e.configure(|config| {
                config["launcher"]["profiles"]["herdr"]
                    .as_table_mut()
                    .unwrap()
                    .remove("send");
            });
        }
        let id = ui.e.create(&["Route diagnostics"]);
        let mut store = trk_core::Store::open(
            &ui.e.trk_dir().join("trk.db"),
            trk_core::StoreOpts {
                now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
                ..Default::default()
            },
        )
        .unwrap();
        store
            .write("agent:omp:route", false, |c| {
                c.claim(
                    &id,
                    trk_core::ops::ClaimOpts {
                        terminal: Some("exact-origin".into()),
                        host: match route {
                            "unknown-host" => None,
                            "nonlocal-host" => Some("remote.invalid".into()),
                            _ => Some(local_host()),
                        },
                        launcher: Some(
                            if route == "missing-launcher" {
                                "deleted-profile"
                            } else {
                                "herdr"
                            }
                            .into(),
                        ),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        assert_unroutable_gate(&ui, &id, reason);
    }
}

#[test]
fn watcher_picks_up_new_and_changed_waits_without_waiting_for_pause() {
    let e = Env::new();
    let changed = e.create(&["Wait scheduled far in the future"]);
    e.claim_gate_at(&changed, "2099-01-01T00:00:00Z");
    e.at(
        "2099-01-01T00:00:00Z",
        &[
            "wait",
            &changed,
            "--gate",
            &e.gate(&changed, "exit 75"),
            "--reason",
            "later",
        ],
    );
    let mut watcher = due_watcher(&e);
    check_watch::snapshot(&e, watcher.child.id(), false);

    e.waiting("New wait", "touch \"$TRK_REPO/new-started\"");
    assert_prompt_check(&e.repo().join("new-started"), jiff::Timestamp::now());
    e.wait_gate(&changed, "touch \"$TRK_REPO/changed-started\"", &[]);
    assert_prompt_check(&e.repo().join("changed-started"), jiff::Timestamp::now());
    check_wait_until("both due checks to finish", || {
        e.ok(&["show", &changed])["state"] == "open"
    });
    watcher.signal("-TERM");
    watcher.wait();
    let output = std::fs::read_to_string(e.repo().join("watch-output")).unwrap();
    assert!(output.contains(&changed), "{output}");
}

#[test]
fn watcher_runs_retry_at_earliest_deadline_without_replaying_it_early() {
    let e = Env::new();
    let later = e.create(&["Later deadline"]);
    e.claim_gate_at(&later, "2099-01-01T00:00:00Z");
    e.at(
        "2099-01-01T00:00:00Z",
        &[
            "wait",
            &later,
            "--gate",
            &e.gate(&later, "exit 75"),
            "--reason",
            "later",
        ],
    );
    let check = "if [ -f \"$TRK_REPO/first-run\" ]; then \
                     touch \"$TRK_REPO/retried\"; exit 0; \
                 fi; touch \"$TRK_REPO/first-run\"; exit 75";
    let id = e.create(&["Retry soon"]);
    e.claim_gate(&id);
    e.wait_gate(&id, check, &["--every", "2s"]);
    let mut watcher = due_watcher(&e);
    let mut next = Value::Null;
    check_wait_until("the retry deadline to be recorded", || {
        next = e.ok(&["show", &id])["waiting"]["next_run_at"].clone();
        next.as_str()
            .is_some_and(|next| next > "2026-11-20T10:00:00Z")
    });
    let due = next.as_str().unwrap().parse::<jiff::Timestamp>().unwrap();
    let marker = e.repo().join("retried");
    assert!(
        !marker.exists(),
        "a retry ran before its scheduled deadline"
    );
    // Queue comparisons round the issue clock to seconds; allow that half-second
    // boundary, but reject immediate or poll-cadence retries.
    while jiff::Timestamp::now() + jiff::SignedDuration::from_millis(500) < due {
        assert!(
            !marker.exists(),
            "a retry ran before its scheduled deadline"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_prompt_check(&marker, due);
    assert_eq!(e.ok(&["show", &later])["state"], "waiting");
    watcher.signal("-TERM");
    watcher.wait();
}

#[test]
fn idle_watcher_does_not_churn_queue_ownership() {
    let e = Env::new();
    let mut watcher = due_watcher(&e);
    check_wait_until("the initial idle pass and its due-driven schedule", || {
        let dashboard = e.ok(&["dashboard"]);
        let runner = &dashboard["queue_runner"];
        if runner["pid"] != watcher.child.id() || runner["busy"] != false {
            return false;
        }
        let (Some(finished), Some(next), Some(pause)) = (
            runner["last_pass_finished_at"].as_str(),
            runner["next_pass_at"].as_str(),
            runner["pause_seconds"].as_i64(),
        ) else {
            return false;
        };
        let finished: jiff::Timestamp = finished.parse().unwrap();
        let next: jiff::Timestamp = next.parse().unwrap();
        // Finishing a pass publishes finished + pause provisionally. Wait for
        // the due-driven watcher to replace it before sampling data_version.
        next != finished + jiff::SignedDuration::from_secs(pause)
    });
    let store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    // Observe several idle polls before the five-second heartbeat.
    let version = || {
        store
            .conn()
            .query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    std::thread::sleep(std::time::Duration::from_millis(750));
    assert_eq!(
        version(),
        before,
        "idle polling must not keep writing the store"
    );
    watcher.signal("-TERM");
    watcher.wait();
}

#[test]
fn busy_watcher_picks_up_due_work_promptly_after_queue_is_released() {
    let e = Env::new();
    let owner = e.waiting(
        "Own the queue",
        "echo $$ > \"$TRK_REPO/check-shell\"; \
         while [ ! -f \"$TRK_REPO/release\" ]; do sleep 0.02; done",
    );
    let mut holder = CheckRunner::spawn(&e);
    holder.ready();
    let mut watcher = due_watcher(&e);
    let store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    check_wait_until("the watcher to register behind the one-shot runner", || {
        store
            .conn()
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM check_watch WHERE pid = ?1)",
                [i64::from(watcher.child.id())],
                |row| row.get::<_, bool>(0),
            )
            .unwrap()
    });
    let running = check_watch::snapshot(&e, holder.child.id(), true);
    assert_eq!(running["running"][0]["issue_id"], owner);
    e.waiting("Queued behind holder", "touch \"$TRK_REPO/queued-started\"");
    let marker = e.repo().join("queued-started");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!marker.exists(), "checks must remain serialized");
    std::fs::write(e.repo().join("release"), "").unwrap();
    assert_prompt_check(&marker, jiff::Timestamp::now());
    assert!(holder.wait().success());
    watcher.signal("-TERM");
    watcher.wait();
}

fn schedule_text(e: &Env) -> String {
    let out = e
        .cmd()
        .args(["--format", "pretty", "queue", "schedule"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn assert_schedule_waiting(e: &Env, check: &Value) {
    let show = e.ok(&["show", check["issue"].as_str().unwrap()]);
    let waiting = &show["waiting"];
    assert_eq!(check["repository_id"], show["repository"]["id"]);
    for field in [
        "gate",
        "wait_id",
        "phase",
        "due",
        "next_run_at",
        "started_at",
        "admission",
    ] {
        assert_eq!(
            &check[field], &waiting[field],
            "shared waiting field {field}"
        );
    }
    assert_eq!(check["timeout_ms"], waiting["schedule"]["timeout_ms"]);
    for field in [
        "handler",
        "context",
        "inputs",
        "pending_work",
        "repository",
        "result",
    ] {
        assert!(check.get(field).is_none(), "leaked {field}");
    }
}

#[test]
fn schedule_without_runner_is_read_only_and_excludes_human_waits() {
    let e = Env::new();
    let empty = e.ok(&["queue", "schedule"]);
    assert_eq!(empty["at"], "2026-11-20T10:00:00Z");
    assert!(empty["runner"].is_null());
    for field in ["running", "queued", "scheduled", "stalled"] {
        assert_eq!(empty[field], serde_json::json!([]));
    }
    assert!(schedule_text(&e).contains("no runner"));

    let future = e.waiting("Retry in the future", "exit 75");
    e.ok(&["queue", "run", &future]);
    let due = e.waiting(
        "Due but not executed",
        "touch \"$TRK_REPO/schedule-must-not-run\"",
    );
    let human = e.create(&["Human decision"]);
    e.ok(&["claim", &human]);
    e.ok(&["wait", &human, "--reason", "Choose an option"]);
    let store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    let version = || {
        store
            .conn()
            .query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    let schedule = e.ok(&["queue", "schedule"]);
    assert!(schedule["runner"].is_null());
    assert_eq!(schedule["running"], serde_json::json!([]));
    assert_eq!(schedule["queued"], serde_json::json!([]));
    assert_eq!(schedule["stalled"].as_array().unwrap().len(), 1);
    assert_eq!(schedule["stalled"][0]["issue"], due);
    assert_eq!(schedule["stalled"][0]["phase"], "stalled");
    assert_eq!(schedule["stalled"][0]["due"], true);
    assert_eq!(
        schedule["stalled"][0]["admission"]["blockers"][0]["kind"],
        "no_runner"
    );
    assert!(schedule["stalled"][0]["elapsed_ms"].is_null());
    assert_eq!(schedule["scheduled"].as_array().unwrap().len(), 1);
    assert_eq!(schedule["scheduled"][0]["issue"], future);
    assert_eq!(schedule["scheduled"][0]["phase"], "scheduled");
    assert_eq!(schedule["scheduled"][0]["due"], false);
    assert_eq!(
        schedule["scheduled"][0]["next_run_at"],
        "2026-11-20T10:05:00Z"
    );
    for field in ["stalled", "scheduled"] {
        assert_schedule_waiting(&e, &schedule[field][0]);
    }
    let locks = e.ok(&["queue", "locks"]);
    assert_eq!(locks["scheduler"], schedule["scheduler"]);
    for output in [&locks, &schedule] {
        assert!(!output.to_string().contains("schedule-must-not-run"));
    }
    let pretty = schedule_text(&e);
    for text in [
        "Stalled",
        "Scheduled",
        &due,
        &future,
        "2026-11-20T10:05:00Z",
    ] {
        assert!(pretty.contains(text), "{pretty}");
    }
    assert!(!pretty.contains(&human), "{pretty}");
    assert!(!e.repo().join("schedule-must-not-run").exists());
    assert_eq!(
        version(),
        before,
        "schedule must not write or acquire the queue lock"
    );
}

#[test]
fn schedule_idle_watcher_displays_priority_order_without_promising_start_times() {
    let e = Env::new();
    let low = e.create(&["Low priority", "--priority", "p3"]);
    let high = e.create(&["High priority", "--priority", "p0"]);
    for id in [&low, &high] {
        e.claim_gate(id);
        e.wait_gate(id, "touch \"$TRK_REPO/idle-schedule-must-not-run\"", &[]);
    }
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    let pid = i64::from(std::process::id());
    let host = local_host();
    let next: jiff::Timestamp = "2026-11-20T10:01:00Z".parse().unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            c.check_watch_register(pid, Some(&host))?;
            c.check_watch_pause(pid, Some(&host), 60)?;
            c.check_watch_next_pass(pid, Some(&host), next)
        })
        .unwrap();
    let schedule = e.ok(&["queue", "schedule"]);
    assert_eq!(schedule, e.ok(&["queue", "schedule"]));
    assert_eq!(schedule["runner"]["pid"], pid);
    assert_eq!(schedule["runner"]["host"], host);
    assert_eq!(schedule["runner"]["busy"], false);
    assert_eq!(schedule["runner"]["pause_seconds"], 60);
    assert_eq!(schedule["runner"]["next_pass_at"], next.to_string());
    assert_eq!(schedule["running"], serde_json::json!([]));
    assert_eq!(schedule["queued"].as_array().unwrap().len(), 2);
    for (index, id) in [&high, &low].into_iter().enumerate() {
        let check = &schedule["queued"][index];
        assert_eq!(check["issue"], *id);
        assert_eq!(check["phase"], "queued");
        assert_eq!(check["admission"]["order"], index + 1);
        assert!(check["elapsed_ms"].is_null());
        assert_schedule_waiting(&e, check);
    }
    let pretty = schedule_text(&e);
    assert!(
        !pretty.contains("POSITION") && !pretty.contains("ETA"),
        "{pretty}"
    );
    for text in [
        "Queued",
        &pid.to_string(),
        &host,
        &high,
        &low,
        "2026-11-20T10:01:00Z",
        "60s",
    ] {
        assert!(pretty.contains(text), "{pretty}");
    }
    assert!(pretty.to_lowercase().contains("idle"), "{pretty}");
    assert!(!e.repo().join("idle-schedule-must-not-run").exists());
}

#[test]
fn schedule_busy_one_shot_reports_elapsed_and_leaves_queued_checks_alone() {
    let e = Env::new();
    let future = e.waiting("Scheduled retry", "exit 75");
    e.ok(&["queue", "run", &future]);
    let running = e.waiting(
        "Running check",
        "echo $$ > \"$TRK_REPO/check-shell\"; \
         while [ ! -f \"$TRK_REPO/release\" ]; do sleep 0.02; done",
    );
    let mut command = StdCommand::new(assert_cmd::cargo::cargo_bin("trk"));
    command
        .args(["--json", "queue", "run", "--all"])
        .stdout(std::fs::File::create(e.repo().join("runner-output")).unwrap())
        .stderr(std::fs::File::create(e.repo().join("runner-error")).unwrap());
    let mut runner = CheckRunner::spawn_command(&e, command);
    runner.ready();
    check_watch::snapshot(&e, runner.child.id(), true);
    let queued = e.waiting(
        "Queued check",
        "touch \"$TRK_REPO/queued-schedule-must-not-run\"",
    );
    // Elapsed time must be physical, not relative to the frozen issue clock.
    let before = jiff::Timestamp::now().as_millisecond();
    let schedule = e.ok(&["queue", "schedule"]);
    let after = jiff::Timestamp::now().as_millisecond();
    assert_eq!(schedule["runner"]["pid"], runner.child.id());
    assert_eq!(schedule["runner"]["busy"], true);
    assert_eq!(schedule["running"].as_array().unwrap().len(), 1);
    let check = &schedule["running"][0];
    assert_eq!(check["issue"], running);
    assert_eq!(check["phase"], "running");
    assert_eq!(
        check["started_at"],
        schedule["runner"]["running"][0]["started_at"]
    );
    let started: jiff::Timestamp = check["started_at"].as_str().unwrap().parse().unwrap();
    let measured = started.as_millisecond() + check["elapsed_ms"].as_i64().unwrap();
    assert!((before..=after).contains(&measured));
    assert_eq!(schedule["queued"][0]["issue"], queued);
    let blockers = schedule["queued"][0]["admission"]["blockers"]
        .as_array()
        .unwrap();
    assert!(blockers.iter().any(|b| {
        b["kind"] == "lock"
            && b["holders"]
                .as_array()
                .unwrap()
                .iter()
                .any(|id| id == &running)
    }));
    assert_eq!(schedule["scheduled"][0]["issue"], future);
    assert_schedule_waiting(&e, check);
    assert_schedule_waiting(&e, &schedule["queued"][0]);
    assert_schedule_waiting(&e, &schedule["scheduled"][0]);
    let pretty = schedule_text(&e);
    for text in ["Running", "Queued", "Scheduled", &running, &queued, &future] {
        assert!(pretty.contains(text), "{pretty}");
    }
    assert!(pretty.to_lowercase().contains("busy"), "{pretty}");
    assert!(!e.repo().join("queued-schedule-must-not-run").exists());
    std::fs::write(e.repo().join("release"), "").unwrap();
    let status = runner.wait();
    assert!(
        status.success(),
        "runner exited {status}\nstdout: {}\nstderr: {}",
        std::fs::read_to_string(e.repo().join("runner-output")).unwrap(),
        std::fs::read_to_string(e.repo().join("runner-error")).unwrap()
    );
}

#[test]
fn waiting_check_preserves_historical_dedicated_space_marking() {
    let ui = WaitingUi::new();
    let id = ui.e.create(&["Historical worktree issue"]);
    let worktree = ui.e.dir.path().join("issue-worktree");
    assert!(
        StdCommand::new("git")
            .current_dir(ui.e.repo())
            .args(["worktree", "add", "-q", "-b", &format!("trk/{id}")])
            .arg(&worktree)
            .status()
            .unwrap()
            .success()
    );
    let mut store = trk_core::Store::open(
        &ui.e.trk_dir().join("trk.db"),
        trk_core::StoreOpts {
            now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    store
        .write("agent:omp:legacy-session", false, |c| {
            c.claim(
                &id,
                trk_core::ops::ClaimOpts {
                    worktree: Some(worktree.to_string_lossy().into_owned()),
                    host: Some(local_host()),
                    terminal: Some("exact-origin".into()),
                    launcher: Some("herdr".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    ui.e.wait_named(&id, "local-merged", &[]);
    assert_eq!(ui.check(&id, "")["state"], "closed");
    assert_eq!(ui.text("space-name"), "[closed] Project");
    assert_eq!(ui.text("tab-name"), "Reviewed title");
}
