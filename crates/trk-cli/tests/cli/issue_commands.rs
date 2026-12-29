use super::*;

#[test]
fn close_output() {
    let e = Env::new();
    for (flags, reason) in [(&[][..], "done"), (&["--abandoned"][..], "abandoned")] {
        let id = e.create(&["Close this issue"]);
        e.cmd()
            .args([
                "--format",
                "pretty",
                "close",
                &id,
                "-m",
                "Private close details",
            ])
            .args(flags)
            .assert()
            .success()
            .stdout(format!("Closed #{id} — Close this issue ({reason}).\n"))
            .stderr("");
        let rejected = e
            .cmd()
            .args(["--format", "pretty", "close", &id])
            .assert()
            .failure()
            .stdout("");
        let stderr = String::from_utf8_lossy(&rejected.get_output().stderr);
        assert!(stderr.contains("already closed"), "{stderr}");
        assert!(!stderr.contains("Private close details"), "{stderr}");
    }

    let id = e.create(&["JSON close"]);
    e.cmd()
        .args(["--format", "pretty", "close", &id, "--dry-run"])
        .assert()
        .success()
        .stdout(format!("Would close #{id} — JSON close (done).\n"))
        .stderr("");
    assert_eq!(e.ok(&["show", &id])["state"], "open");
    let closed = e.ok(&["close", &id, "-m", "Verified"]);
    assert_eq!(closed["id"], id);
    assert_eq!(closed["title"], "JSON close");
    assert_eq!(closed["state"], "closed");
    assert_eq!(closed["close_reason"], "done");
    let error = e.err(&["close", &id], 4, "invalid_state");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("already closed"), "{message}");
}

