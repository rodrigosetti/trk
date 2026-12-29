use super::*;

fn receipt(e: &Env, args: &[&str], expected: &str) {
    e.cmd()
        .args(["--format", "pretty"])
        .args(args)
        .assert()
        .success()
        .stdout(format!("{expected}\n"))
        .stderr("");
}

#[test]
fn issue_writes_print_one_line_and_full_recovers_issue_details() {
    let e = Env::new();
    let id = "04kq7";
    let body = "Private answer sentinel";
    e.configure(|config| {
        config["types"]["bug"]["fields"] = toml::Value::try_from(["report"]).unwrap();
    });
    receipt(
        &e,
        &[
            "create",
            "--repo",
            ".",
            "First\nissue",
            "--id",
            id,
            "--type",
            "bug",
            "--field",
            &format!("report={body}"),
        ],
        "Created #04kq7 — First issue (open).",
    );
    receipt(
        &e,
        &["edit", id, "-t", "Add leases"],
        "Edited #04kq7 — Add leases (saved).",
    );
    receipt(
        &e,
        &["claim", id, "--lease", "20m"],
        "Claimed #04kq7 — Add leases (lease until 2026-11-20T10:20:00Z).",
    );
    receipt(
        &e,
        &["renew", id, "--lease", "40m"],
        "Renewed #04kq7 — Add leases (lease until 2026-11-20T10:40:00Z).",
    );
    receipt(
        &e,
        &["release", id, "-m", "Private release note"],
        "Released #04kq7 — Add leases (open).",
    );
    receipt(
        &e,
        &["claim", id],
        "Claimed #04kq7 — Add leases (no lease expiry).",
    );
    receipt(
        &e,
        &["renew", id],
        "No renewal needed for #04kq7 — Add leases (no lease expiry).",
    );
    receipt(
        &e,
        &["wait", id, "-r", "Private reason"],
        "Waiting on #04kq7 — Add leases (manual decision).",
    );
    receipt(&e, &["reopen", id], "Reopened #04kq7 — Add leases (open).");
    let full = e
        .cmd()
        .args(["--format", "pretty", "claim", id, "--full"])
        .output()
        .unwrap();
    assert!(full.status.success(), "{full:?}");
    let text = String::from_utf8(full.stdout).unwrap();
    assert!(text.starts_with("Claimed #04kq7 — Add leases"), "{text}");
    assert!(text.contains(body) && text.contains("Claim\n"), "{text}");
    let full = e
        .cmd()
        .args(["--format", "pretty", "note", id, "new note", "--full"])
        .output()
        .unwrap();
    assert!(full.status.success(), "{full:?}");
    assert!(String::from_utf8(full.stdout).unwrap().contains(body));
}

#[test]
fn note_links_and_dependencies_report_their_actual_outcome() {
    let e = Env::new();
    let id = e.create(&["Blocker", "--id", "04kq7"]);
    let other = e.create(&["Dependent", "--id", "04kq8"]);
    let note = e.ok(&["note", &id, "original"]);
    let seq = note["seq"].as_i64().unwrap();
    assert_eq!(note, json!({"seq": seq}));
    let result = e
        .cmd()
        .args([
            "--format",
            "pretty",
            "note",
            &id,
            "private amendment",
            "--amends",
            &seq.to_string(),
        ])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let amended = e.ok(&["show", &id, "--with", "notes"])["notes"][1]["seq"]
        .as_i64()
        .unwrap();
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        format!("Noted #04kq7 — Blocker (note #{amended} amends note #{seq}).\n")
    );
    let url = "https://example.com/pr/1";
    receipt(
        &e,
        &["link", &id, url],
        "Linked #04kq7 — Blocker (https://example.com/pr/1).",
    );
    receipt(
        &e,
        &["link", &id, url],
        "Kept link on #04kq7 — Blocker (https://example.com/pr/1 already present).",
    );
    receipt(
        &e,
        &["unlink", &id, url],
        "Unlinked #04kq7 — Blocker (https://example.com/pr/1).",
    );
    receipt(
        &e,
        &["dep", "add", &id, "--blocks", &other],
        "Added dependency for #04kq7 — Blocker (blocks #04kq8).",
    );
    receipt(
        &e,
        &["dep", "add", &other, "--blocked-by", &id],
        "Kept dependency for #04kq8 — Dependent (blocked by #04kq7; already present).",
    );
    receipt(
        &e,
        &["dep", "remove", &other, "--blocked-by", &id],
        "Removed dependency for #04kq8 — Dependent (blocked by #04kq7).",
    );
    let failure = e
        .cmd()
        .args([
            "--format",
            "pretty",
            "dep",
            "remove",
            &other,
            "--blocked-by",
            &id,
            "--full",
        ])
        .output()
        .unwrap();
    assert_eq!(failure.status.code(), Some(3));
    assert_eq!(failure.stdout, [] as [u8; 0]);
    assert!(
        String::from_utf8(failure.stderr)
            .unwrap()
            .contains("04kq7 does not block 04kq8")
    );
}

