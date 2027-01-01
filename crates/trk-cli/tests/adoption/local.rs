use super::*;

fn wait_for_integration(f: &Fixture, path: &str) -> (Value, String) {
    let launch = f.ok(&["run", &f.id, "--full"]);
    f.git(&["-C", path, "commit", "--allow-empty", "-m", "adopted work"]);
    let accepted = f.git(&["-C", path, "rev-parse", "HEAD"]);
    let wait = f.session(
        &launch["plan"],
        &[
            "wait",
            &f.id,
            "--gate",
            "local-merged",
            "--on-pass",
            "wake",
            "--reason",
            "continue after publication",
        ],
        true,
    );
    assert_eq!(wait["waiting"]["context"]["head_oid"], accepted);
    (launch, accepted)
}

#[test]
fn pass_wake_replaces_the_gone_session_on_the_verified_integration() {
    let f = gone_session("local");
    let binding = &f.ok(&f.branch(BRANCH))["binding"];
    let path = binding["worktree"].as_str().unwrap();
    let (launch, accepted) = wait_for_integration(&f, path);

    // The base moves after acceptance. Landing must integrate it into the
    // adopted branch before verifying and publishing the combined commit.
    f.git(&["commit", "--allow-empty", "-m", "new base"]);
    let base = f.git(&["rev-parse", "main"]);
    let observed = f.ok(&["queue", "run", &f.id, "--no-gc"]);
    assert_eq!(
        observed["results"][0]["result"], "pass_replaced",
        "{observed}"
    );
    let published = f.git(&["rev-parse", "main"]);
    assert_eq!(f.git(&["rev-parse", "main^1"]), accepted);
    assert_eq!(f.git(&["rev-parse", "main^2"]), base);
    assert_eq!(f.git(&["-C", path, "rev-parse", "HEAD"]), published);
    let issue = f.show();
    assert_eq!(issue["state"], "claimed");
    assert_ne!(issue["claim"]["run_id"], launch["run_id"]);
    assert_eq!(issue["claim"]["worktree"], path);
    assert_eq!(issue["work_binding"], *binding);
    assert_eq!(issue["launches"][1]["plan"]["work_binding"], *binding);
}

#[test]
fn pass_wake_refuses_a_checkout_advanced_after_publication() {
    let f = gone_session("local");
    let binding = &f.ok(&f.branch(BRANCH))["binding"];
    let path = binding["worktree"].as_str().unwrap();

    // The terminal probe runs between durable observation and replacement.
    let config = f.dir.path().join("tracker/config.toml");
    let mut settings: toml::Value = toml::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
    settings["launcher"]["profiles"]["gone"]["exists"] = toml::Value::try_from([
        "/bin/sh",
        "-c",
        r#"if mv "$HOME/advance" "$HOME/advanced" 2>/dev/null; then git -C "$1" commit -q --allow-empty -m later; fi; exit 1"#,
        "probe",
        path,
    ])
    .unwrap();
    fs::write(config, toml::to_string(&settings).unwrap()).unwrap();
    let (_, accepted) = wait_for_integration(&f, path);
    f.git(&["commit", "--allow-empty", "-m", "new base"]);
    fs::write(f.dir.path().join("advance"), "").unwrap();

    let observed = f.ok(&["queue", "run", &f.id, "--no-gc"]);
    let published = f.git(&["rev-parse", "main"]);
    assert_eq!(f.git(&["rev-parse", "main^1"]), accepted);
    assert_eq!(f.git(&["-C", path, "rev-parse", "HEAD^"]), published);
    let issue = f.show();
    assert_eq!(issue["state"], "open", "{observed}");
    assert!(issue["claim"].is_null());
    assert_eq!(issue["work_binding"], *binding);
}
