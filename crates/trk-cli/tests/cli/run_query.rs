use super::*;

fn configure(e: &Env, views: &str) {
    std::fs::write(
        e.trk_dir().join("config.toml"),
        format!(
            r#"
[issues]
prefix = "orch"
[launcher]
use = ["shell"]
[launcher.shell]
start = ["sh", "-c", "printf '%s\\n' \"$1\" >> launches", "trk-launch", "{{name}}"]
[harness.omp]
command = "sh"
args = ["-c", "exit 0"]
builtin_tools = {{ read-only = [] }}
{views}
"#
        ),
    )
    .unwrap();
}

#[test]
fn run_query_filters_and_orders_like_ready_and_starts_only_one_session() {
    let e = Env::new();
    configure(&e, "");
    let unrelated = e.create(&["Unrelated urgent change", "-p", "P0"]);
    e.create(&["Low-priority bug", "--type", "bug", "-p", "P2"]);
    let tied_a = e.create(&["First old bug", "--type", "bug", "-p", "P1"]);
    let tied_b = e.create(&["Second old bug", "--type", "bug", "-p", "P1"]);
    let newer = e.at(
        "2026-11-20T11:00:00Z",
        &["create", "Newer bug", "--type", "bug", "-p", "P1"],
    );
    let urgent = e.at(
        "2026-11-20T12:00:00Z",
        &["create", "Urgent bug", "--type", "bug", "-p", "P0"],
    );
    let query = "type=bug priority<=P1";
    let ready = e.ok(&["ready", query]);
    let mut tied = [tied_a, tied_b];
    tied.sort();
    assert_eq!(
        ready
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].clone())
            .collect::<Vec<_>>(),
        vec![
            urgent["id"].clone(),
            json!(tied[0]),
            json!(tied[1]),
            newer["id"].clone()
        ]
    );
    let preview = e.ok(&["run", "--query", query, "--harness", "omp", "--dry-run"]);
    assert_eq!(preview["issue"], urgent["id"]);
    let id = urgent["id"].as_str().unwrap();
    assert_eq!(e.ok(&["show", id, "--with", "claims"])["claims"], json!([]));
    assert!(!Path::new(preview["worktree"].as_str().unwrap()).exists());
    assert!(!Path::new(preview["session_dir"].as_str().unwrap()).exists());
    assert!(!e.repo().join("launches").exists());

    let launched = e.ok(&["run", "--query", query, "--harness", "omp"]);
    assert_eq!(launched["issue"], preview["issue"]);
    assert_eq!(e.ok(&["show", id])["state"], "claimed");
    assert_eq!(e.ok(&["sessions"]).as_array().unwrap().len(), 1);
    assert_eq!(
        std::fs::read_to_string(e.repo().join("launches")).unwrap(),
        format!("{}\n", launched["terminal"].as_str().unwrap())
    );
    assert_eq!(e.ok(&["show", &unrelated])["state"], "open");
    assert_eq!(
        e.ok(&["run", "--query", query, "--harness", "omp", "--dry-run"])["issue"],
        tied[0]
    );
}

#[test]
fn run_query_uses_saved_view_ordering_and_extra_filters() {
    let e = Env::new();
    configure(
        &e,
        r#"
[views.bugs]
query = "type=bug"
sort = "-created"
fields = ["title"]
limit = 20
"#,
    );
    e.create(&["Older urgent bug", "--type", "bug", "-p", "P0"]);
    let newest = e.at(
        "2026-11-20T11:00:00Z",
        &["create", "Newest urgent bug", "--type", "bug", "-p", "P1"],
    );
    e.at(
        "2026-11-20T12:00:00Z",
        &[
            "create",
            "Excluded low-priority bug",
            "--type",
            "bug",
            "-p",
            "P3",
        ],
    );
    e.at(
        "2026-11-20T13:00:00Z",
        &["create", "Unrelated newer change"],
    );
    let query = "@bugs priority<=P1";
    let ready = e.ok(&["ready", query, "--fields", "id"]);
    assert_eq!(ready[0]["id"], newest["id"]);
    let preview = e.ok(&["run", "--query", query, "--harness", "omp", "--dry-run"]);
    assert_eq!(preview["issue"], ready[0]["id"]);
    assert_eq!(preview["agent"], "implementer");
    let launched = e.ok(&["run", "--query", query, "--harness", "omp", "--print"]);
    assert_eq!(launched["issue"], preview["issue"]);
    assert_eq!(e.ok(&["sessions"]).as_array().unwrap().len(), 1);
}

