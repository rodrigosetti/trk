use super::*;

fn shared_ui(split: bool) -> Value {
    let mut ui = json!({"spaces": [{
        "id": "project", "name": "My project", "machine": null,
        "tabs": [
            {"id": "issue-tab", "name": "My custom issue tab", "terminals": [
                {"terminal": "term-target", "pane": "pane-target", "sub_agents": []}
            ]},
            {"id": "other-tab", "name": "Other issue", "terminals": [
                {"terminal": "term-target-other", "pane": "pane-other", "sub_agents": []}
            ]},
            {"id": "dashboard-tab", "name": "Dashboard", "terminals": [
                {"terminal": "term-dashboard", "pane": "pane-dashboard", "sub_agents": []}
            ]}
        ]
    }]});
    if split {
        ui["spaces"][0]["tabs"][0]["terminals"]
            .as_array_mut()
            .unwrap()
            .push(json!({"terminal": "term-user", "pane": "pane-user", "sub_agents": []}));
    }
    ui
}

fn install_ui(fixture: &GcEnv, ui: &Value) {
    std::fs::write(
        fixture.e.dir.path().join("herdr-ui"),
        serde_json::to_vec(ui).unwrap(),
    )
    .unwrap();
    let mut after = ui.clone();
    for space in after["spaces"].as_array_mut().unwrap() {
        for tab in space["tabs"].as_array_mut().unwrap().iter_mut() {
            tab["terminals"]
                .as_array_mut()
                .unwrap()
                .retain(|terminal| terminal["terminal"] != "term-target");
        }
        space["tabs"].as_array_mut().unwrap().retain(|tab| {
            tab["id"] != "issue-tab" || !tab["terminals"].as_array().unwrap().is_empty()
        });
    }
    std::fs::write(
        fixture.e.dir.path().join("herdr-ui-after-close"),
        serde_json::to_vec(&after).unwrap(),
    )
    .unwrap();
}

fn shared_closed(fixture: &GcEnv) -> (String, PathBuf) {
    let id = fixture.e.create(&["Shared project issue"]);
    let directory = fixture.herdr_session_claim(&id, "term-target", "project", true, &fixture.host);
    fixture.close_at(&id, "done", "2026-11-20T10:00:00Z");
    (id, directory)
}

fn assert_only_target_pane_closed(fixture: &GcEnv) {
    let calls = fixture.calls("herdr");
    let effects: Vec<_> = calls
        .lines()
        .filter(|line| line.starts_with("do "))
        .collect();
    assert_eq!(effects, ["do pane.close --pane pane-target"], "{calls}");
    assert!(fixture.closed_spaces().is_empty());
}

#[test]
fn gc_shared_pane_keeps_the_project_with_a_user_split_or_another_native_tab() {
    for split in [false, true] {
        let fixture = GcEnv::new();
        let mut ui = shared_ui(split);
        ui["spaces"][0]["tabs"].as_array_mut().unwrap().truncate(1);
        if !split {
            ui["spaces"][0]["tabs"].as_array_mut().unwrap().push(json!({
                "id": "mod-tab", "name": "Project dashboard", "terminals": []
            }));
        }
        install_ui(&fixture, &ui);
        let (id, directory) = shared_closed(&fixture);
        let data = fixture.run(&["gc", &id]);
        gc_status(gc_issue(&data, &id), "session", "removed");
        assert!(!directory.exists());
        assert_only_target_pane_closed(&fixture);
    }
}

#[test]
fn gc_shared_pane_preserves_user_splits_dashboard_and_other_issues() {
    for split in [false, true] {
        for state in ["claimed", "waiting"] {
            let fixture = GcEnv::new();
            install_ui(&fixture, &shared_ui(split));
            let (id, directory) = shared_closed(&fixture);
            let active = fixture.e.create(&["Other issue"]);
            fixture.claim(&active, None, "term-target-other", &fixture.host);
            if state == "waiting" {
                fixture
                    .e
                    .ok(&["wait", &active, "--reason", "human decision"]);
            }
            let mut preview = fixture.cmd();
            preview.env(
                "HC_TERMINAL_ID",
                if split { "term-user" } else { "term-dashboard" },
            );
            let data = gc_success(preview, &["gc", &id, "--dry-run"]);
            gc_status(gc_issue(&data, &id), "session", "removed");
            assert!(!fixture.calls("herdr").contains("do "));
            assert!(directory.join("herdr-session.json").exists());

            let mut command = fixture.cmd();
            command.env(
                "HC_TERMINAL_ID",
                if split { "term-user" } else { "term-dashboard" },
            );
            let data = gc_success(command, &["gc", &id]);
            gc_status(gc_issue(&data, &id), "session", "removed");
            gc_status(gc_issue(&data, &id), "session_dir", "removed");
            assert!(!directory.exists());
            assert_only_target_pane_closed(&fixture);
            assert_eq!(fixture.e.ok(&["show", &active])["state"], state);

            let again = fixture.run(&["gc", &id]);
            gc_status(gc_issue(&again, &id), "session", "absent");
            assert_only_target_pane_closed(&fixture);
        }
    }
}

