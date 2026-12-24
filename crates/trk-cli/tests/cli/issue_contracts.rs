use super::*;

fn git_checkout(root: &Path) -> PathBuf {
    std::fs::create_dir_all(root).unwrap();
    let out = StdCommand::new("git")
        .current_dir(root)
        .args(["init", "-q", "-b", "main"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    root.canonicalize().unwrap()
}

#[test]
fn retired_qualified_show_never_reads_another_installation() {
    let e = Env::new();
    let foreign = e.dir.path().join("api");
    let foreign_home = foreign.join(".trk");
    std::fs::create_dir_all(&foreign_home).unwrap();
    let db = foreign_home.join("trk.db");
    std::fs::write(&db, "not an installation").unwrap();
    e.create(&["Local issue", "--id", "004kq"]);
    for reference in [
        "../api:004kq",
        ".:004kq",
        "missing:004kq",
        ":004kq",
        "../api:",
    ] {
        let err = e.err(&["show", "004kq", reference], 2, "bad_args");
        assert_eq!(err["reference"], reference);
        assert!(err["hint"].as_str().unwrap().contains("trk import lookup"));
    }
    assert_eq!(std::fs::read_to_string(db).unwrap(), "not an installation");
    assert!(!e.repo().join("missing").exists());
    assert_eq!(e.ok(&["show", "004kq"])["title"], "Local issue");
    for partial in ["004k", "04kq", "004KQ", "#004kq"] {
        e.err(&["show", partial], 3, "not_found");
    }
}

#[test]
fn historical_lookup_uses_exact_source_tokens_and_ignores_cwd() {
    use trk_core::provenance::ImportMapping;

    let e = Env::new();
    let a = git_checkout(&e.dir.path().join("a/api"));
    let b = git_checkout(&e.dir.path().join("b/api"));
    for id in ["004kq", "004kr", "00001"] {
        e.create(&["Destination issue", "--id", id]);
    }
    let note = "先 (../api:app-4kq), ../missing:app-4kq.";
    e.ok(&["note", "00001", note]);
    // Populate the isolated candidate with the same core ledger API used by import.
    let mapping = |old: &str, new: &str| ImportMapping {
        entity_kind: "issue".into(),
        old_key: old.into(),
        destination_key: new.into(),
        original: None,
    };
    let db = e.trk_dir().join("trk.db");
    let mut store = trk_core::Store::open(&db, trk_core::StoreOpts::default()).unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            c.record_import(
                "source-a",
                "snapshot-a",
                &[
                    mapping("app-4kq", "004kq"),
                    mapping("001", "00001"),
                    ImportMapping::source_path("../api", "source-b"),
                ],
            )?;
            c.record_import("source-b", "snapshot-b", &[mapping("app-4kq", "004kr")])
        })
        .unwrap();
    drop(store);
    let before = std::fs::read(&db).unwrap();
    let row = |source, old_id, id| json!({"source": source, "old_id": old_id, "id": id});
    for cwd in [&a, &b, e.dir.path()] {
        let lookup = |args: &[&str], exit| {
            let out = e
                .cmd()
                .current_dir(cwd)
                .args(["--json", "import", "lookup"])
                .args(args)
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(exit), "{out:?}");
            assert!(out.stderr.is_empty(), "{out:?}");
            let value: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(value["schema_version"], trk_core::SCHEMA_VERSION);
            value
        };
        for (source, id) in [("source-a", "004kq"), ("source-b", "004kr")] {
            assert_eq!(
                lookup(&["app-4kq", "--source", source], 0)["data"],
                row(source, "app-4kq", id)
            );
        }
        assert_eq!(lookup(&["001"], 0)["data"], row("source-a", "001", "00001"));
        let ambiguous = lookup(&["app-4kq"], 2);
        assert_eq!(ambiguous["error"]["code"], "ambiguous_reference");
        assert_eq!(
            ambiguous["error"]["candidates"],
            json!([
                row("source-a", "app-4kq", "004kq"),
                row("source-b", "app-4kq", "004kr")
            ])
        );
        for args in [
            &(["app-4kq", "--source", "api"])[..],
            &["app-4kq", "--source", "../a/api"],
            &["001", "--source", "source-b"],
            &["004kq"],
            &["app-4k"],
        ] {
            assert_eq!(lookup(args, 3)["error"]["code"], "not_found");
        }
    }
    assert_eq!(std::fs::read(&db).unwrap(), before);
    e.err(&["show", "app-4kq"], 3, "not_found");

    for cwd in [&a, &b] {
        let out = e
            .cmd()
            .current_dir(cwd)
            .args(["--json", "show", "00001", "--mentions"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        let shown = &value["data"];
        assert_eq!(shown["notes"][0]["body"], note);
        let mentions = &shown["mentions"]["notes"][0]["mentions"];
        let spelling = "../api:app-4kq";
        let start = note.find(spelling).unwrap();
        assert_eq!(
            mentions[0],
            json!({
                "start": start, "end": start + spelling.len(),
                "text": spelling, "id": "004kr", "resolved": true
            })
        );
        assert_eq!(mentions[1]["text"], "../missing:app-4kq");
        assert_eq!(mentions[1]["id"], "app-4kq");
        assert_eq!(mentions[1]["resolved"], false);
        assert!(mentions[1]["error"].as_str().unwrap().contains("ambiguous"));
    }
}

#[test]
fn prose_mentions_are_explicit_and_do_not_change_links_or_graph() {
    let e = Env::with_install(false);
    let create = |id: &str, answer: &str| {
        e.ok(&[
            "create",
            id,
            "--id",
            id,
            "--type",
            "research",
            "--field",
            "question=why",
            "--field",
            answer,
        ]);
    };
    let answer = "scope=先 (#004kq). Known but bare: 004kq stand. Unknown: #000zz. https://example.test/#004kq [anchor](#004kq) #004KQ #004kq/path #004kq-extra-more";
    create("00001", answer);
    create("004kq", "scope=target");
    create("stand", "scope=word-shaped ID");
    let note = "Original ../api:app-4kq; see #004kq and #000zz. 004kq is bare.";
    e.ok(&["note", "00001", note]);
    let url = "https://example.test/story#004kq";
    e.ok(&["link", "00001", url, "--label", "Artifact"]);
    let origin = e.ok(&["show", "00001"]);
    let referenced = e.ok(&["show", "004kq"]);
    let timeline = e.ok(&["log"]);
    let ready = e.ok(&["ready", "--fields", "id"]);
    let mut shown = e.ok(&["show", "00001", "--mentions"]);
    let spans = shown.as_object_mut().unwrap().remove("mentions").unwrap();
    assert_eq!(shown, origin);
    assert_eq!(shown["notes"][0]["body"], note);
    assert_eq!(shown["content"]["answers"]["scope"], &answer[6..]);
    assert_eq!(shown["links"][0]["url"], url);
    assert_eq!(spans["description"], json!([]));
    assert_eq!(spans["notes"][0]["seq"], shown["notes"][0]["seq"]);
    let historical = &spans["notes"][0]["mentions"][0];
    let path = "../api:app-4kq";
    let start = note.find(path).unwrap();
    assert_eq!(historical["start"], start);
    assert_eq!(historical["end"], start + path.len());
    assert_eq!(historical["text"], path);
    assert_eq!(historical["id"], "app-4kq");
    assert_eq!(historical["resolved"], false);
    assert!(historical["error"].as_str().unwrap().contains("source"));
    for (body, entries) in [
        (
            &answer[6..],
            spans["answers"]["scope"].as_array().unwrap().as_slice(),
        ),
        (
            note,
            &spans["notes"][0]["mentions"].as_array().unwrap()[1..],
        ),
    ] {
        let [known, unknown] = entries else {
            panic!("unexpected canonical mentions: {entries:?}");
        };
        for (entry, id, resolved) in [(known, "004kq", true), (unknown, "000zz", false)] {
            let spelling = format!("#{id}");
            let start = body.find(&spelling).unwrap();
            assert_eq!(
                *entry,
                json!({"start": start, "end": start + spelling.len(), "id": id, "resolved": resolved})
            );
        }
    }
    assert_eq!(
        e.ok(&["show", "00001", "--with", "deps", "--mentions"])["mentions"]["notes"]
            .as_array()
            .unwrap()
            .as_slice(),
        [] as [serde_json::Value; 0]
    );
    assert_eq!(e.ok(&["show", "004kq"]), referenced);
    assert_eq!(e.ok(&["log"]), timeline);
    assert_eq!(e.ok(&["ready", "--fields", "id"]), ready);

    // Seed a legacy description through core's legacy filing contract, which
    // the current CLI deliberately no longer exposes on create.
    let body = "Legacy description #004kq.";
    let mut store =
        trk_core::Store::open(&e.trk_dir().join("trk.db"), trk_core::StoreOpts::default()).unwrap();
    store
        .write("human:alice@example.com", false, |c| {
            c.create(trk_core::ops::NewIssue {
                title: "Legacy source".into(),
                id: Some("00002".into()),
                description: body.into(),
                ..Default::default()
            })
        })
        .unwrap();
    drop(store);
    let shown = e.ok(&["show", "00002", "--mentions"]);
    assert_eq!(shown["description"], body);
    assert_eq!(
        shown["mentions"]["description"],
        json!([
            {"start": 19, "end": 25, "id": "004kq", "resolved": true}
        ])
    );
}

#[test]
fn exact_issue_and_repository_contracts_distinguish_duplicate_basenames() {
    let e = Env::with_install(false);
    let a = git_checkout(&e.dir.path().join("a/api"));
    let b = git_checkout(&e.dir.path().join("b/api"));
    let a = a.to_str().unwrap();
    let b = b.to_str().unwrap();
    let global = e.ok(&["whoami"]);
    assert!(global.get("repository").is_some_and(Value::is_null));
    for removed in ["dir", "user_dir", "prefix", "root"] {
        assert!(global.get(removed).is_none());
    }
    assert_eq!(global["home"], json!(e.trk_dir().canonicalize().unwrap()));
    let configured = e.ok(&["whoami", "--repo", a]);
    assert!(
        configured["repository"]
            .get("id")
            .is_some_and(Value::is_null)
    );
    assert_eq!(configured["repository"]["primary_root"], a);
    assert_eq!(configured["context"]["repository_root"], a);
    assert_eq!(e.ok(&["repo", "list"]), json!([]));
    let create = |id, repo| {
        let mut args = vec![
            "create",
            id,
            "--id",
            id,
            "--type",
            "research",
            "--field",
            "question=why",
            "--field",
            "scope=what",
        ];
        if let Some(repo) = repo {
            args.extend(["--repo", repo]);
        }
        e.ok(&args)
    };
    let personal = create("00000", None);
    let left = create("00001", Some(a));
    let right = create("00002", Some(b));
    assert!(personal.get("repository").is_some_and(Value::is_null));
    assert_ne!(left["repository"]["id"], right["repository"]["id"]);
    for (issue, root, id) in [(&left, a, "00001"), (&right, b, "00002")] {
        assert_eq!(issue["id"], id);
        assert_eq!(issue["repository"]["primary_root"], root);
        assert_eq!(
            e.ok(&["whoami", "--repo", root])["repository"],
            issue["repository"]
        );
    }
    let stream = e
        .cmd()
        .args([
            "list",
            "repo=none",
            "--fields",
            "id,repository",
            "--format",
            "jsonl",
        ])
        .output()
        .unwrap();
    assert!(stream.status.success(), "{stream:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&stream.stdout).unwrap(),
        json!({"id": "00000", "repository": null})
    );
    let snapshot = e.ok(&["dashboard"]);
    for issue in [personal, left, right] {
        let id = issue["id"].as_str().unwrap();
        let row = snapshot["issues"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap();
        assert_eq!(row.get("repository"), issue.get("repository"));
    }
    let pretty = e
        .cmd()
        .args([
            "list",
            "--fields",
            "id,repository",
            "--format",
            "pretty",
            "--no-color",
        ])
        .output()
        .unwrap();
    assert!(pretty.status.success(), "{pretty:?}");
    let text = String::from_utf8(pretty.stdout).unwrap();
    assert!(
        text.lines()
            .any(|line| line.contains("00001") && line.contains(a)),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|line| line.contains("00002") && line.contains(b)),
        "{text}"
    );
}

#[test]
fn shell_completion_uses_installation_ids_without_enabling_partial_lookup() {
    let e = Env::new();
    e.create(&["First", "--id", "004kq"]);
    e.create(&["Second", "--id", "004kr"]);
    e.create(&["Other", "--id", "104kq"]);
    let cwd = git_checkout(&e.dir.path().join("other/repo"));
    let complete = |args: &[&str]| {
        let out = e
            .cmd()
            .current_dir(&cwd)
            .env("COMPLETE", "bash")
            .env("_CLAP_COMPLETE_INDEX", (args.len() - 1).to_string())
            .env("_CLAP_IFS", "\n")
            .arg("--")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    for args in [
        &["trk", "show", "004k"][..],
        &["trk", "dep", "add", "104kq", "--blocks", "004k"],
    ] {
        assert_eq!(complete(args), "004kq\n004kr");
    }
    assert_eq!(complete(&["trk", "show", "../repo:004k"]), "");
    e.err(&["show", "004k"], 3, "not_found");
}
