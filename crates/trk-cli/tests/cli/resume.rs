use super::*;

fn response(mut command: Command, args: &[&str]) -> (i32, Value) {
    let output = command.arg("--json").args(args).output().unwrap();
    let value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{args:?}: invalid JSON ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    });
    (output.status.code().unwrap_or(-1), value)
}

pub(super) fn success(command: Command, args: &[&str]) -> Value {
    let (code, value) = response(command, args);
    assert_eq!(code, 0, "{args:?}: {value:#}");
    assert_eq!(value["ok"], true, "{args:?}: {value:#}");
    value["data"].clone()
}

fn failure(command: Command, args: &[&str], exit: i32, code: &str) -> Value {
    let (actual, value) = response(command, args);
    assert_eq!(actual, exit, "{args:?}: {value:#}");
    assert_eq!(value["ok"], false, "{args:?}: {value:#}");
    assert_eq!(value["error"]["code"], code, "{args:?}: {value:#}");
    value["error"].clone()
}

fn store(ui: &WaitingUi) -> trk_core::Store {
    trk_core::Store::open(
        &ui.e.trk_dir().join("trk.db"),
        trk_core::StoreOpts {
            now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap()
}

fn original_claim(ui: &WaitingUi, id: &str, terminal: Option<&str>) -> trk_core::model::Claim {
    let host = local_host();
    let actor = format!("agent:omp:{id}-original");
    store(ui)
        .write(&actor, false, |c| {
            c.claim(
                id,
                trk_core::ops::ClaimOpts {
                    lease: Some(jiff::SignedDuration::from_mins(1)),
                    worktree: Some(ui.e.repo().to_string_lossy().into_owned()),
                    host: Some(host.clone()),
                    agent: Some("implementer".into()),
                    terminal: terminal.map(str::to_owned),
                    launcher: Some("herdr".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap()
}

fn leave_waiting(ui: &WaitingUi, id: &str, check: Option<&str>) {
    if let Some(check) = check {
        ui.e.wait_gate(id, check, &["--reason", "human decision"]);
    } else {
        ui.e.ok(&["wait", id, "--force", "--reason", "human decision"]);
    }
}

fn recovery_hint(error: &Value, id: &str) {
    let hint = error["hint"].as_str().unwrap();
    assert!(hint.contains(&format!("trk reopen {id} -m")), "{error:#}");
    assert!(hint.contains(&format!("trk run {id}")), "{error:#}");
}

#[test]
fn reclaim_refuses_expired_and_reopened_sessions_without_losing_routing_or_budget() {
    for trigger in ["expiry", "reopen"] {
        let ui = WaitingUi::new();
        let id = ui.e.create(&["Recover a live launched session"]);
        let original = original_claim(&ui, &id, Some("exact-origin"));
        leave_waiting(&ui, &id, Some("exit 1"));
        assert_eq!(ui.check(&id, "")["result"], "woken");
        assert_eq!(
            store(&ui).read(None, |c| c.issue(&id)).unwrap().wake_count,
            1
        );

        if trigger == "expiry" {
            // Sweep the restored claim after its lease, leaving its terminal live.
            ui.e.at(
                "2026-11-20T10:31:00Z",
                &["note", &id, "Sweep the expired claim"],
            );
        } else {
            leave_waiting(&ui, &id, None);
            ui.e.ok(&["reopen", &id]);
        }
        let before = ui.e.ok(&["show", &id, "--with", "all"]);
        assert_eq!(before["state"], "open");
        let messages = ui.text("messages");
        let worktree = ui.e.repo();
        for steal in [false, true] {
            let mut command = ui.cmd();
            command.env("TRK_ACTOR", &original.actor);
            let mut args = vec![
                "claim",
                &id,
                "--worktree",
                worktree.to_str().unwrap(),
                "--lease",
                "1h",
            ];
            if steal {
                args.push("--force");
            }
            let error = failure(command, &args, 5, "not_permitted");
            let hint = error["hint"].as_str().unwrap();
            assert!(hint.contains("human"), "{trigger}: {error:#}");
            assert!(hint.contains(&format!("trk run {id}")), "{error:#}");
            assert!(!hint.contains("trk resume"), "{error:#}");
            assert_eq!(ui.e.ok(&["show", &id, "--with", "all"]), before);
            assert_eq!(
                store(&ui).read(None, |c| c.issue(&id)).unwrap().wake_count,
                1
            );
            assert_eq!(ui.text("messages"), messages);
        }
        let claims = store(&ui).read(None, |c| c.claims(&id)).unwrap();
        assert_eq!(claims.last().unwrap().terminal, original.terminal);
        assert_eq!(claims.last().unwrap().launcher, original.launcher);
        assert_eq!(claims.last().unwrap().agent, original.agent);

        // A genuinely new tracked session can still claim, then receive a wake.
        ui.claim(&id, "new-session", true);
        leave_waiting(&ui, &id, Some("exit 1"));
        assert_eq!(ui.check(&id, "")["result"], "woken");
        let after = ui.e.ok(&["show", &id]);
        assert_eq!(after["claim"]["terminal"], "new-session");
        assert_ne!(after["claim"]["actor"], original.actor);
        assert!(
            ui.text("messages")
                .starts_with(&format!("{messages}new-session\n"))
        );
    }
}

#[test]
fn reclaim_cannot_steal_from_a_replacement_or_reuse_an_older_session() {
    let ui = WaitingUi::new();
    let id = ui.e.create(&["Replaced session"]);
    let original = original_claim(&ui, &id, Some("exact-origin"));
    leave_waiting(&ui, &id, None);
    ui.e.ok(&["reopen", &id]);
    ui.claim(&id, "new-session", true);
    for replacement_active in [true, false] {
        if !replacement_active {
            ui.e.ok(&["release", &id, "--force"]);
        }
        let before = ui.e.ok(&["show", &id, "--with", "all"]);
        let mut command = ui.cmd();
        command.env("TRK_ACTOR", &original.actor);
        failure(command, &["claim", &id, "--force"], 5, "not_permitted");
        assert_eq!(ui.e.ok(&["show", &id, "--with", "all"]), before);
        assert_eq!(ui.text("messages"), "");
    }
}

#[test]
fn reclaim_keeps_headless_claims_and_active_session_idempotence_supported() {
    let ui = WaitingUi::new();
    for actor in ["human:alice@example.com", "agent:omp:headless"] {
        let id = ui.e.create(&["Headless work"]);
        for _ in 0..2 {
            let mut command = ui.cmd();
            command.env("TRK_ACTOR", actor);
            let claim = success(command, &["claim", &id]);
            assert_eq!(claim["claim"]["actor"], actor);
            assert_eq!(claim["claim"]["terminal"], Value::Null);
            ui.e.ok(&["release", &id, "--force"]);
        }
    }
    let id = ui.e.create(&["Active session"]);
    let original = original_claim(&ui, &id, Some("exact-origin"));
    let before = ui.e.ok(&["show", &id, "--with", "all"]);
    let mut command = ui.cmd();
    command.env("TRK_ACTOR", &original.actor);
    success(command, &["claim", &id]);
    assert_eq!(ui.e.ok(&["show", &id, "--with", "all"]), before);
}

#[test]
fn human_resume_restores_the_original_claim_with_a_fresh_lease() {
    for check in [None, Some("exit 75")] {
        let ui = WaitingUi::new();
        ui.e.set_config("max_wakes = 5", "max_wakes = 0");
        let id = ui.e.create(&["Human-authorized resume"]);
        let original = original_claim(&ui, &id, Some("exact-origin"));
        // Chat reporting and human authorization do not depend on a server.
        ui.e.configure(|config| { let replacement: toml::Table = toml::from_str(r#"send = ["sh", "-c", "\"$TRK_TEST_BINARY\" --json show \"$TRK_TEST_ISSUE\" > \"$TRK_TEST_UI/at-send.json\" || exit; printf '%s\\n%s\\n' \"$0\" \"$1\" >> \"$TRK_TEST_UI/messages\"", "{name}", "{text}"]"#).unwrap(); let profile = config["launcher"]["profiles"]["herdr"].as_table_mut().unwrap(); profile.remove("send"); profile.extend(replacement); });
        leave_waiting(&ui, &id, check);
        let before = ui.e.ok(&["show", &id, "--with", "all"]);
        assert_eq!(before["state"], "waiting");
        assert_eq!(before["claim"], Value::Null);
        let mut command = ui.cmd();
        command
            .env("TRK_NOW", "2026-11-20T10:05:00Z")
            .env("TRK_TEST_BINARY", env!("CARGO_BIN_EXE_trk"))
            .env("TRK_TEST_ISSUE", &id);
        let mut args = vec!["resume", &id, "  Continue with option B.  "];
        if check.is_some() {
            args.push("--start-if-gone");
        }
        let result = success(command, &args);
        assert_eq!(result["outcome"], "resumed");
        assert_eq!(result["issue"], id);
        assert_eq!(result["actor"], original.actor);
        assert_eq!(result["terminal"], "exact-origin");
        assert_eq!(result["resumed_from"], original.id);
        assert!(result["claim"].as_i64().unwrap() > original.id);
        assert_eq!(result["message"], "Continue with option B.");
        assert_eq!(result["delivered"], true);
        let messages = ui.text("messages");
        assert!(
            messages.starts_with("exact-origin\n[trk-delivery source=human-resume actor=\"human:alice@example.com\"]\n"),
            "{messages}"
        );
        assert!(
            messages.ends_with("\n\nContinue with option B.\n[/trk-delivery]\n"),
            "{messages}"
        );
        let at_send: Value = serde_json::from_str(&ui.text("at-send.json")).unwrap();
        assert_eq!(at_send["data"]["state"], "claimed");
        assert_eq!(at_send["data"]["claim"]["actor"], original.actor);
        assert_eq!(
            at_send["data"]["claim"]["lease_until"],
            "2026-11-20T10:35:00Z"
        );
        assert_eq!(ui.text("renames"), "");

        let issue =
            ui.e.at("2026-11-20T10:05:00Z", &["show", &id, "--with", "all"]);
        assert_eq!(issue["state"], "claimed");
        assert_eq!(issue["waiting"], Value::Null);
        assert_eq!(issue["wake_count"], before["wake_count"]);
        let claim = &issue["claim"];
        assert_eq!(claim["actor"], original.actor);
        assert_eq!(claim["terminal"], json!(original.terminal));
        assert_eq!(claim["worktree"], json!(original.worktree));
        assert_eq!(claim["host"], json!(original.host));
        assert_eq!(claim["agent"], json!(original.agent));
        assert_eq!(claim["claimed_at"], "2026-11-20T10:05:00Z");
        assert_eq!(claim["lease_until"], "2026-11-20T10:35:00Z");
        let claims = issue["claims"].as_array().unwrap();
        assert_eq!(claims.len(), 2);
        assert_eq!(claims[0], before["claims"][0]);
        assert_eq!(claims[1]["released_at"], Value::Null);
        assert!(
            issue["notes"].as_array().unwrap().iter().any(|note| {
                note["actor"] == "human:alice@example.com"
                    && note["body"]
                        .as_str()
                        .unwrap()
                        .contains("Continue with option B.")
            }),
            "{issue:#}"
        );
        assert!(
            issue["events"].as_array().unwrap().iter().any(|event| {
                event["op"] == "claim"
                    && event["actor"] == "human:alice@example.com"
                    && event["payload"]["resumed_from"] == original.id
            }),
            "{issue:#}"
        );
        assert!(
            issue["events"].as_array().unwrap().iter().any(|event| {
                event["op"] == "note"
                    && event["actor"] == "human:alice@example.com"
                    && event["payload"]["resume"]["result"] == "delivered"
                    && event["payload"]["resume"]["claim"] == result["claim"]
            }),
            "{issue:#}"
        );
        let runs = ui.e.at("2026-11-20T10:05:00Z", &["sessions"]);
        assert_eq!(runs.as_array().unwrap().len(), 1);
        assert_eq!(runs[0]["state"], "claimed");
        assert_eq!(runs[0]["actor"], original.actor);
        assert_eq!(runs[0]["terminal"], "exact-origin");
    }
}

#[test]
fn resume_receipt_distinguishes_original_delivery_and_chat_report() {
    let ui = WaitingUi::new();
    let id = ui.e.create(&["Continue the work", "--id", "04kq7"]);
    let original = original_claim(&ui, &id, Some("exact-origin"));

    leave_waiting(&ui, &id, None);
    ui.cmd()
        .args([
            "--format",
            "pretty",
            "resume",
            &id,
            "--message",
            "Private human instructions",
        ])
        .assert()
        .success()
        .stdout("Resumed #04kq7 — Continue the work (original session in exact-origin).\n");
    assert!(ui.text("messages").contains("Private human instructions"));

    leave_waiting(&ui, &id, None);
    ui.cmd()
        .env("TRK_ACTOR", original.actor)
        .args([            "--format", "pretty",
            "resume",
            &id,
            "--chat-reply",
            "--message",
            "Private chat reply",])
        .assert()
        .success()
        .stdout("Resumed #04kq7 — Continue the work (original session from reported human chat reply).\n");
    assert!(!ui.text("messages").contains("Private chat reply"));
}

#[test]
fn human_and_chat_resume_preserve_a_nonzero_exhausted_automatic_wake_budget() {
    let ui = WaitingUi::new();
    ui.e.set_config("max_wakes = 5", "max_wakes = 1");
    let id = ui.waiting("exit 1", true);
    assert_eq!(ui.check(&id, "")["result"], "woken");
    assert_eq!(ui.e.ok(&["show", &id])["wake_count"], 1);
    leave_waiting(&ui, &id, Some("exit 1"));
    let before = ui.e.ok(&["show", &id, "--with", "claims"]);
    let delivered = ui.text("messages");
    success(
        ui.cmd(),
        &["resume", &id, "One more human-authorized attempt"],
    );
    let after = ui.e.ok(&["show", &id, "--with", "claims"]);
    assert_eq!(after["state"], "claimed");
    assert_eq!(after["wake_count"], 1);
    assert_eq!(after["claims"].as_array().unwrap().len(), 3);
    assert_eq!(after["claim"]["actor"], before["claims"][1]["actor"]);
    let messages = ui.text("messages");
    assert!(
        messages.starts_with(&format!("{delivered}exact-origin\n")),
        "{messages}"
    );
    assert!(
        messages.ends_with("\n\nOne more human-authorized attempt\n[/trk-delivery]\n"),
        "{messages}"
    );

    leave_waiting(&ui, &id, Some("exit 1"));
    let mut command = ui.cmd();
    command.env("TRK_ACTOR", after["claim"]["actor"].as_str().unwrap());
    success(
        command,
        &["resume", &id, "--chat-reply", "Revise before rechecking"],
    );
    let after_chat = ui.e.ok(&["show", &id]);
    assert_eq!(after_chat["state"], "claimed");
    assert_eq!(after_chat["wake_count"], 1);
    assert_eq!(ui.text("messages"), messages);
}

#[test]
fn agents_cannot_authorize_resume() {
    let ui = WaitingUi::new();
    let id = ui.waiting("exit 75", true);
    let before = ui.e.ok(&["show", &id, "--with", "all"]);
    let mut command = ui.cmd();
    command.env("TRK_ACTOR", format!("agent:omp:{id}-exact-origin"));
    let error = failure(
        command,
        &["resume", &id, "--start-if-gone", "Continue"],
        5,
        "not_permitted",
    );
    let hint = error["hint"].as_str().unwrap().to_lowercase();
    assert!(hint.contains("human"), "{error:#}");
    for impersonation in ["--as", "trk_actor", "human:"] {
        assert!(!hint.contains(impersonation), "{error:#}");
    }
    assert_eq!(ui.e.ok(&["show", &id, "--with", "all"]), before);
    assert_eq!(ui.text("messages"), "");
}

#[test]
fn resume_requires_a_nonempty_message() {
    let ui = WaitingUi::new();
    let id = ui.waiting("exit 75", true);
    let before = ui.e.ok(&["show", &id, "--with", "all"]);
    let out = ui.cmd().args(["--json", "resume", &id]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("<MESSAGE>"));
    for args in [
        vec!["resume", id.as_str(), ""],
        vec!["resume", id.as_str(), " \t\n "],
        vec![
            "resume",
            id.as_str(),
            "--start-if-gone",
            "--message",
            " \t\n ",
        ],
    ] {
        failure(ui.cmd(), &args, 2, "bad_args");
    }
    assert_eq!(ui.e.ok(&["show", &id, "--with", "all"]), before);
    assert_eq!(ui.text("messages"), "");
}

#[test]
fn resume_refuses_nonwaiting_and_replacement_claims() {
    for state in ["open", "closed", "replacement"] {
        let ui = WaitingUi::new();
        let id = ui.waiting("exit 75", true);
        if state == "closed" {
            ui.e.ok(&["close", &id]);
        } else {
            ui.e.ok(&["reopen", &id]);
            if state == "replacement" {
                ui.claim(&id, "new-session", true);
            }
        }
        let before = ui.e.ok(&["show", &id, "--with", "all"]);
        failure(
            ui.cmd(),
            &["resume", &id, "Do not resurrect"],
            4,
            "invalid_state",
        );
        assert_eq!(ui.e.ok(&["show", &id, "--with", "all"]), before, "{state}");
        assert_eq!(ui.text("messages"), "", "{state}");
    }
}

#[test]
fn resume_refuses_unavailable_original_sessions_without_replacement() {
    for mode in [
        "remote",
        "unknown-host",
        "missing",
        "unavailable",
        "no-terminal",
        "no-send",
    ] {
        let ui = WaitingUi::new();
        let id = ui.e.create(&["Unavailable waiting session"]);
        let terminal = (mode != "no-terminal").then_some("exact-origin");
        let original = original_claim(&ui, &id, terminal);
        if matches!(mode, "remote" | "unknown-host") {
            store(&ui)
                .conn()
                .execute(
                    "UPDATE claim SET host = ?1 WHERE id = ?2",
                    (
                        (mode == "remote").then_some("unreachable.invalid"),
                        original.id,
                    ),
                )
                .unwrap();
        }
        leave_waiting(&ui, &id, None);
        if mode == "no-send" {
            ui.e.configure(|config| {
                let replacement: toml::Table = toml::from_str("").unwrap();
                let profile = config["launcher"]["profiles"]["herdr"]
                    .as_table_mut()
                    .unwrap();
                profile.remove("send");
                profile.extend(replacement);
            });
        }
        let before = ui.e.ok(&["show", &id, "--with", "all"]);
        let mut command = ui.cmd();
        command.env("TRK_TEST_UI_FAILURE", mode);
        let args = if mode == "missing" {
            vec!["resume", id.as_str(), "Continue"]
        } else {
            vec!["resume", id.as_str(), "--start-if-gone", "Continue"]
        };
        let error = failure(command, &args, 4, "invalid_state");
        recovery_hint(&error, &id);
        assert_eq!(ui.e.ok(&["show", &id, "--with", "all"]), before, "{mode}");
        assert_eq!(ui.text("messages"), "", "{mode}");
        assert_eq!(ui.text("renames"), "", "{mode}");
    }
}

#[test]
fn resume_never_falls_back_to_an_older_live_waiting_session() {
    let ui = WaitingUi::new();
    let id = ui.waiting("exit 75", true);
    ui.e.ok(&["reopen", &id]);
    ui.claim(&id, "dead-session", false);
    leave_waiting(&ui, &id, None);
    let before = ui.e.ok(&["show", &id, "--with", "all"]);
    let error = failure(ui.cmd(), &["resume", &id, "Continue"], 4, "invalid_state");
    recovery_hint(&error, &id);
    assert_eq!(ui.e.ok(&["show", &id, "--with", "all"]), before);
    assert_eq!(ui.text("messages"), "");
}

#[test]
fn resume_serializes_with_live_checks_and_recovers_a_stale_runner() {
    let ui = WaitingUi::new();
    let id = ui.waiting(STUBBORN_CHECK, true);
    let actor = ui.e.ok(&["show", &id])["waiting"]["original_claim"]["actor"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut runner = CheckRunner::spawn(&ui.e);
    let pgid = runner.ready();
    check_wait_until("the check descendant", || {
        ui.e.repo().join("check-child").exists()
    });
    for stale_runner in [false, true] {
        if stale_runner {
            runner.signal("-KILL");
            assert!(!runner.wait().success());
            assert!(check_group_alive(pgid));
        }
        let before = ui.e.ok(&["show", &id, "--with", "all"]);
        assert_eq!(before["state"], "waiting");
        assert_eq!(before["waiting"]["kind"], "gated");
        assert_eq!(
            before["waiting"]["phase"],
            if stale_runner { "stalled" } else { "running" }
        );
        failure(
            ui.cmd(),
            &["resume", &id, "--start-if-gone", "Not while checking"],
            4,
            "invalid_state",
        );
        let mut command = ui.cmd();
        command.env("TRK_ACTOR", &actor);
        failure(
            command,
            &["resume", &id, "--chat-reply", "Revise the pending work"],
            4,
            "invalid_state",
        );
        assert_eq!(ui.e.ok(&["show", &id, "--with", "all"]), before);
        assert_eq!(ui.text("messages"), "");
        assert_check_busy(&ui.e, runner.child.id(), pgid);
    }
    std::fs::write(ui.e.repo().join("check-child-release"), "").unwrap();
    check_wait_until("the stale check group to finish", || {
        !check_group_alive(pgid)
    });
    success(ui.cmd(), &["resume", &id, "The check is now gone"]);
    assert_eq!(ui.e.ok(&["show", &id])["state"], "claimed");
    assert_eq!(ui.e.ok(&["whoami"])["queue_running"], Value::Null);
    let messages = ui.text("messages");
    assert!(messages.starts_with("exact-origin\n"), "{messages}");
    assert!(
        messages.ends_with("\n\nThe check is now gone\n[/trk-delivery]\n"),
        "{messages}"
    );
}

#[test]
fn resume_send_failure_releases_the_restored_claim_and_records_the_failure() {
    for (send, attempts) in [
        (
            r#"send       = ["missing-resume-send-program", "{name}", "{text}"]"#,
            0,
        ),
        (
            r#"send       = ["sh", "-c", "echo attempt >> \"$TRK_TEST_UI/attempts\"; echo resume-send-refused >&2; exit 9"]"#,
            10,
        ),
    ] {
        let ui = WaitingUi::new();
        let id = ui.waiting("exit 75", true);
        let before = ui.e.ok(&["show", &id, "--with", "claims"]);
        ui.e.configure(|config| {
            let replacement: toml::Table = toml::from_str(send).unwrap();
            let profile = config["launcher"]["profiles"]["herdr"]
                .as_table_mut()
                .unwrap();
            profile.remove("send");
            profile.extend(replacement);
        });
        failure(
            ui.cmd(),
            &["resume", &id, "--start-if-gone", "Continue after approval"],
            1,
            "internal",
        );
        let issue = ui.e.ok(&["show", &id, "--with", "all"]);
        assert_eq!(issue["state"], "open");
        assert_eq!(issue["claim"], Value::Null);
        assert_eq!(issue["waiting"], Value::Null);
        assert_eq!(issue["derived"]["ready"], true);
        let claims = issue["claims"].as_array().unwrap();
        assert_eq!(claims.len(), 2);
        assert_eq!(claims[0], before["claims"][0]);
        assert_eq!(claims[1]["actor"], before["claims"][0]["actor"]);
        assert_eq!(claims[1]["terminal"], "exact-origin");
        assert!(claims[1]["released_at"].is_string());
        assert!(claims[1]["release_reason"].is_string());
        assert!(
            issue["notes"].as_array().unwrap().iter().any(|note| {
                let body = note["body"].as_str().unwrap().to_lowercase();
                body.contains("resume") && (body.contains("send") || body.contains("deliver"))
            }),
            "{issue:#}"
        );
        assert_eq!(
            ui.e.ok(&["sessions"]).as_array().unwrap().as_slice(),
            [] as [serde_json::Value; 0]
        );
        assert_eq!(ui.e.ok(&["whoami"])["queue_running"], Value::Null);
        assert_eq!(ui.text("messages"), "");
        assert_eq!(ui.text("attempts").lines().count(), attempts);
    }
}

#[test]
fn plain_send_delivers_without_restoring_waiting_authority() {
    let ui = WaitingUi::new();
    let id = ui.waiting("exit 75", true);
    let before = ui.e.ok(&["show", &id, "--with", "all"]);
    let result = success(ui.cmd(), &["send", &id, "This is only a message"]);
    assert_eq!(result["terminal"], "exact-origin");
    assert_eq!(
        ui.text("messages"),
        "exact-origin\n[trk-delivery source=trk-send actor=\"human:alice@example.com\"]\nThis is only a message\n[/trk-delivery]\n"
    );
    assert_eq!(ui.e.ok(&["show", &id, "--with", "all"]), before);
}

#[test]
fn original_agent_can_wait_resume_from_chat_and_close_without_human_impersonation() {
    let ui = WaitingUi::new();
    let id = ui.e.create(&["Choose the implementation"]);
    let original = original_claim(&ui, &id, Some("exact-origin"));
    let mut command = ui.cmd();
    command.env("TRK_ACTOR", &original.actor);
    success(command, &["wait", &id, "--reason", "Which option?"]);
    let before = ui.e.ok(&["show", &id, "--with", "all"]);
    let reply = "  Use option B.\nKeep the existing interface.  ";
    // The reply already reached this session; a send operation is not required.
    ui.e.configure(|config| {
        let replacement: toml::Table = toml::from_str("").unwrap();
        let profile = config["launcher"]["profiles"]["herdr"]
            .as_table_mut()
            .unwrap();
        profile.remove("send");
        profile.extend(replacement);
    });
    let mut command = ui.cmd();
    command
        .env("TRK_ACTOR", &original.actor)
        .env("TRK_NOW", "2026-11-20T10:05:00Z");
    let resumed = success(
        command,
        &["resume", &id, "--chat-reply", "--message", reply],
    );
    assert_eq!(resumed["actor"], original.actor);
    assert_eq!(resumed["resumed_from"], original.id);
    assert_eq!(resumed["message"], reply);
    assert_eq!(resumed["chat_reply"], true);
    assert_eq!(resumed["delivered"], false);
    let after =
        ui.e.at("2026-11-20T10:05:00Z", &["show", &id, "--with", "all"]);
    assert_eq!(after["state"], "claimed");
    assert_eq!(after["claim"]["actor"], original.actor);
    assert_eq!(after["claim"]["terminal"], "exact-origin");
    assert_eq!(after["claim"]["lease_until"], "2026-11-20T10:35:00Z");
    assert_eq!(after["wake_count"], before["wake_count"]);
    let report = after["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["op"] == "resume_chat")
        .unwrap();
    assert_eq!(report["actor"], original.actor);
    assert_eq!(report["payload"]["message"], reply);
    assert!(after["notes"].as_array().unwrap().iter().any(|note| {
        note["actor"] == original.actor
            && note["body"] == format!("Session reported a human reply in chat:\n\n{reply}")
    }));
    assert_eq!(ui.text("messages"), "");
    let mut command = ui.cmd();
    command
        .env("TRK_ACTOR", &original.actor)
        .env("TRK_NOW", "2026-11-20T10:05:00Z");
    assert_eq!(success(command, &["close", &id])["state"], "closed");
}

#[test]
fn same_chat_resumes_timer_and_named_prerequisite_without_configuration() {
    for gate in ["timer", "custom"] {
        let ui = WaitingUi::new();
        let id = ui.e.create(&["Revise pending work"]);
        let original = original_claim(&ui, &id, Some("exact-origin"));
        let waiting = if gate == "timer" {
            ui.e.wait_named(&id, gate, &["--param", "after=\"1h\""])
        } else {
            ui.e.wait_gate(&id, "touch unexpected-gate-run; exit 0", &[])
        };
        assert_eq!(waiting["waiting"]["kind"], "gated");
        assert_eq!(waiting["waiting"]["on_pass"], "wake");
        ui.e.ok(&["note", &id, "Please continue"]);
        assert_eq!(ui.e.ok(&["show", &id])["state"], "waiting");
        let mut command = ui.cmd();
        command.env("TRK_ACTOR", &original.actor);
        let reply = "Please revise the work before continuing.";
        let resumed = success(
            command,
            &["resume", &id, "--chat-reply", "--message", reply],
        );
        assert_eq!(resumed["message"], reply);
        assert_eq!(resumed["resumed_from"], original.id);
        assert_eq!(resumed["delivered"], false);
        let shown = ui.e.ok(&["show", &id, "--with", "all"]);
        assert_eq!(shown["state"], "claimed");
        assert_eq!(shown["claim"]["actor"], original.actor);
        assert!(shown["waiting"].is_null());
        assert!(shown["gate_result"].is_null());
        assert!(!ui.e.repo().join("unexpected-gate-run").exists());
        assert_eq!(ui.text("messages"), "");
    }
}

#[test]
fn legacy_chat_resume_and_deprecation_guidance() {
    let ui = WaitingUi::new();
    let help = ui.cmd().args(["resume", "--help"]).output().unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("[wait] chat_resume is deprecated"));
    assert!(help.contains("remove an explicit true; keep an explicit false"));

    for enabled in [true, false] {
        ui.e.configure(|config| {
            config.insert(
                "wait".into(),
                toml::from_str::<toml::Table>(&format!("chat_resume = {enabled}"))
                    .unwrap()
                    .into(),
            );
        });
        for gate in [None, Some("exit 75")] {
            let id = ui.e.create(&["Preserve the installation policy"]);
            let original = original_claim(&ui, &id, Some("exact-origin"));
            leave_waiting(&ui, &id, gate);
            let before = ui.e.ok(&["show", &id, "--with", "all"]);
            let mut command = ui.cmd();
            command.env("TRK_ACTOR", &original.actor);
            let args = [
                "resume",
                &id,
                "--chat-reply",
                "--message",
                "Please continue",
            ];
            if enabled {
                assert_eq!(success(command, &args)["actor"], original.actor);
            } else {
                let error = failure(command, &args, 5, "not_permitted");
                assert!(
                    error["message"]
                        .as_str()
                        .unwrap()
                        .contains("deprecated [wait] chat_resume = false")
                );
                assert!(
                    error["hint"]
                        .as_str()
                        .unwrap()
                        .contains(&format!("trk resume {id} --message"))
                );
                assert_eq!(ui.e.ok(&["show", &id, "--with", "all"]), before);
                assert_eq!(
                    success(
                        ui.cmd(),
                        &["resume", &id, "--message", "Use the CLI instead"]
                    )["delivered"],
                    true
                );
            }
            assert_eq!(ui.e.ok(&["show", &id])["state"], "claimed");
        }
    }
}

#[test]
fn chat_reply_resume_refuses_ineligible_reports_without_changing_the_wait() {
    for scenario in [
        "foreign",
        "human",
        "empty",
        "trk-send",
        "gate-notification",
        "human-resume",
    ] {
        let ui = WaitingUi::new();
        let id = ui.e.create(&["Human decision"]);
        let original = original_claim(&ui, &id, Some("exact-origin"));
        leave_waiting(&ui, &id, Some("exit 75"));
        let before = ui.e.ok(&["show", &id, "--with", "all"]);
        let actor = match scenario {
            "foreign" => "agent:omp:someone-else",
            "human" => "human:alice@example.com",
            _ => &original.actor,
        };
        let delivery = format!(
            "[trk-delivery source={scenario} actor=\"human:alice@example.com\"]\nContinue\n[/trk-delivery]"
        );
        let message = match scenario {
            "empty" => " \n\t ",
            "foreign" | "human" => "Continue",
            _ => &delivery,
        };
        let mut command = ui.cmd();
        command.env("TRK_ACTOR", actor);
        failure(
            command,
            &["resume", &id, "--chat-reply", "--message", message],
            if scenario == "empty" { 2 } else { 5 },
            if scenario == "empty" {
                "bad_args"
            } else {
                "not_permitted"
            },
        );
        assert_eq!(
            ui.e.ok(&["show", &id, "--with", "all"]),
            before,
            "{scenario}"
        );
        assert_eq!(ui.text("messages"), "", "{scenario}");
    }
}

#[test]
fn original_agent_chat_report_does_not_require_a_terminal_delivery_route() {
    for scenario in [
        "missing",
        "unavailable",
        "remote",
        "unknown-host",
        "no-terminal",
        "no-launcher",
    ] {
        let ui = WaitingUi::new();
        let id = ui.e.create(&["Unavailable chat session"]);
        let original = original_claim(
            &ui,
            &id,
            (scenario != "no-terminal").then_some("exact-origin"),
        );
        if matches!(scenario, "remote" | "unknown-host") {
            store(&ui)
                .conn()
                .execute(
                    "UPDATE claim SET host = ?1 WHERE id = ?2",
                    (
                        (scenario == "remote").then_some("remote.invalid"),
                        original.id,
                    ),
                )
                .unwrap();
        }
        if scenario == "no-launcher" {
            store(&ui)
                .conn()
                .execute(
                    "UPDATE claim SET launcher = NULL WHERE id = ?1",
                    [original.id],
                )
                .unwrap();
        }
        leave_waiting(&ui, &id, None);
        let mut command = ui.cmd();
        command
            .env("TRK_ACTOR", &original.actor)
            .env("TRK_TEST_UI_FAILURE", scenario);
        let resumed = success(command, &["resume", &id, "--chat-reply", "Continue"]);
        assert_eq!(resumed["actor"], original.actor);
        let issue = ui.e.ok(&["show", &id]);
        assert_eq!(issue["state"], "claimed", "{scenario}");
        assert_eq!(issue["claim"]["actor"], original.actor, "{scenario}");
        assert_eq!(ui.text("messages"), "", "{scenario}");
    }
}

#[test]
fn unmanaged_original_agent_can_report_a_chat_reply_and_finish() {
    let e = Env::new();
    let id = e.create(&["Unmanaged chat decision"]);
    let actor = "agent:omp:unmanaged-chat";
    e.ok(&["claim", &id, "--as", actor]);
    e.ok(&["wait", &id, "--as", actor, "--reason", "Which option?"]);
    let resumed = e.ok(&[
        "resume",
        &id,
        "--as",
        actor,
        "--chat-reply",
        "--message",
        "Use option A.",
    ]);
    assert_eq!(resumed["actor"], actor);
    assert_eq!(resumed["delivered"], false);
    let closed = e.ok(&["close", &id, "--as", actor]);
    assert_eq!(closed["state"], "closed");
}

fn spent_pass_wake(ui: &WaitingUi) -> (String, trk_core::model::Claim) {
    let id = ui.e.create(&["Continue after one successful wake"]);
    let original = original_claim(ui, &id, Some("exact-origin"));
    ui.e.wait_gate(&id, "exit 0", &["--reason", "inspect pending report"]);
    assert_eq!(ui.check(&id, "")["result"], "pass_woken");
    (id, original)
}

#[test]
fn pass_wake_requires_explicit_human_one_shot_continuation() {
    let ui = WaitingUi::new();
    let (id, original) = spent_pass_wake(&ui);
    for chat in [false, true] {
        leave_waiting(&ui, &id, None);
        if chat {
            let mut command = ui.cmd();
            command.env("TRK_ACTOR", &original.actor);
            success(
                command,
                &["resume", &id, "--chat-reply", "Inspect another report"],
            );
        } else {
            let result = success(ui.cmd(), &["resume", &id, "Inspect another report"]);
            assert_eq!(result["allow_pass_wake"], false);
        }
        let before = ui.e.ok(&["show", &id, "--with", "all"]);
        let mut command = ui.cmd();
        command.env("TRK_ACTOR", &original.actor);
        let error = failure(
            command,
            &[
                "wait",
                &id,
                "--gate",
                &ui.e.gate(&id, "exit 0"),
                "--reason",
                "another report",
                "--on-pass",
                "wake",
            ],
            4,
            "invalid_state",
        );
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("--allow-pass-wake")
        );
        assert_eq!(ui.e.ok(&["show", &id, "--with", "all"]), before);
    }
    for _ in 0..2 {
        leave_waiting(&ui, &id, None);
        let resumed = success(
            ui.cmd(),
            &[
                "resume",
                &id,
                "--allow-pass-wake",
                "--message",
                "Authorize exactly one more report",
            ],
        );
        assert_eq!(resumed["actor"], original.actor);
        assert_eq!(resumed["allow_pass_wake"], true);
        let mut command = ui.cmd();
        command.env("TRK_ACTOR", &original.actor);
        success(
            command,
            &[
                "wait",
                &id,
                "--gate",
                &ui.e.gate(&id, "exit 0"),
                "--reason",
                "authorized report",
                "--on-pass",
                "wake",
            ],
        );
        assert_eq!(ui.check(&id, "")["result"], "pass_woken");
        let before = ui.e.ok(&["show", &id, "--with", "all"]);
        let mut command = ui.cmd();
        command.env("TRK_ACTOR", &original.actor);
        failure(
            command,
            &[
                "wait",
                &id,
                "--gate",
                &ui.e.gate(&id, "exit 0"),
                "--reason",
                "unauthorized loop",
                "--on-pass",
                "wake",
            ],
            4,
            "invalid_state",
        );
        assert_eq!(ui.e.ok(&["show", &id, "--with", "all"]), before);
    }
    let events = store(&ui).read(None, |c| c.events(&id)).unwrap();
    let authorized: Vec<_> = events
        .iter()
        .filter(|event| event.payload["pass_wake_authorized"].is_object())
        .collect();
    let consumed: Vec<_> = events
        .iter()
        .filter(|event| event.payload["pass_wake_authorization_consumed"].is_object())
        .collect();
    assert_eq!(authorized.len(), 2);
    assert_eq!(consumed.len(), 2);
    for (authorization, consumption) in authorized.iter().zip(consumed.iter()) {
        assert_eq!(authorization.actor, "human:alice@example.com");
        assert_eq!(
            consumption.payload["pass_wake_authorization_consumed"]["authorization_event"],
            authorization.seq
        );
    }
    assert_eq!(
        store(&ui).read(None, |c| c.issue(&id)).unwrap().wake_count,
        0
    );
}

#[test]
fn pass_wake_authorization_preserves_human_resume_safeguards() {
    let ui = WaitingUi::new();
    let (id, original) = spent_pass_wake(&ui);
    leave_waiting(&ui, &id, None);
    let before = ui.e.ok(&["show", &id, "--with", "all"]);
    let mut command = ui.cmd();
    command.env("TRK_ACTOR", &original.actor);
    failure(
        command,
        &["resume", &id, "--allow-pass-wake", "Let me loop"],
        5,
        "not_permitted",
    );
    let output = ui
        .cmd()
        .args([
            "resume",
            &id,
            "--allow-pass-wake",
            "--chat-reply",
            "Continue",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(output.stdout, [] as [u8; 0]);
    let mut command = ui.cmd();
    command.env("TRK_TEST_UI_FAILURE", "missing");
    failure(
        command,
        &["resume", &id, "--allow-pass-wake", "Continue"],
        4,
        "invalid_state",
    );
    assert_eq!(ui.e.ok(&["show", &id, "--with", "all"]), before);
    assert!(
        !store(&ui)
            .read(None, |c| c.events(&id))
            .unwrap()
            .iter()
            .any(|event| event.payload["pass_wake_authorized"].is_object())
    );
}
