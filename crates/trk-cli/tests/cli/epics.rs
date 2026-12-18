use super::*;

#[test]
fn epic_briefings_show_assigned_epic_and_preserve_empty_projects() {
    let e = Env::new();
    let unassigned = e.create(&["Unassigned issue"]);
    let baseline = e.ok(&[
        "agent",
        "preview",
        "std.agents.implementer",
        "--issue",
        &unassigned,
    ]);
    for (name, description) in [
        ("alpha", "Session safety\nand recovery"),
        ("zebra", "Reliable launches"),
        ("retired", "Old work"),
    ] {
        e.ok(&["epic", "create", name, "-d", description]);
    }
    e.ok(&["epic", "archive", "retired"]);
    let assigned = e.create(&["Assigned issue", "--epic", "alpha"]);
    let preview = e.ok(&[
        "agent",
        "preview",
        "std.agents.implementer",
        "--issue",
        &assigned,
    ]);
    let briefing = preview["briefing"].as_str().unwrap();
    assert!(briefing.contains("Epic: `alpha`"), "{briefing}");
    assert!(
        briefing.contains("- alpha: Session safety and recovery"),
        "{briefing}"
    );
    assert!(!briefing.contains("Reliable launches"), "{briefing}");
    assert!(
        briefing.contains("1 other active epics omitted"),
        "{briefing}"
    );
    assert!(
        briefing.contains("trk epic list --all --json"),
        "{briefing}"
    );
    let catalog = e.ok(&["epic", "list", "--all"]);
    assert_eq!(catalog.as_array().unwrap().len(), 3);
    assert!(
        catalog
            .as_array()
            .unwrap()
            .iter()
            .any(|epic| epic["description"] == "Reliable launches")
    );
    assert!(!briefing.contains("retired"), "{briefing}");
    let spec = e.ok(&[
        "run",
        &assigned,
        "--harness",
        "harnesses.omp",
        "--dry-run",
        "--full",
    ]);
    let launched = spec["briefing"].as_str().unwrap();
    assert!(launched.contains("Epic: `alpha`"), "{launched}");
    assert!(
        launched.contains("- alpha: Session safety and recovery"),
        "{launched}"
    );
    e.ok(&["epic", "archive", "alpha"]);
    e.ok(&["epic", "archive", "zebra"]);
    let archived = e.ok(&[
        "agent",
        "preview",
        "std.agents.implementer",
        "--issue",
        &assigned,
    ]);
    let briefing = archived["briefing"].as_str().unwrap();
    assert!(briefing.contains("Epic: `alpha`"), "{briefing}");
    assert!(!briefing.contains("- alpha:"), "{briefing}");
    assert!(!briefing.contains("- zebra:"), "{briefing}");
    let empty = e.ok(&[
        "agent",
        "preview",
        "std.agents.implementer",
        "--issue",
        &unassigned,
    ]);
    assert_eq!(empty["briefing"], baseline["briefing"]);
}