#[test]
fn gc_shared_pane_protects_exact_current_and_active_or_waiting_terminals() {
    for protection in ["current", "claimed", "waiting"] {
        let fixture = GcEnv::new();
        install_ui(&fixture, &shared_ui(true));
        let (id, directory) = shared_closed(&fixture);
        let active = if protection != "current" {
            let active = fixture.e.create(&["Same terminal, still in use"]);
            fixture.claim(&active, None, "term-target", &fixture.host);
            if protection == "waiting" {
                fixture
                    .e
                    .ok(&["wait", &active, "--reason", "human decision"]);
            }
            Some(active)
        } else {
            None
        };
        let mut command = fixture.cmd();
        if protection == "current" {
            command.env("HC_TERMINAL_ID", "term-target");
        }
        let data = gc_success(command, &["gc", &id]);
        gc_status(gc_issue(&data, &id), "session", "skipped");
        gc_status(gc_issue(&data, &id), "session_dir", "skipped");
        assert!(directory.join("herdr-session.json").exists());
        assert!(!fixture.calls("herdr").contains("do "));

        if let Some(active) = active {
            fixture.close_at(&active, "done", "2026-11-20T11:00:00Z");
        }
        let data = fixture.run(&["gc", &id]);
        gc_status(gc_issue(&data, &id), "session", "removed");
        assert!(!directory.exists());
        assert_only_target_pane_closed(&fixture);
    }
}