#[test]
fn issue_agent_flags_are_rejected() {
    let e = Env::new();
    let id = e.create(&["Type-only issue"]);
    for args in [
        vec!["create", "Old flag", "--agent", "implementer"],
        vec!["edit", &id, "--agent", "implementer"],
    ] {
        let out = e.cmd().args(&args).output().unwrap();
        assert!(!out.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("--agent"),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn deps_and_explicit_ids() {
    let e = Env::new();
    let a = e.create(&["A", "--id", "00aaa"]);
    assert_eq!(a, "00aaa");
    let b = e.create(&["B"]);
    let c = e.create(&["C", "--blocks", &a]);
    e.err(&["dep", "add", "aaa", "--blocks", &b], 3, "not_found");
    assert_eq!(e.ok(&["dep", "add", &a, "--blocks", &b])["added"], true);
    assert_eq!(e.ok(&["dep", "add", &a, "--blocks", &b])["added"], false);
    e.err(&["dep", "add", &b, "--blocks", &c], 4, "cycle");
    assert_eq!(
        e.ok(&["list", &format!("blocked-by={a}")])[0]["id"],
        json!(b)
    );
    assert_eq!(e.ok(&["list", "blocked"]).as_array().unwrap().len(), 2);
    e.ok(&["dep", "remove", &a, "--blocks", &b]);
    e.err(&["dep", "remove", &a, "--blocks", &b], 3, "not_found");
    let prefixed = e.create(&["Prefixed", "--id", "api-00aaa", "--blocked-by", &a]);
    assert_eq!(prefixed, "api-00aaa");
    assert_eq!(
        e.ok(&["show", "api-00aaa"])["deps"]["blocked_by"][0]["id"],
        a
    );
    for invalid in [
        "other-1",
        "00AAA",
        "00ali",
        "0aaa",
        "Api-00aaa",
        "a-b-00aaa",
        "-00aaa",
        "abcdefghijklm-00aaa",
        "api-00ali",
    ] {
        e.err(
            &["create", "--repo", ".", "X", &format!("--id={invalid}")],
            2,
            "bad_args",
        );
    }
    e.err(
        &["create", "--repo", ".", "X", "--id", "00aaa"],
        2,
        "bad_args",
    );
}

#[test]
fn link_and_unlink_show_on_the_issue_and_the_dashboard_snapshot() {
    let e = Env::new();
    let id = e.create(&["Ship it"]);
    let pr = "https://example.com/org/repo/pull/12";
    let linked = e.ok(&["link", &id, pr, "-l", "PR #12"]);
    assert_eq!(linked["changed"], true);
    assert_eq!(e.ok(&["link", &id, pr, "-l", "PR #12"])["changed"], false);
    assert_eq!(
        e.ok(&["show", &id])["links"],
        json!([{"url": pr, "label": "PR #12"}])
    );
    let dash = e.ok(&["dashboard"]);
    assert_eq!(dash["issues"][0]["links"][0]["label"], "PR #12");
    e.err(&["link", &id, "not a url"], 4, "invalid_field");

    assert_eq!(e.ok(&["unlink", &id, pr])["links"], json!([]));
    assert!(e.ok(&["show", &id]).get("links").is_none());
    e.err(&["unlink", &id, pr], 3, "not_found");
}

#[test]
fn errors_and_exit_codes() {
    let e = Env::new();
    let id = e.create(&["Thing"]);
    e.err(&["show", "nope-zzz"], 3, "not_found");
    e.err(&["list", "bogus"], 2, "bad_query");
    e.err(&["list", "agent=implementer"], 2, "bad_query");
    e.err(
        &["create", "--repo", ".", "X", "-p", "P7"],
        4,
        "invalid_field",
    );
    e.err(
        &["create", "--repo", ".", "X", "--type", ""],
        4,
        "invalid_field",
    );
    e.err(&["edit", &id, "--type", ""], 4, "invalid_field");
    let out = e
        .cmd()
        .args(["close", &id, "--reason", "merged"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--reason"));
    e.err(&["release", &id], 4, "invalid_state");
    e.err(&["reopen", &id], 4, "invalid_state");
    for flag in ["--condition", "-c"] {
        let output = e
            .cmd()
            .args(["--json", "wait", &id, flag, "true", "--reason", "removed"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(output.stdout, [] as [u8; 0]);
        assert!(String::from_utf8_lossy(&output.stderr).contains(flag));
    }
    e.ok(&["claim", &id, "--as", "agent:omp:s1"]);
    let err = e.err(&["claim", &id], 5, "claimed_by_other");
    assert_eq!(err["claimant"], "agent:omp:s1");
    let err = e.err(&["close", &id], 5, "not_claimant");
    assert!(!err["hint"].as_str().unwrap().contains("trk release"));
    e.err(&["release", &id[..4]], 3, "not_found");
    let err = e.err(&["release", &id], 5, "not_claimant");
    assert_eq!(err["issue"], id);
    assert_eq!(err["claimant"], "agent:omp:s1");
    assert!(
        err["hint"]
            .as_str()
            .unwrap()
            .contains(&format!("trk release {id} --force"))
    );
    let err = e.err(
        &["release", &id, "--force", "--as", "agent:omp:s2"],
        5,
        "not_permitted",
    );
    assert!(err.get("hint").is_none());
    assert_eq!(e.ok(&["show", &id])["claim"]["actor"], "agent:omp:s1");
    e.ok(&["release", &id, "--force"]);
    assert_eq!(e.ok(&["show", &id])["state"], "open");
    let log = e.ok(&["log", &id]);
    let release = log
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["op"] == "release")
        .unwrap();
    assert_eq!(release["payload"]["forced"], true);
    e.ok(&["claim", &id, "--as", "agent:omp:s1"]);
    e.ok(&["note", &id, "x", "--as", "agent:omp:s2"]);
    let created = e.ok(&[
        "create",
        "--repo",
        ".",
        "Independent",
        "--as",
        "agent:omp:s1",
    ]);
    assert_eq!(created["created_by"], "agent:omp:s1");
    // --force is recorded.
    e.ok(&["close", &id, "--force"]);
    let log = e.ok(&["log", &id]);
    let close = log
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["op"] == "close")
        .unwrap();
    assert_eq!(close["payload"]["forced"], true);
    // --dry-run changes nothing.
    let other = e.create(&["Other"]);
    assert_eq!(e.ok(&["close", &other, "--dry-run"])["state"], "closed");
    assert_eq!(e.ok(&["show", &other])["state"], "open");
    // A shared start and a unique start are both rejected; full IDs remain exact.
    for id in ["00ab1", "00ab2", "00ac123", "00ac1"] {
        e.create(&["Exact ID", "--id", id]);
        assert_eq!(e.ok(&["show", id])["id"], id);
    }
    for reference in [
        "00ab",
        "00ac",
        "00AB1",
        " 00ab1",
        "00ab1 ",
        "ab1",
        "00a%",
        "#00ab1",
        "project-00ab1",
    ] {
        e.err(&["show", reference], 3, "not_found");
    }
    for reference in [".:00ab1", "other:00ab1"] {
        let error = e.err(&["show", reference], 2, "bad_args");
        assert_eq!(error["reference"], reference);
        assert!(error["hint"].as_str().unwrap().contains("import lookup"));
    }
    // Without --json on a non-TTY the output is still JSON.
    let out = e.cmd().args(["show", "nope-zzz"]).output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], false);
}

#[test]
fn unmanaged_agents_collaborate_across_issues_without_actor_substitution() {
    let e = Env::new();
    let actor = "agent:omp:unmanaged";
    let assigned = e.create(&["Assigned responsibility"]);
    e.ok(&["claim", &assigned, "--as", actor]);
    let created = e.ok(&["create", "--repo", ".", "Independent issue", "--as", actor]);
    let independent = created["id"].as_str().unwrap();
    assert_eq!(created["created_by"], actor);
    let target = e.create(&["Collaborator's issue"]);
    e.ok(&["claim", &target, "--as", "agent:omp:collaborator"]);
    e.ok(&[
        "edit",
        &target,
        "--title",
        "Updated together",
        "--as",
        actor,
    ]);
    e.ok(&["note", &target, "Cross-issue finding", "--as", actor]);
    let url = "https://example.com/pull/7";
    e.ok(&["link", &target, url, "--as", actor]);
    e.ok(&[
        "dep",
        "add",
        independent,
        "--blocks",
        &target,
        "--as",
        actor,
    ]);
    e.ok(&[
        "dep",
        "remove",
        independent,
        "--blocks",
        &target,
        "--as",
        actor,
    ]);
    e.ok(&["unlink", &target, url, "--as", actor]);
    let log = e.ok(&["log", &target]);
    for op in ["set", "note", "dep_add", "dep_rm"] {
        let event = log
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["op"] == op)
            .unwrap();
        assert_eq!(event["actor"], actor, "{event:#}");
    }
    assert_eq!(
        e.ok(&["show", &target])["claim"]["actor"],
        "agent:omp:collaborator"
    );
    e.err(&["close", &target, "--as", actor], 5, "not_permitted");
    // Another owned claim supports ordinary lifecycle operations without launch
    // infrastructure; the assigned issue is not a permission boundary.
    e.ok(&["claim", independent, "--as", actor]);
    e.ok(&["renew", independent, "--as", actor]);
    e.ok(&["release", independent, "--as", actor]);
    e.ok(&["claim", independent, "--as", actor]);
    e.ok(&["close", independent, "--as", actor]);
    e.ok(&["reopen", independent, "--as", actor]);
    e.ok(&["claim", independent, "--as", actor]);
    e.ok(&["close", independent, "--as", actor]);
    assert_eq!(e.ok(&["show", &assigned])["claim"]["actor"], actor);
}

#[test]
fn difficulty_create_edit_clear_and_history_are_independent_of_priority() {
    let e = Env::new();
    let actor = "agent:omp:triager";
    let unset = e.ok(&["create", "--repo", ".", "Unset difficulty", "--as", actor]);
    assert_eq!(unset.get("difficulty"), Some(&Value::Null));
    let id = unset["id"].as_str().unwrap();
    let created = e.ok(&["log", id]);
    assert_eq!(created[0]["actor"], actor);
    assert_eq!(created[0]["payload"].get("difficulty"), Some(&Value::Null));

    for difficulty in ["small", "standard", "hard"] {
        let issue = e.ok(&[
            "create",
            "--repo",
            ".",
            difficulty,
            "--difficulty",
            difficulty,
            "-p",
            "P3",
            "--as",
            actor,
        ]);
        assert_eq!(issue["difficulty"], difficulty);
        assert_eq!(issue["priority"], "P3");
        let log = e.ok(&["log", issue["id"].as_str().unwrap()]);
        assert_eq!(log[0]["actor"], actor);
        assert_eq!(log[0]["payload"]["difficulty"], difficulty);
    }
    let ready_before = e.ok(&["ready", "--fields", "id,priority"]);
    for (from, to) in [
        (Value::Null, json!("small")),
        (json!("small"), json!("hard")),
    ] {
        let issue = e.ok(&[
            "edit",
            id,
            "--difficulty",
            to.as_str().unwrap(),
            "--as",
            actor,
        ]);
        assert_eq!(issue["difficulty"], to);
        assert_eq!(issue["priority"], "P2");
        let log = e.ok(&["log", id]);
        let event = log.as_array().unwrap().last().unwrap();
        assert_eq!(event["actor"], actor);
        assert_eq!(event["op"], "set");
        assert_eq!(
            event["payload"]["changes"],
            json!({"difficulty": {"from": from, "to": to}})
        );
    }
    let shown = e
        .cmd()
        .args(["--format", "pretty", "show", id])
        .output()
        .unwrap();
    assert!(shown.status.success());
    assert!(String::from_utf8_lossy(&shown.stdout).contains("difficulty hard"));
    let log = e.ok(&["log", id]);
    e.ok(&["edit", id, "--difficulty", "hard"]);
    assert_eq!(e.ok(&["log", id]), log);
    assert_eq!(
        e.ok(&["edit", id, "--clear-difficulty", "--dry-run"])["difficulty"],
        Value::Null
    );
    assert_eq!(e.ok(&["show", id])["difficulty"], "hard");
    e.ok(&["edit", id, "--clear-difficulty", "--as", actor]);
    assert_eq!(e.ok(&["show", id]).get("difficulty"), Some(&Value::Null));
    let log = e.ok(&["log", id]);
    let event = log.as_array().unwrap().last().unwrap();
    assert_eq!(event["actor"], actor);
    assert_eq!(
        event["payload"]["changes"],
        json!({"difficulty": {"from": "hard", "to": null}})
    );
    e.ok(&["edit", id, "--clear-difficulty"]);
    assert_eq!(e.ok(&["log", id]), log);
    assert_eq!(e.ok(&["ready", "--fields", "id,priority"]), ready_before);
    let shown = e
        .cmd()
        .args(["--format", "pretty", "show", id])
        .output()
        .unwrap();
    assert!(shown.status.success());
    assert!(String::from_utf8_lossy(&shown.stdout).contains("difficulty unset"));
}

#[test]
fn invalid_difficulty_and_conflicting_clear_do_not_mutate_issues() {
    let e = Env::new();
    let id = e.create(&["Original", "--difficulty", "standard"]);
    let before = e.ok(&["show", &id, "--with", "all"]);
    for invalid in ["", "easy", "HARD", " hard ", "P1"] {
        for args in [
            vec!["create", "--repo", ".", "Invalid", "--difficulty", invalid],
            vec![
                "edit",
                &id,
                "--title",
                "Must not save",
                "--difficulty",
                invalid,
            ],
        ] {
            let error = e.err(&args, 4, "invalid_field");
            assert_eq!(error["allowed"], json!(["small", "standard", "hard"]));
        }
    }
    let out = e
        .cmd()
        .args(["edit", &id, "--difficulty", "hard", "--clear-difficulty"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--clear-difficulty"));
    assert_eq!(e.ok(&["show", &id, "--with", "all"]), before);
    assert_eq!(e.ok(&["list"]).as_array().unwrap().len(), 1);
}