#[test]
fn epic_commands_assign_clear_cascade_archive_and_log() {
    let e = Env::new();
    assert_eq!(e.ok(&["epic", "list"]), json!([]));
    let created = e.ok(&["epic", "create", "reliability", "-d", "Reliable sessions"]);
    assert_eq!(created["name"], "reliability");
    assert_eq!(created["description"], "Reliable sessions");
    assert_eq!(created["created_by"], "human:alice@example.com");
    assert_eq!(created["archived_at"], Value::Null);
    let a = e.create(&["First member", "--epic", "reliability"]);
    let b = e.create(&["Second member"]);
    assert_eq!(e.ok(&["show", &a])["epic"], "reliability");
    assert_eq!(e.ok(&["show", &b])["epic"], Value::Null);
    assert_eq!(
        e.ok(&["edit", &b, "--epic", "reliability"])["epic"],
        "reliability"
    );
    e.ok(&["close", &b]);
    assert_eq!(e.ok(&["epic", "list"])[0]["issue_count"], 2);
    let pretty = e
        .cmd()
        .args(["--format", "pretty", "--no-color", "epic", "list"])
        .output()
        .unwrap();
    assert!(pretty.status.success());
    let pretty = String::from_utf8(pretty.stdout).unwrap();
    assert!(
        pretty.contains("Reliable sessions") && pretty.contains("ISSUES"),
        "{pretty}"
    );

    e.ok(&["epic", "rename", "reliability", "session-safety"]);
    assert_eq!(e.ok(&["show", &a])["epic"], "session-safety");
    assert_eq!(e.ok(&["show", &b])["epic"], "session-safety");
    let pretty = e
        .cmd()
        .args(["--format", "pretty", "--no-color", "show", &a])
        .output()
        .unwrap();
    assert!(pretty.status.success());
    let pretty = String::from_utf8(pretty.stdout).unwrap();
    assert!(pretty.contains("epic session-safety"), "{pretty}");
    e.ok(&["epic", "archive", "session-safety"]);
    assert_eq!(e.ok(&["epic", "list"]), json!([]));
    let all = e.ok(&["epic", "list", "--all"]);
    assert_eq!(all[0]["name"], "session-safety");
    assert_eq!(all[0]["issue_count"], 2);
    assert!(all[0]["archived_at"].is_string());
    assert_eq!(
        e.ok(&["edit", &a, "-t", "Retitled"])["epic"],
        "session-safety"
    );
    assert_eq!(e.ok(&["edit", &a, "--clear-epic"])["epic"], Value::Null);
    assert_eq!(e.ok(&["epic", "list", "--all"])[0]["issue_count"], 1);

    let events = e.ok(&["log"]);
    let epic_events: Vec<_> = events
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["op"].as_str().unwrap().starts_with("epic_"))
        .collect();
    assert_eq!(
        epic_events
            .iter()
            .map(|v| v["op"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["epic_create", "epic_rename", "epic_archive"]
    );
    assert!(epic_events.iter().all(|v| v["issue_id"].is_null()));
    assert_eq!(
        epic_events[1]["payload"],
        json!({"from": "reliability", "to": "session-safety"})
    );
    let membership: Vec<_> = e
        .ok(&["log", &a])
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["payload"]["changes"].get("epic").cloned())
        .collect();
    assert_eq!(
        membership,
        [
            json!({"from": null, "to": "reliability"}),
            json!({"from": "session-safety", "to": null})
        ]
    );
    let pretty = e
        .cmd()
        .args(["--format", "pretty", "--no-color", "log"])
        .output()
        .unwrap();
    assert!(pretty.status.success());
    let pretty = String::from_utf8(pretty.stdout).unwrap();
    assert!(pretty.contains("created epic reliability"), "{pretty}");
    assert!(
        pretty.contains("renamed epic reliability → session-safety"),
        "{pretty}"
    );
    assert!(pretty.contains("archived epic session-safety"), "{pretty}");
}

#[test]
fn epic_edit_replaces_only_description_and_rejects_unknown_names() {
    let e = Env::new();
    e.ok(&["epic", "create", "alpha", "-d", "Original description"]);
    e.ok(&["epic", "create", "zebra", "-d", "Leave this alone"]);
    let active = e.create(&["Active member", "--epic", "alpha"]);
    let closed = e.create(&["Closed member", "--epic", "alpha"]);
    e.ok(&["close", &closed]);
    let other = e.create(&["Other epic member", "--epic", "zebra"]);
    let unassigned = e.create(&["No epic"]);
    let members = e.ok(&["show", &active, &closed, &other, &unassigned]);
    let mut expected = e.ok(&["epic", "list"]);
    expected[0]["description"] = json!("Replacement\nwith details");

    let edited = e.ok(&["epic", "edit", "alpha", "-d", "Replacement\nwith details"]);
    assert_eq!(edited, expected[0]);
    assert_eq!(e.ok(&["epic", "list"]), expected);
    assert_eq!(
        e.ok(&["show", &active, &closed, &other, &unassigned]),
        members
    );

    expected[0]["description"] = json!("");
    assert_eq!(
        e.ok(&["epic", "edit", "alpha", "--description", ""]),
        expected[0]
    );
    assert_eq!(e.ok(&["epic", "list"]), expected);
    let events = e.ok(&["log"]);
    let edit = events.as_array().unwrap().last().unwrap();
    assert_eq!(edit["op"], "set");
    assert_eq!(edit["issue_id"], Value::Null);
    assert_eq!(
        edit["payload"],
        json!({
            "epic": "alpha",
            "changes": {"description": {"from": "Replacement\nwith details", "to": ""}}
        })
    );
    let pretty = e
        .cmd()
        .args(["--format", "pretty", "--no-color", "log"])
        .output()
        .unwrap();
    assert!(pretty.status.success());
    assert!(
        String::from_utf8(pretty.stdout)
            .unwrap()
            .contains("edited epic alpha description")
    );
    e.ok(&["epic", "edit", "alpha", "-d", ""]);
    assert_eq!(e.ok(&["log"]), events);

    let error = e.err(
        &["epic", "edit", "missing", "-d", "Must not create"],
        4,
        "invalid_field",
    );
    assert!(error["message"].as_str().unwrap().contains("missing"));
    assert_eq!(e.ok(&["epic", "list", "--all"]), expected);
    assert_eq!(e.ok(&["log"]), events);
}

