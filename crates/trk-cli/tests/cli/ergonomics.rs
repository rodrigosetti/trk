use super::*;

#[test]
fn worker_help_distinguishes_ongoing_admissions_from_one_off_ticks() {
    let e = Env::new();
    for (args, expected) in [
        (
            vec!["worker", "--help"],
            "manage ongoing admissions or one-off ticks",
        ),
        (
            vec!["worker", "tick", "--help"],
            "once; never enables ongoing admissions or waiting checks",
        ),
    ] {
        let output = e.cmd().args(args).output().unwrap();
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains(expected), "{text}");
    }
}

#[test]
fn dependency_directions_address_the_same_edge() {
    let e = Env::new();
    let prerequisite = e.create(&["Blocker"]);
    let blocked = e.create(&["Blocked"]);
    let added = e.ok(&["dep", "add", &blocked, "--blocked-by", &prerequisite]);
    assert_eq!(added["blocker"], prerequisite);
    assert_eq!(added["blocked"], blocked);
    e.err(&["claim", &blocked], 5, "blocked");
    assert_eq!(
        e.ok(&["dep", "add", &prerequisite, "--blocks", &blocked])["added"],
        false
    );
    e.ok(&["dep", "remove", &blocked, "--blocked-by", &prerequisite]);
    assert_eq!(e.ok(&["claim", &blocked])["state"], "claimed");
}

#[test]
fn dependency_commands_require_exactly_one_direction() {
    let e = Env::new();
    let a = e.create(&["A"]);
    let b = e.create(&["B"]);
    for verb in ["add", "remove"] {
        for args in [
            vec!["dep", verb, &a],
            vec!["dep", verb, &a, &b],
            vec!["dep", verb, &a, "--blocks", &b, "--blocked-by", &b],
        ] {
            e.cmd().args(&args).assert().code(2);
        }
    }
    assert_eq!(e.ok(&["claim", &b])["state"], "claimed");
}

#[test]
fn obsolete_commands_and_flags_are_not_aliases() {
    let e = Env::new();
    let id = e.create(&["Issue"]);
    for args in [
        vec!["unclaim", &id],
        vec!["agents"],
        vec!["epic", "ls"],
        vec!["epic", "new", "legacy"],
        vec!["dep", "rm", &id, "--blocks", &id],
        vec!["claim", &id, "--steal"],
        vec!["close", &id, "--reason", "abandoned"],
        vec!["close", &id, "-r", "abandoned"],
        vec!["resume", &id, "-m", "Continue"],
        vec!["mcp", "--issue", &id],
        vec!["resume", &id],
        vec!["run", &id, "--fg"],
    ] {
        e.cmd().args(&args).assert().code(2);
    }
    assert_eq!(e.ok(&["show", &id])["state"], "open");
}

#[test]
fn runs_requires_an_issue_id_but_is_a_supported_history_command() {
    let e = Env::new();
    let out = e.cmd().args(["runs"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout, [] as [u8; 0]);
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains("required arguments"), "{error}");
    assert!(error.contains("<ID>"), "{error}");
    assert!(!error.contains("unrecognized subcommand"), "{error}");

    let id = e.create(&["Issue"]);
    assert_eq!(e.ok(&["runs", &id]), json!([]));
    e.ok(&["claim", &id]);
    e.ok(&["release", &id]);
    let history = e.ok(&["show", &id, "--with", "claims"]);
    assert!(history["claims"][0]["released_at"].is_string());
    for selector in ["runs", "claims", "all"] {
        let shown = e.ok(&["show", &id, "--with", selector]);
        assert_eq!(shown["runs"], json!([]));
        assert_eq!(shown["claims"], history["claims"]);
    }
}
