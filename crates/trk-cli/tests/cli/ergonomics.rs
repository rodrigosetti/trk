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
    let blocker = e.create(&["Blocker"]);
    let blocked = e.create(&["Blocked"]);
    let added = e.ok(&["dep", "add", &blocked, "--blocked-by", &blocker]);
    assert_eq!(added["blocker"], blocker);
    assert_eq!(added["blocked"], blocked);
    e.err(&["claim", &blocked], 5, "blocked");
    assert_eq!(
        e.ok(&["dep", "add", &blocker, "--blocks", &blocked])["added"],
        false
    );
    e.ok(&["dep", "remove", &blocked, "--blocked-by", &blocker]);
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
        vec!["runs"],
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