#[test]
fn gc_shared_pane_skips_unknown_ownership_and_uncertain_live_locations() {
    for problem in [
        "missing",
        "malformed",
        "wrong-terminal",
        "wrong-space",
        "remote",
        "missing-pane",
        "duplicate-terminal",
        "duplicate-pane",
        "last-pane",
    ] {
        let fixture = GcEnv::new();
        let (id, directory) = shared_closed(&fixture);
        let path = directory.join("herdr-session.json");
        let mut metadata: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let mut ui = shared_ui(false);
        match problem {
            "missing" => std::fs::remove_file(&path).unwrap(),
            "malformed" => std::fs::write(&path, "not JSON").unwrap(),
            "wrong-terminal" => {
                metadata["terminal"] = json!("term-target-other");
                std::fs::write(&path, serde_json::to_vec(&metadata).unwrap()).unwrap();
            }
            "wrong-space" => {
                metadata["space"] = json!("different-project");
                std::fs::write(&path, serde_json::to_vec(&metadata).unwrap()).unwrap();
            }
            "remote" => ui["spaces"][0]["machine"] = json!("remote-machine"),
            "missing-pane" => {
                ui["spaces"][0]["tabs"][0]["terminals"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("pane");
            }
            "duplicate-terminal" => {
                ui["spaces"][0]["tabs"][1]["terminals"][0]["terminal"] = json!("term-target");
            }
            "duplicate-pane" => {
                ui["spaces"][0]["tabs"][1]["terminals"][0]["pane"] = json!("pane-target");
            }
            "last-pane" => ui["spaces"][0]["tabs"].as_array_mut().unwrap().truncate(1),
            _ => unreachable!(),
        }
        install_ui(&fixture, &ui);
        for args in [&["gc", &id, "--dry-run"][..], &["gc", &id][..]] {
            let data = fixture.run(args);
            gc_status(gc_issue(&data, &id), "session", "skipped");
            if problem != "missing" {
                gc_status(gc_issue(&data, &id), "session_dir", "skipped");
                assert!(directory.exists(), "{problem}");
            }
            assert!(!fixture.calls("herdr").contains("do "), "{problem}");
        }
    }
}

#[test]
fn gc_historical_worktreeless_claims_cannot_destroy_project_spaces() {
    for recorded_path in ["none", "primary", "alias"] {
        let fixture = GcEnv::new();
        install_ui(&fixture, &shared_ui(false));
        let id = fixture.e.create(&["Old worktreeless issue"]);
        let alias = fixture.e.dir.path().join("primary-alias");
        std::os::unix::fs::symlink(fixture.e.repo(), &alias).unwrap();
        let primary = fixture.e.repo();
        let path = match recorded_path {
            "primary" => Some(primary.as_path()),
            "alias" => Some(alias.as_path()),
            _ => None,
        };
        fixture.claim(&id, path, "term-target", &fixture.host);
        fixture.close_at(&id, "done", "2026-11-20T10:00:00Z");
        let data = fixture.run(&["gc", &id]);
        gc_status(gc_issue(&data, &id), "session", "skipped");
        assert!(!fixture.calls("herdr").contains("do "));
        assert!(primary.is_dir());
    }
}

#[test]
fn check_gc_shared_pane_preserves_metadata_until_current_terminal_protection_clears() {
    let fixture = GcEnv::new();
    install_ui(&fixture, &shared_ui(true));
    let (id, directory) = shared_closed(&fixture);
    let active = fixture.e.create(&["Active shared issue"]);
    fixture.claim(&active, None, "term-target-other", &fixture.host);
    let mut command = fixture.cmd();
    command
        .env("TRK_NOW", "2026-11-20T12:00:00Z")
        .env("HC_TERMINAL_ID", "term-target");
    let first = super::super::resume::success(command, &["queue", "run"]);
    gc_status(gc_issue(&first["gc"], &id), "session", "skipped");
    assert!(directory.join("herdr-session.json").exists());
    assert!(!fixture.calls("herdr").contains("do "));

    let second = check_gc_at(&fixture, "2026-11-20T12:00:01Z", &["queue", "run"]);
    gc_status(gc_issue(&second["gc"], &id), "session", "removed");
    gc_status(gc_issue(&second["gc"], &id), "session_dir", "removed");
    assert!(!directory.exists());
    assert_only_target_pane_closed(&fixture);
    assert_eq!(fixture.e.ok(&["show", &active])["state"], "claimed");
    let third = check_gc_at(&fixture, "2026-11-20T12:00:02Z", &["queue", "run"]);
    assert!(third.get("gc").is_none(), "{third:#}");
}

#[test]
fn check_closing_shared_waiting_session_marks_only_its_custom_tab_name() {
    for historical in [false, true] {
        for name in [
            "My custom issue tab",
            "[closed] My custom issue tab",
            "My custom issue tab [closed]",
        ] {
            let fixture = GcEnv::new();
            check_gc_config(&fixture, "gc = false");
            // This regression exercises marking, not condition-message delivery.
            fixture
                .e
                .set_config("[\"hc\", \"send\", \"{name}\", \"{text}\"]", "[]");
            let mut ui = shared_ui(true);
            ui["spaces"][0]["tabs"][0]["name"] = json!(name);
            install_ui(&fixture, &ui);
            let id = fixture
                .e
                .create(&["Issue title must not replace my custom name"]);
            if historical {
                fixture.claim(&id, None, "term-target", &fixture.host);
            } else {
                fixture.herdr_session_claim(&id, "term-target", "project", true, &fixture.host);
            }
            let actor = fixture.e.ok(&["show", &id])["claim"]["actor"]
                .as_str()
                .unwrap()
                .to_owned();
            fixture.e.ok(&[
                "--as",
                &actor,
                "wait",
                &id,
                "--condition",
                "exit 0",
                "--reason",
                "testing",
            ]);
            let result = check_gc_at(&fixture, "2026-11-20T12:00:00Z", &["queue", "run"]);
            assert_eq!(result["results"][0]["result"], "passed");
            let calls = fixture.calls("herdr");
            let effects: Vec<_> = calls
                .lines()
                .filter(|line| line.starts_with("do "))
                .collect();
            if name.starts_with("[closed] ") {
                assert!(effects.is_empty(), "{calls}");
            } else {
                assert_eq!(
                    effects,
                    ["do tab.rename --id issue-tab --name [closed] My custom issue tab"],
                    "{calls}"
                );
            }
            assert_eq!(fixture.e.ok(&["show", &id])["state"], "closed");
        }
    }
}