#[test]
fn epic_edit_reads_file_and_stdin_and_preserves_archival() {
    let e = Env::new();
    e.ok(&["epic", "create", "retired", "-d", "Original"]);
    let member = e.create(&["Existing member", "--epic", "retired"]);
    let mut expected = e.ok(&["epic", "archive", "retired"]);
    let path = e.repo().join("description.txt");
    std::fs::write(&path, "File description\n").unwrap();
    let input = format!("@{}", path.display());
    expected["description"] = json!("File description");
    assert_eq!(e.ok(&["epic", "edit", "retired", "-d", &input]), expected);
    let output = e
        .cmd()
        .args(["--json", "epic", "edit", "retired", "--description", "@-"])
        .write_stdin("Stdin description\n")
        .output()
        .unwrap();
    assert!(output.status.success());
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    expected["description"] = json!("Stdin description");
    assert_eq!(response["data"], expected);
    assert_eq!(e.ok(&["epic", "list"]), json!([]));
    assert_eq!(e.ok(&["epic", "list", "--all"]), json!([expected]));
    assert_eq!(e.ok(&["show", &member])["epic"], "retired");

    let output = e
        .cmd()
        .args(["--json", "epic", "edit", "retired"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(output.stdout, [] as [u8; 0]);
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("--description")
    );
}

#[test]
fn epic_assignment_errors_list_only_active_choices_and_never_create() {
    let e = Env::new();
    let error = e.err(
        &[
            "create",
            "--repo",
            ".",
            "No implicit epic",
            "--epic",
            "unknown",
        ],
        4,
        "invalid_field",
    );
    assert_eq!(error["allowed"], json!([]));
    assert_eq!(e.ok(&["epic", "list", "--all"]), json!([]));
    for name in ["zebra", "archived", "alpha"] {
        e.ok(&["epic", "create", name]);
    }
    e.ok(&["epic", "archive", "archived"]);
    let id = e.create(&["Unassigned"]);
    for invalid in ["unknown", "archived"] {
        let error = e.err(
            &["create", "--repo", ".", "Rejected", "--epic", invalid],
            4,
            "invalid_field",
        );
        assert_eq!(error["allowed"], json!(["alpha", "zebra"]));
        assert!(error["hint"].as_str().unwrap().contains("omit"));
        let error = e.err(&["edit", &id, "--epic", invalid], 4, "invalid_field");
        assert_eq!(error["allowed"], json!(["alpha", "zebra"]));
    }
    assert_eq!(e.ok(&["show", &id])["epic"], Value::Null);
    assert_eq!(e.ok(&["list"])[0]["id"], id);
    assert_eq!(e.ok(&["list"]).as_array().unwrap().len(), 1);
    e.ok(&[
        "epic",
        "create",
        "agent-curated",
        "--as",
        "agent:omp:epic-curator",
    ]);
    assert_eq!(
        e.ok(&["epic", "list"])[0]["created_by"],
        "agent:omp:epic-curator"
    );
}

#[test]
fn list_and_ready_filter_epics_including_unassigned_and_archived() {
    let e = Env::new();
    for name in ["auth-rework", "billing", "none", "null"] {
        e.ok(&["epic", "create", name]);
    }
    let auth = e.create(&["Auth", "--epic", "auth-rework"]);
    let billing = e.create(&["Billing", "--epic", "billing"]);
    let none = e.create(&["Literal none", "--epic", "none"]);
    let null = e.create(&["Literal null", "--epic", "null"]);
    let unassigned = e.create(&["Unassigned"]);
    e.ok(&["epic", "archive", "auth-rework"]);
    let ids = |rows: Value| {
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    for command in ["list", "ready"] {
        for (query, expected) in [
            ("epic=auth-rework", vec![auth.clone()]),
            ("epic=auth-*", vec![auth.clone()]),
            ("epic~billing", vec![billing.clone()]),
            ("epic=\"\"", vec![unassigned.clone()]),
            ("epic=none", vec![none.clone()]),
            ("epic=null", vec![null.clone()]),
            (
                "epic in (auth-rework,\"\")",
                vec![auth.clone(), unassigned.clone()],
            ),
            (
                "epic!=\"\"",
                vec![auth.clone(), billing.clone(), none.clone(), null.clone()],
            ),
            (
                "NOT epic=\"\"",
                vec![auth.clone(), billing.clone(), none.clone(), null.clone()],
            ),
        ] {
            let mut actual = ids(e.ok(&[command, query]));
            let mut expected = expected;
            actual.sort();
            expected.sort();
            assert_eq!(actual, expected, "{command} {query}");
        }
        let rows = e.ok(&[command, "--sort", "id"]);
        let rows = rows.as_array().unwrap();
        for (id, epic) in [(&auth, json!("auth-rework")), (&unassigned, Value::Null)] {
            let row = rows.iter().find(|row| row["id"] == *id).unwrap();
            assert_eq!(row.get("epic"), Some(&epic));
        }
        assert_eq!(
            e.ok(&[command, "epic=auth-rework", "--fields", "id,epic"]),
            json!([{"id": auth, "epic": "auth-rework"}])
        );
    }
}

#[test]
fn list_and_ready_sort_epics_with_unassigned_last_in_both_directions() {
    let e = Env::new();
    e.ok(&["epic", "create", "auth-rework"]);
    e.ok(&["epic", "create", "billing"]);
    let auth_p1 = e.create(&["Auth P1", "--epic", "auth-rework", "-p", "P1"]);
    let auth_p2 = e.create(&["Auth P2", "--epic", "auth-rework", "-p", "P2"]);
    let billing = e.create(&["Billing", "--epic", "billing", "-p", "P3"]);
    let unassigned = e.create(&["Unassigned", "-p", "P0"]);
    let mut auth_ids = vec![auth_p1.clone(), auth_p2.clone()];
    auth_ids.sort();
    let ids = |rows: Value| {
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    for command in ["list", "ready"] {
        let mut ascending = auth_ids.clone();
        ascending.extend([billing.clone(), unassigned.clone()]);
        assert_eq!(ids(e.ok(&[command, "--sort", "epic"])), ascending);
        let mut descending = vec![billing.clone()];
        descending.extend(auth_ids.clone());
        descending.push(unassigned.clone());
        assert_eq!(ids(e.ok(&[command, "--sort", "-epic"])), descending);
        assert_eq!(
            ids(e.ok(&[command, "--sort", "epic,-priority"])),
            vec![
                auth_p2.clone(),
                auth_p1.clone(),
                billing.clone(),
                unassigned.clone()
            ]
        );
    }
}

#[test]
fn bounded_handoff_lookup_retrieves_omitted_notes_without_changing_storage() {
    let e = Env::new();
    let id = e.create(&["Handoff history"]);
    let long = format!("{}omitted tail", "界🙂".repeat(1000));
    for body in [
        "oldest omitted",
        "second omitted",
        "recent first",
        "recent second",
        long.as_str(),
    ] {
        e.ok(&["note", &id, body]);
    }
    let before = e.ok(&["show", &id, "--with", "notes"]);
    let preview = e.ok(&["agent", "preview", "std.agents.implementer", "--issue", &id]);
    let briefing = preview["briefing"].as_str().unwrap();
    assert!(briefing.contains("2 older notes omitted"), "{briefing}");
    assert!(!briefing.contains("oldest omitted"), "{briefing}");
    assert!(!briefing.contains("omitted tail"), "{briefing}");
    assert!(briefing.find("recent first").unwrap() < briefing.find("recent second").unwrap());
    assert!(briefing.contains(&format!("trk show {id} --with notes --json")));
    let retrieved = e.ok(&["show", &id, "--with", "notes"]);
    assert_eq!(retrieved, before);
    assert_eq!(retrieved["notes"][0]["body"], "oldest omitted");
    assert_eq!(retrieved["notes"][4]["body"], long);
}
