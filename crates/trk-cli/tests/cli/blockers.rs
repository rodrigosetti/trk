use super::*;

fn assert_eligibility(e: &Env, id: &str, ready: bool) {
    let shown = e.ok(&["show", id]);
    assert_eq!(shown["derived"]["ready"], ready);
    assert_eq!(
        shown["derived"]["blocked_by"]
            .as_array()
            .unwrap()
            .is_empty(),
        ready
    );
    assert_eq!(
        e.ok(&["ready"])
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == id),
        ready
    );
    assert_eq!(
        e.ok(&["list", "blocked"])
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == id),
        !ready
    );
    let dashboard = e.ok(&["dashboard"]);
    let row = dashboard["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .unwrap();
    assert_eq!(row["group"], if ready { "ready" } else { "blocked" });
    assert_eq!(row["blocker_mode"], shown["blocker_mode"]);
    if ready {
        assert_eq!(
            e.ok(&[
                "run",
                id,
                "--harness",
                "harnesses.omp",
                "--dry-run",
                "--full"
            ])["issue"]["id"],
            id
        );
        e.ok(&["claim", id]);
        e.ok(&["release", id]);
    } else {
        e.err(
            &["run", id, "--harness", "harnesses.omp", "--dry-run"],
            5,
            "blocked",
        );
        e.err(&["claim", id], 5, "blocked");
    }
}

#[test]
fn blocker_mode_edits_and_reopened_foundations_update_every_consumer() {
    let e = Env::new();
    let sqlite = e.create(&["SQLite foundation"]);
    let postgres = e.create(&["Postgres foundation"]);
    let all = e.create(&[
        "Require both",
        "--blocked-by",
        &sqlite,
        "--blocked-by",
        &postgres,
    ]);
    let any = e.create(&[
        "Require either",
        "--blocker-mode",
        "any",
        "--blocked-by",
        &sqlite,
        "--blocked-by",
        &postgres,
    ]);
    assert_eq!(e.ok(&["show", &all])["blocker_mode"], "all");
    assert_eq!(e.ok(&["show", &any])["blocker_mode"], "any");
    assert_eligibility(&e, &all, false);
    assert_eligibility(&e, &any, false);

    e.ok(&["close", &sqlite]);
    assert_eligibility(&e, &all, false);
    assert_eligibility(&e, &any, true);
    assert_eq!(e.ok(&["show", &postgres])["state"], "open");
    e.ok(&["edit", &any, "--blocker-mode", "all"]);
    assert_eligibility(&e, &any, false);
    e.ok(&["edit", &any, "--blocker-mode", "any"]);
    assert_eligibility(&e, &any, true);

    e.ok(&["close", &postgres, "--abandoned"]);
    assert_eligibility(&e, &all, false);
    assert_eligibility(&e, &any, true);
    let shown = e.ok(&["show", &all]);
    assert_eq!(shown["derived"]["progress"]["closed"], 1);
    assert_eq!(shown["derived"]["progress"]["total"], 2);
    assert_eq!(
        e.ok(&["show", &any])["derived"]["progress"],
        shown["derived"]["progress"]
    );
    let out = e
        .cmd()
        .args(["--format", "pretty", "show", &all, &any])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("every blocker"), "{text}");
    assert!(text.contains("one blocker"), "{text}");
    assert!(text.contains("abandoned"), "{text}");

    e.ok(&["reopen", &sqlite]);
    assert_eligibility(&e, &all, false);
    assert_eligibility(&e, &any, false);
    e.ok(&["close", &sqlite, "--abandoned"]);
    assert_eligibility(&e, &all, false);
    assert_eligibility(&e, &any, false);
    assert_eq!(e.ok(&["show", &any])["derived"]["progress"]["closed"], 0);
    assert_eq!(
        e.ok(&["show", &all])["derived"]["progress"],
        json!({"total": 2, "closed": 0})
    );
}

#[test]
fn blocker_modes_without_dependencies_are_ready_and_modes_are_validated() {
    let e = Env::new();
    for mode in ["all", "any"] {
        let id = e.create(&[mode, "--blocker-mode", mode]);
        assert_eligibility(&e, &id, true);
        let out = e
            .cmd()
            .args(["create", "Invalid", "--blocker-mode", "some"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        let out = e
            .cmd()
            .args(["edit", &id, "--blocker-mode", "some"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert_eq!(e.ok(&["show", &id])["blocker_mode"], mode);
    }
}
