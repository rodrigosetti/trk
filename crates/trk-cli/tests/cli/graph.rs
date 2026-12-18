use super::*;

fn has_dot() -> bool {
    let available = StdCommand::new("dot").arg("-V").output().is_ok();
    if !available {
        eprintln!("Graphviz not installed; skipping real SVG render test");
    }
    available
}

fn fixture() -> Env {
    let e = Env::new();
    for (suffix, title) in [
        ("a", "Signed build"),
        ("b", "Approve mirror"),
        ("c", "Fix retry loop"),
        ("d", "Run smoke tests"),
        ("e", "Measure retry rate"),
        ("f", "Release client"),
        ("z", "Isolated issue"),
    ] {
        e.create(&[title, "--id", &format!("0000{suffix}")]);
    }
    e.ok(&["claim", "0000c"]);
    e.ok(&["claim", "0000b"]);
    e.ok(&["wait", "0000b", "--reason", "sign-off"]);
    for (from, to) in [
        ("a", "d"),
        ("b", "d"),
        ("a", "e"),
        ("c", "e"),
        ("d", "f"),
        ("e", "f"),
    ] {
        e.ok(&[
            "dep",
            "add",
            &format!("0000{from}"),
            "--blocks",
            &format!("0000{to}"),
        ]);
    }
    e.ok(&["edit", "0000d", "--blocker-mode", "any"]);
    e.ok(&["close", "0000a"]);
    e
}

fn svg(e: &Env, args: &[&str]) -> String {
    let output = e.cmd().arg("graph").args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.starts_with("<?xml"), "{text}");
    assert!(text.contains("<svg ") && text.trim_end().ends_with("</svg>"));
    text.replace("&#45;", "-")
        .replace("&gt;", ">")
        .replace("&lt;", "<")
        .replace("&amp;", "&")
}

fn selected(text: &str, expected: &[&str]) {
    for suffix in ["a", "b", "c", "d", "e", "f", "z"] {
        assert_eq!(
            text.contains(&format!("0000{suffix} / change")),
            expected.contains(&suffix),
            "selection of {suffix}: {text}"
        );
    }
    assert_eq!(text.matches("class=\"node\"").count(), expected.len());
}

#[test]
fn graph_scoped_breadth_first_selection_and_arrow_direction() {
    if !has_dot() {
        return;
    }
    let e = fixture();
    selected(&svg(&e, &["0000f"]), &["d", "e", "f"]);
    selected(&svg(&e, &["0000f", "--depth", "0"]), &["f"]);
    let full = svg(&e, &["0000f", "--depth", "2"]);
    selected(&full, &["a", "b", "c", "d", "e", "f"]);
    assert_eq!(full.matches("class=\"edge\"").count(), 6);
    // Sorted nodes a,b,c,d,e,f: prerequisite a → d, never d → a.
    assert!(full.contains("<title>n0->n3</title>"));
    assert!(!full.contains("<title>n3->n0</title>"));
    let downstream = svg(&e, &["0000a", "--dependents", "--depth", "2"]);
    selected(&downstream, &["a", "d", "e", "f"]);
    assert!(downstream.contains("<title>n0->n1</title>"));
    selected(&svg(&e, &["0000a", "--dependents"]), &["a", "d", "e"]);
    selected(
        &svg(&e, &["0000f", "--depth", "99"]),
        &["a", "b", "c", "d", "e", "f"],
    );
}

#[test]
fn graph_queries_include_isolates_induced_edges_and_explicit_expansion() {
    if !has_dot() {
        return;
    }
    let e = fixture();
    let all = svg(&e, &["--query", "id=0000*"]);
    selected(&all, &["a", "b", "c", "d", "e", "f", "z"]);
    assert_eq!(all.matches("class=\"edge\"").count(), 6);
    let subset = svg(&e, &["--query", "id in (0000d,0000f,0000z)"]);
    selected(&subset, &["d", "f", "z"]);
    assert_eq!(subset.matches("class=\"edge\"").count(), 1);
    selected(
        &svg(&e, &["--query", "id=0000d", "--depth", "1"]),
        &["a", "b", "d"],
    );
    selected(
        &svg(&e, &["--query", "id=0000a", "--dependents", "--depth", "1"]),
        &["a", "d", "e"],
    );
    e.configure(|config| {
        let views = config
            .entry("views")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        views.as_table_mut().unwrap().insert(
            "graph".into(),
            toml::Value::try_from(json!({"query":"id=0000*", "sort":"id", "limit":1})).unwrap(),
        );
    });
    selected(&svg(&e, &["--query", "@graph"]), &["a"]);
    let empty = svg(&e, &["--query", "title=no-such-issue"]);
    assert!(!empty.contains("class=\"node\""));
}