#[test]
fn run_query_cannot_override_readiness() {
    let e = Env::new();
    configure(&e, "");
    let blocker = e.create(&["Unrelated ready blocker"]);
    let blocked = e.create(&["Blocked bug", "--type", "bug", "--blocked-by", &blocker]);
    let claimed = e.create(&["Claimed bug", "--type", "bug"]);
    e.ok(&["claim", &claimed]);
    let waiting = e.create(&["Waiting bug", "--type", "bug"]);
    e.ok(&["claim", &waiting]);
    e.ok(&["wait", &waiting, "--reason", "Decision"]);
    let closed = e.create(&["Closed bug", "--type", "bug"]);
    e.ok(&["close", &closed]);
    for query in [
        "type=bug",
        "blocked",
        "!ready",
        "state=claimed",
        "state=waiting",
        "state=closed",
    ] {
        for mode in ["--dry-run", "--print"] {
            e.err(
                &["run", "--query", query, "--harness", "omp", mode],
                3,
                "not_found",
            );
        }
    }
    assert_eq!(e.ok(&["show", &blocker])["state"], "open");
    assert_eq!(e.ok(&["show", &blocked])["state"], "open");
    assert!(!e.trk_dir().join("worktrees").exists());
    assert!(!e.trk_dir().join("sessions").exists());
    assert!(!e.repo().join("launches").exists());
}

#[test]
fn run_query_errors_never_fall_back_to_unfiltered_ready_work() {
    let e = Env::new();
    configure(
        &e,
        r#"
[views.invalid]
query = "unknown=value"
[views.bad_sort]
query = ""
sort = "unknown"
[views.empty]
query = "type=bug"
[views.zero]
query = ""
limit = 0
"#,
    );
    let unrelated = e.create(&["Ready fallback must not launch"]);
    for (query, exit, code) in [
        ("unknown=value", 2, "bad_query"),
        ("priority=", 2, "bad_query"),
        ("@invalid", 2, "bad_query"),
        ("@bad_sort", 2, "bad_args"),
        ("@missing", 3, "not_found"),
        ("@empty", 3, "not_found"),
        ("@zero", 3, "not_found"),
        ("type=bug", 3, "not_found"),
    ] {
        for mode in ["--dry-run", "--print"] {
            e.err(
                &["run", "--query", query, "--harness", "omp", mode],
                exit,
                code,
            );
        }
    }
    e.cmd()
        .args(["--json", "run", &unrelated, "--query", "ready"])
        .assert()
        .code(2)
        .stdout("");
    assert_eq!(
        e.ok(&["show", &unrelated, "--with", "claims"])["claims"],
        json!([])
    );
    assert!(!e.trk_dir().join("worktrees").exists());
    assert!(!e.trk_dir().join("sessions").exists());
    assert!(!e.repo().join("launches").exists());
}

#[test]
fn run_query_losing_a_competing_claim_does_not_launch_or_fall_back() {
    let e = Env::new();
    configure(&e, "");
    let selected = e.create(&["First bug", "--type", "bug", "-p", "P0"]);
    let fallback = e.create(&["Second bug", "--type", "bug", "-p", "P1"]);
    // The launcher availability probe runs after selection, before the run's claim.
    // Claim in that separate CLI process to exercise contention deterministically.
    let path = e.trk_dir().join("config.toml");
    let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["launcher"]["shell"].as_table_mut().unwrap().insert(
        "available".into(),
        toml::Value::try_from(vec![
            assert_cmd::cargo::cargo_bin("trk")
                .to_string_lossy()
                .into_owned(),
            "claim".into(),
            selected.clone(),
            "--json".into(),
        ])
        .unwrap(),
    );
    std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();

    let error = e.err(
        &["run", "--query", "type=bug", "--harness", "omp"],
        5,
        "claimed_by_other",
    );
    assert_eq!(error["issue"], selected);
    let issue = e.ok(&["show", &selected, "--with", "claims"]);
    assert_eq!(issue["claim"]["actor"], "human:alice@example.com");
    assert_eq!(issue["claims"].as_array().unwrap().len(), 1);
    assert_eq!(
        e.ok(&["show", &fallback, "--with", "claims"])["claims"],
        json!([])
    );
    assert!(!e.trk_dir().join("worktrees").join(&fallback).exists());
    assert!(!e.repo().join("launches").exists());
}