#[test]
fn previews_label_proposals_and_keep_json_contracts() {
    let e = Env::new();
    receipt(
        &e,
        &[
            "create",
            "--repo",
            ".",
            "Preview only",
            "--id",
            "04kq7",
            "--dry-run",
        ],
        "Would create #04kq7 — Preview only (proposed, not saved).",
    );
    e.err(&["show", "04kq7"], 3, "not_found");
    let id = e.create(&["Original title", "--id", "04kq7", "--difficulty", "hard"]);
    receipt(
        &e,
        &["edit", &id, "-t", "Preview title", "--dry-run"],
        "Would edit #04kq7 — Preview title (proposed, not saved).",
    );
    let full = e
        .cmd()
        .args([
            "--format",
            "pretty",
            "edit",
            &id,
            "-t",
            "Preview title",
            "--dry-run",
            "--full",
        ])
        .output()
        .unwrap();
    assert!(full.status.success(), "{full:?}");
    let text = String::from_utf8(full.stdout).unwrap();
    assert!(
        text.starts_with("Would edit #04kq7") && text.contains("difficulty hard"),
        "{text}"
    );
    assert_eq!(e.ok(&["show", &id])["title"], "Original title");
    e.claim_gate(&id);
    let gate = e.gate(&id, "touch unexpected-gate-run; exit 75");
    let wait = ["wait", &id, "--gate", &gate, "-r", "private pending work"];
    let qualified_gate = format!("gates.{gate}");
    let mut preview = wait.to_vec();
    preview.push("--dry-run");
    receipt(
        &e,
        &preview,
        &format!("Would wait on #04kq7 — Original title (gate {qualified_gate})."),
    );
    let piped = e.cmd().args(&preview).output().unwrap();
    assert!(piped.status.success(), "{piped:?}");
    let envelope: Value = serde_json::from_slice(&piped.stdout).unwrap();
    assert_eq!(envelope["schema_version"], trk_core::SCHEMA_VERSION);
    let planned = e.ok(&preview);
    preview.push("--full");
    for data in [envelope["data"].clone(), planned, e.ok(&preview)] {
        assert_eq!(data["id"], id);
        assert_eq!(data["state"], "waiting");
        assert_eq!(data["waiting"]["kind"], "gated");
        assert_eq!(data["waiting"]["gate"], qualified_gate);
    }
    assert_eq!(e.ok(&["show", &id])["state"], "claimed");
    receipt(
        &e,
        &wait,
        &format!("Waiting on #04kq7 — Original title (gate {qualified_gate})."),
    );
    assert!(!e.repo().join("unexpected-gate-run").exists());
}

#[test]
fn terminal_defaults_to_receipt_without_format_flags() {
    use std::io::Read as _;

    let e = Env::new();
    let id = e.create(&["Terminal receipt", "--id", "04kq7"]);
    let (mut master, slave) = pty::pair();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = master.read_to_end(&mut bytes);
        bytes
    });
    let output = e
        .std_cmd()
        .args(["--no-color", "close", &id])
        .stdout(Stdio::from(slave))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(reader.join().unwrap()).unwrap();
    assert_eq!(
        text.replace("\r\n", "\n"),
        "Closed #04kq7 — Terminal receipt (done).\n"
    );
}

#[test]
fn mutation_help_advertises_full_at_each_command() {
    let e = Env::new();
    for action in [
        "create",
        "edit",
        "claim",
        "renew",
        "release",
        "wait",
        "resume",
        "close",
        "reopen",
        "note",
        "link",
        "unlink",
        "dep add",
        "dep remove",
    ] {
        let out = e
            .cmd()
            .args(action.split_whitespace())
            .arg("--help")
            .output()
            .unwrap();
        assert!(out.status.success(), "{action}: {out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            text.contains("--full") && text.contains("one-line receipt"),
            "{action}: {text}"
        );
    }
}
