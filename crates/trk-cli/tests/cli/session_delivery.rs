use super::*;

#[test]
fn send_uses_configured_attempts_with_zero_and_normal_defaults() {
    for (retries, expected) in [(Some(0), 1), (Some(3), 3), (None, 10)] {
        let ui = WaitingUi::new();
        ui.e.configure(|config| {
            config["launcher"]["profiles"]["herdr"]["send"] = toml::Value::try_from([
                "sh",
                "-c",
                "echo attempt >> \"$TRK_TEST_UI/attempts\"; echo refused >&2; exit 9",
            ])
            .unwrap();
            let launcher = config["launcher"].as_table_mut().unwrap();
            if let Some(retries) = retries {
                launcher.insert("send_retries".into(), retries.into());
            } else {
                launcher.remove("send_retries");
            }
        });
        let id = ui.waiting("exit 75", false);
        let out = ui
            .cmd()
            .args(["--json", "send", &id, "hello"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        let response: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(response["error"]["code"], "internal");
        assert!(
            response["error"]["message"]
                .as_str()
                .unwrap()
                .contains("refused")
        );
        assert_eq!(ui.text("attempts").lines().count(), expected, "{retries:?}");
    }
}

#[test]
fn briefing_resume_and_check_delivery_use_configured_attempts() {
    for delivery in ["briefing", "resume", "wake", "notification"] {
        let ui = WaitingUi::new();
        ui.e.configure(|config| {
            config["launcher"]["profiles"]["herdr"]["send"] = toml::Value::try_from([
                "sh",
                "-c",
                "echo attempt >> \"$TRK_TEST_UI/attempts\"; exit 9",
            ])
            .unwrap();
            config["launcher"]["send_retries"] = 2.into();
        });
        if delivery == "briefing" {
            ui.e.configure(|config| {
                let profile = config["launcher"]["profiles"]["herdr"]
                    .as_table_mut()
                    .unwrap();
                profile.remove("driver");
                profile.insert(
                    "start".into(),
                    toml::Value::try_from(["sh", "-c", "exit 0"]).unwrap(),
                );
                config["launcher"]["send_delay"] = 0.into();
                let harness = config["harnesses"]["omp"].as_table_mut().unwrap();
                harness.insert("briefing".into(), "send".into());
                harness.insert("command".into(), "sh".into());
            });
            let id = ui.e.create(&["Briefing delivery"]);
            let result = resume::success(ui.cmd(), &["run", &id, "--harness", "harnesses.omp"]);
            assert_eq!(result["briefing_sent"], false);
        } else {
            let id = if delivery == "notification" {
                let id = ui.landing();
                ui.e.wait_named(&id, "local-merged", &["--reason", "land reviewed work"]);
                id
            } else {
                ui.waiting("exit 1", false)
            };
            if delivery == "resume" {
                let out = ui
                    .cmd()
                    .args(["--json", "resume", &id, "continue"])
                    .output()
                    .unwrap();
                assert_eq!(out.status.code(), Some(1));
                assert_eq!(ui.e.ok(&["show", &id])["state"], "open");
            } else {
                let result = ui.check(&id, "");
                assert_eq!(
                    result["state"],
                    if delivery == "wake" { "open" } else { "closed" }
                );
            }
        }
        assert_eq!(ui.text("attempts").lines().count(), 2, "{delivery}");
    }
}

#[test]
fn waiting_sessions_accept_send_and_attach_and_runs_labels_both_states() {
    let ui = WaitingUi::new();
    let waiting = ui.waiting("exit 75", false);
    let active = ui.e.create(&["Still working"]);
    ui.claim(&active, "new-session", false);

    for args in [
        vec!["send", waiting.as_str(), "keep going"],
        vec!["attach", waiting.as_str()],
    ] {
        let out = ui.cmd().arg("--json").args(&args).output().unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(out.status.success(), "{args:?}: {v:#}");
        assert_eq!(v["data"]["terminal"], "exact-origin");
    }
    assert_eq!(
        ui.text("messages"),
        "exact-origin\n[trk-delivery source=trk-send actor=\"human:alice@example.com\"]\nkeep going\n[/trk-delivery]\n"
    );
    assert_eq!(ui.text("attachments"), "exact-origin\n");

    let runs = resume::success(ui.cmd(), &["sessions"]);
    let rows = runs.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for (id, state) in [(&waiting, "waiting"), (&active, "claimed")] {
        let row = rows.iter().find(|r| r["issue"] == *id).unwrap();
        assert_eq!(row["state"], state);
        assert_eq!(row["session_alive"], true);
        assert_eq!(row["terminal_presence"], true);
        assert_eq!(
            row["claim_authority"],
            if state == "claimed" {
                "claimed"
            } else {
                "none"
            }
        );
    }
    let out = ui
        .cmd()
        .args(["--format", "pretty", "sessions"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let table = String::from_utf8(out.stdout).unwrap();
    assert!(table.lines().next().unwrap().contains("STATE"), "{table}");
    for (id, state) in [(&waiting, "waiting"), (&active, "claimed")] {
        let row = table.lines().find(|line| line.contains(id)).unwrap();
        assert!(row.contains(state), "{table}");
        assert!(row.contains("present"), "{table}");
        assert!(row.contains("unknown"), "{table}");
        assert_eq!(row.contains("historical"), state == "waiting", "{table}");
    }
    let mut expired = ui.cmd();
    expired.env("TRK_NOW", "2026-11-21T10:00:00Z");
    let rows = resume::success(expired, &["sessions"]);
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["issue"] == active)
        .unwrap();
    assert_eq!(row["terminal_presence"], true);
    assert_eq!(row["claim_authority"], "expired");
}

#[test]
fn send_and_attach_refuse_waiting_terminals_after_close_or_reopen() {
    for transition in ["close", "reopen"] {
        let ui = WaitingUi::new();
        let id = ui.waiting("exit 75", false);
        ui.e.ok(&[transition, &id]);

        for args in [
            vec!["send", id.as_str(), "do not deliver"],
            vec!["attach", id.as_str()],
        ] {
            let out = ui.cmd().arg("--json").args(&args).output().unwrap();
            let v: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(out.status.code(), Some(3), "{args:?}: {v:#}");
            assert_eq!(v["error"]["code"], "not_found");
        }
        assert_eq!(ui.text("messages"), "");
        assert_eq!(ui.text("attachments"), "");
        assert!(ui.e.ok(&["sessions"]).as_array().unwrap().is_empty());
    }
}

#[test]
fn send_and_attach_prefer_active_claim_even_without_a_terminal() {
    for terminal in [Some("new-session"), None] {
        let ui = WaitingUi::new();
        let id = ui.waiting("exit 75", false);
        ui.e.ok(&["reopen", &id]);
        if let Some(terminal) = terminal {
            ui.claim(&id, terminal, true);
        } else {
            ui.e.ok(&["claim", &id, "--as", "agent:omp:replacement"]);
        }

        for args in [
            vec!["send", id.as_str(), "replacement only"],
            vec!["attach", id.as_str()],
        ] {
            let out = ui.cmd().arg("--json").args(&args).output().unwrap();
            let v: Value = serde_json::from_slice(&out.stdout).unwrap();
            if let Some(terminal) = terminal {
                assert!(out.status.success(), "{args:?}: {v:#}");
                assert_eq!(v["data"]["terminal"], terminal);
            } else {
                assert_eq!(out.status.code(), Some(3), "{args:?}: {v:#}");
                assert_eq!(v["error"]["code"], "not_found");
            }
        }
        if terminal.is_some() {
            assert_eq!(
                ui.text("messages"),
                "new-session\n[trk-delivery source=trk-send actor=\"human:alice@example.com\"]\nreplacement only\n[/trk-delivery]\n"
            );
            assert_eq!(ui.text("attachments"), "new-session\n");
        } else {
            assert_eq!(ui.text("messages"), "");
            assert_eq!(ui.text("attachments"), "");
        }
    }
}

#[test]
fn reap_skips_waiting_sessions_while_reaping_absent_active_terminals() {
    let ui = WaitingUi::new();
    let waiting = ui.waiting("exit 75", false);
    let dead = ui.e.create(&["Ended active session"]);
    ui.claim(&dead, "dead-session", false);
    let alive = ui.e.create(&["Live active session"]);
    ui.claim(&alive, "new-session", false);
    let before = ui.e.ok(&["show", &waiting, "--with", "all"]);

    let reaped = resume::success(ui.cmd(), &["reap"]);
    assert_eq!(reaped.as_array().unwrap().len(), 1);
    assert_eq!(reaped[0]["issue"], dead);
    assert_eq!(ui.e.ok(&["show", &dead])["state"], "open");
    assert_eq!(ui.e.ok(&["show", &alive])["state"], "claimed");
    assert_eq!(ui.e.ok(&["show", &waiting, "--with", "all"]), before);
    assert!(
        resume::success(ui.cmd(), &["reap"])
            .as_array()
            .unwrap()
            .is_empty()
    );
    let runs = ui.e.ok(&["sessions"]);
    assert_eq!(runs.as_array().unwrap().len(), 2);
    assert!(
        runs.as_array()
            .unwrap()
            .iter()
            .any(|row| row["issue"] == waiting && row["state"] == "waiting")
    );
}

#[test]
fn recorded_launcher_presence_controls_wakes_and_reap() {
    for (mode, live) in [
        ("herdr-live", Some(true)),
        ("herdr-gone", Some(false)),
        ("herdr-unavailable", None),
        ("template-live", Some(true)),
        ("template-gone", Some(false)),
        ("template-error", Some(false)),
        ("template-missing", None),
        ("template-empty", None),
        ("template-unavailable", None),
        ("unknown-host", None),
        ("remote-host", None),
        ("blank-terminal", None),
        ("redirected-terminal", Some(true)),
    ] {
        let ui = WaitingUi::new();
        if mode.starts_with("template-") {
            ui.e.configure(|config| {
                config["launcher"]["profiles"]["herdr"]
                    .as_table_mut()
                    .unwrap()
                    .remove("driver");
            });
            let template = match mode {
                "template-live" => {
                    r#"["sh", "-c", "case \"$1\" in exact-origin|new-session) exit 0;; *) exit 1;; esac", "probe", "{name}"]"#
                }
                "template-gone" => r#"["sh", "-c", "exit 1"]"#,
                "template-error" => r#"["sh", "-c", "exit 2"]"#,
                "template-empty" => "[]",
                "template-unavailable" => r#"["missing-terminal-probe"]"#,
                _ => "",
            };
            if !template.is_empty() {
                ui.e.configure(|config| {
                    let probe: toml::Table =
                        toml::from_str(&format!("exists = {template}")).unwrap();
                    config["launcher"]["profiles"]["herdr"]
                        .as_table_mut()
                        .unwrap()
                        .insert("exists".into(), probe["exists"].clone());
                });
            }
        }
        let waiting = ui.waiting("echo dormant failure evidence; exit 1", false);
        let active = ui.e.create(&["Dormant working session"]);
        ui.claim(&active, "new-session", false);
        let mut dashboard = ui.cmd();
        dashboard.env(
            "TRK_TEST_UI_FAILURE",
            match mode {
                "herdr-gone" => "missing",
                "herdr-unavailable" => "unavailable",
                _ => "",
            },
        );
        if matches!(
            mode,
            "unknown-host" | "remote-host" | "blank-terminal" | "redirected-terminal"
        ) {
            let store = trk_core::Store::open(
                &ui.e.trk_dir().join("trk.db"),
                trk_core::StoreOpts::default(),
            )
            .unwrap();
            if mode == "redirected-terminal" {
                // Another live local terminal cannot inherit the accepted wake.
                store
                    .conn()
                    .execute(
                        "UPDATE claim SET terminal = 'new-session' WHERE issue_id = ?1",
                        [&waiting],
                    )
                    .unwrap();
            } else if mode == "blank-terminal" {
                store
                    .conn()
                    .execute("UPDATE claim SET terminal = ' '", [])
                    .unwrap();
            } else {
                store
                    .conn()
                    .execute(
                        "UPDATE claim SET host = ?1",
                        [(mode == "remote-host").then_some("remote.invalid")],
                    )
                    .unwrap();
            }
        }
        let snapshot = resume::success(dashboard, &["dashboard"]);
        let session = snapshot["issues"]
            .as_array()
            .unwrap()
            .iter()
            .find(|issue| issue["id"] == active)
            .unwrap();
        assert_eq!(
            session["session"]["alive"],
            json!(live),
            "{mode}: {session}"
        );
        let mut sessions = ui.cmd();
        sessions
            .env(
                "TRK_TEST_UI_FAILURE",
                match mode {
                    "herdr-gone" => "missing",
                    "herdr-unavailable" => "unavailable",
                    _ => "",
                },
            )
            .args(["--format", "pretty", "sessions"]);
        let output = sessions.output().unwrap();
        assert!(output.status.success(), "{mode}: {output:?}");
        let table = String::from_utf8(output.stdout).unwrap();
        let row = table.lines().find(|line| line.contains(&active)).unwrap();
        let presence = match live {
            Some(true) => "present",
            Some(false) => "absent",
            None => "unknown",
        };
        assert!(
            row.split_whitespace().any(|word| word == presence),
            "{mode}: {table}"
        );
        assert!(
            !row.contains("restored") && !row.contains("disconnected"),
            "{mode}: {table}"
        );
        assert_eq!(
            session["group"],
            if live == Some(false) {
                "attention"
            } else {
                "running"
            },
            "{mode}: {session}"
        );
        let failure = match mode {
            "herdr-gone" => "missing",
            "herdr-unavailable" => "unavailable",
            _ => "",
        };
        let result = ui.check(&waiting, failure);
        let woken = live == Some(true) && mode != "redirected-terminal";
        assert_eq!(
            result["result"],
            if woken { "woken" } else { "failed" },
            "{mode}: {result}"
        );
        let expected = match mode {
            "unknown-host" => Some("unknown_host"),
            "remote-host" => Some("nonlocal_host"),
            "blank-terminal" => Some("missing_terminal"),
            "redirected-terminal" => Some("stale"),
            _ => None,
        };
        if let Some(status) = expected {
            assert_eq!(result["wake"]["status"], status, "{mode}: {result}");
        }
        let issue = ui.e.ok(&["show", &waiting, "--with", "notes,claims"]);
        if woken {
            assert_eq!(issue["state"], "claimed", "{mode}: {issue}");
            let claims = issue["claims"].as_array().unwrap();
            assert_eq!(claims[0]["actor"], claims[1]["actor"]);
            assert!(
                ui.text("messages").contains("dormant failure evidence"),
                "{mode}"
            );
        } else {
            assert_eq!(issue["state"], "open", "{mode}: {issue}");
            assert_eq!(issue["claim"], Value::Null);
            assert!(
                issue["notes"].as_array().unwrap().iter().any(|note| {
                    note["body"]
                        .as_str()
                        .unwrap()
                        .contains("dormant failure evidence")
                }),
                "{mode}: {issue}"
            );
            assert_eq!(ui.text("messages"), "", "{mode}");
        }
        let mut reap = ui.cmd();
        reap.env("TRK_TEST_UI_FAILURE", failure);
        let reaped = resume::success(reap, &["reap"]);
        if live == Some(false) {
            assert_eq!(reaped[0]["issue"], active, "{mode}: {reaped}");
            assert_eq!(ui.e.ok(&["show", &active])["state"], "open");
        } else {
            assert_eq!(reaped, json!([]), "{mode}: {reaped}");
            assert_eq!(ui.e.ok(&["show", &active])["state"], "claimed");
        }
    }
}