#[test]
fn graph_crops_preserve_readiness_progress_and_nonblocking_any_alternatives() {
    if !has_dot() {
        return;
    }
    let e = fixture();
    let before = e.ok(&["list"]);
    let any = svg(&e, &["0000d", "--depth", "0"]);
    assert!(any.contains("Readiness: ready"));
    assert!(any.contains("ANY 1/2 done · satisfied"));
    assert!(any.contains("2 prerequisite(s) outside view"));
    let all = svg(&e, &["0000e", "--depth", "0"]);
    assert!(all.contains("Readiness: blocked"));
    assert!(all.contains("ALL 1/2 done · blocked"));
    let full = svg(&e, &["0000f", "--depth", "2"]);
    assert!(full.contains("State: waiting") && full.contains("State: claimed"));
    assert!(full.contains("Readiness: not eligible (not open)"));
    assert_eq!(full.matches("stroke-dasharray=").count(), 3);
    assert_eq!(e.ok(&["list"]), before, "graph mutated tracker data");
    e.ok(&["reopen", "0000a"]);
    e.ok(&["close", "0000a", "--abandoned"]);
    let abandoned = svg(&e, &["0000d"]);
    assert!(abandoned.contains("ANY 0/2 done · blocked"));
    assert!(!abandoned.contains("stroke-dasharray="));
    e.ok(&["reopen", "0000a"]);
    assert!(svg(&e, &["0000d"]).contains("ANY 0/2 done · blocked"));
}

#[test]
fn graph_raw_svg_atomic_file_and_hostile_issue_text() {
    if !has_dot() {
        return;
    }
    let e = Env::new();
    let title = "<TABLE> & \"quoted\" \\N 'text' → café\nnext line";
    let id = e.create(&[title]);
    let output = e
        .cmd()
        .env("TRK_FORMAT", "jsonl")
        .args(["--json", "graph", &id])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout.clone()).unwrap();
    assert!(text.starts_with("<?xml"));
    assert!(text.contains("&lt;TABLE&gt;") && text.contains("&amp;") && text.contains("café"));
    assert!(text.contains("\\N"));
    let path = e.repo().join("release.svg");
    std::fs::write(&path, "old image").unwrap();
    let out = e
        .cmd()
        .args(["graph", &id, "-o"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, [] as [u8; 0]);
    assert_eq!(std::fs::read(&path).unwrap(), output.stdout);
    let failed = e
        .cmd()
        .args(["graph", &id, "-o", "missing/release.svg"])
        .output()
        .unwrap();
    assert!(!failed.status.success() && failed.stdout.is_empty());
}

#[test]
fn graph_selection_errors_and_dot_failures_never_emit_or_clobber_images() {
    use std::os::unix::fs::PermissionsExt;
    let e = Env::new();
    let id = e.create(&["Seed"]);
    for args in [
        vec!["graph"],
        vec!["graph", &id, "--query", ""],
        vec!["graph", &id, "--depth", "-1"],
        vec!["graph", &id, "--depth", "no"],
        vec!["graph", "--query", "not-a-field=foo"],
        vec!["graph", "missing"],
    ] {
        let out = e.cmd().args(&args).output().unwrap();
        assert!(!out.status.success(), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {:?}", out.stdout);
        assert_ne!(out.stderr, [] as [u8; 0]);
    }
    let bin = e.repo().join("empty-path");
    std::fs::create_dir(&bin).unwrap();
    let path = e.repo().join("release.svg");
    std::fs::write(&path, "keep image").unwrap();
    for file in [false, true] {
        let mut cmd = e.cmd();
        cmd.env("PATH", &bin).args(["graph", &id]);
        if file {
            cmd.arg("-o").arg(&path);
        }
        let out = cmd.output().unwrap();
        assert!(!out.status.success() && out.stdout.is_empty());
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            error.contains("brew install graphviz") && error.contains("apt install graphviz"),
            "{error}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep image");
    }
    let dot = bin.join("dot");
    std::fs::write(
        &dot,
        "#!/bin/sh\nprintf 'partial SVG'\necho renderer-failed >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&dot, std::fs::Permissions::from_mode(0o755)).unwrap();
    for target in [path.clone(), e.repo().join("new.svg")] {
        let out = e
            .cmd()
            .env("PATH", &bin)
            .args(["graph", &id, "-o"])
            .arg(&target)
            .output()
            .unwrap();
        assert!(!out.status.success() && out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("renderer-failed"));
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep image");
    assert!(!e.repo().join("new.svg").exists());
}
