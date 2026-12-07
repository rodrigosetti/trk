use super::*;
use std::fs::File;
use std::io::Read;
use std::os::fd::FromRawFd;

#[test]
fn configured_default_type_drives_create_editor_and_whoami() {
    let e = Env::new();
    e.set_config("default_type = \"change\"", "default_type = \"task\"");
    std::fs::write(
        e.trk_dir().join("types/task.toml"),
        "name = \"task\"\ndescription = \"Project task\"\nagent = \"implementer\"\n",
    )
    .unwrap();
    std::fs::remove_file(e.trk_dir().join("types/change.toml")).unwrap();

    assert_eq!(e.ok(&["whoami"])["default_type"], "task");
    let id = e.create(&["Use the project default"]);
    let issue = e.ok(&["show", &id]);
    assert_eq!(issue["type"], "task");
    assert_eq!(issue["routing"]["agent"], "implementer");
    let explicit = e.create(&["Use an explicit type", "--type", "research"]);
    assert_eq!(e.ok(&["show", &explicit])["type"], "research");

    // Both input and output must be terminals to enter the create editor.
    let mut master = -1;
    let mut slave = -1;
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut::<libc::termios>(),
                std::ptr::null_mut::<libc::winsize>(),
            )
        },
        0
    );
    let _master = unsafe { File::from_raw_fd(master) };
    let slave = unsafe { File::from_raw_fd(slave) };
    let editor = e.dir.path().join("editor.sh");
    let capture = e.dir.path().join("template.md");
    std::fs::write(
        &editor,
        "cp \"$1\" \"$CAPTURE\"\nsed 's/title    = \"\"/title    = \"From editor\"/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"\n",
    )
    .unwrap();
    let output = StdCommand::new(assert_cmd::cargo::cargo_bin("trk"))
        .current_dir(e.repo())
        .env("HOME", e.dir.path().join("home"))
        .env("TRK_USER_DIR", e.user_dir())
        .env("TRK_ACTOR", "human:alice@example.com")
        .env("TRK_NOW", "2026-11-20T10:00:00Z")
        .env_remove("TRK_DIR")
        .env_remove("TRK_FORMAT")
        .env_remove("VISUAL")
        .env("EDITOR", format!("sh {}", editor.display()))
        .env("CAPTURE", &capture)
        .args(["--json", "create"])
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let template = std::fs::read_to_string(capture).unwrap();
    let front = template
        .strip_prefix("+++\n")
        .unwrap()
        .split_once("\n+++")
        .unwrap()
        .0;
    let fields: toml::Table = toml::from_str(front).unwrap();
    assert_eq!(fields["type"].as_str(), Some("task"));
    let edited = e.ok(&["list", "title=\"From editor\""]);
    assert_eq!(edited[0]["title"], "From editor");
    assert_eq!(edited[0]["type"], "task");
}

fn run_editor(e: &Env, args: &[&str], script: &str) -> std::process::Output {
    let mut master = -1;
    let mut slave = -1;
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut::<libc::termios>(),
                std::ptr::null_mut::<libc::winsize>(),
            )
        },
        0
    );
    let mut master = unsafe { File::from_raw_fd(master) };
    // Structured content includes catalog provenance and can fill the PTY.
    // Drain it while the CLI runs, just as a real terminal would.
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = master.read_to_end(&mut bytes);
        bytes
    });
    let slave = unsafe { File::from_raw_fd(slave) };
    let editor = e.dir.path().join("type-editor.sh");
    std::fs::write(&editor, script).unwrap();
    let mut output = StdCommand::new(assert_cmd::cargo::cargo_bin("trk"))
        .current_dir(e.repo())
        .env("HOME", e.dir.path().join("home"))
        .env("TRK_USER_DIR", e.user_dir())
        .env("TRK_TEST_BIN", assert_cmd::cargo::cargo_bin("trk"))
        .env("TRK_ACTOR", "human:alice@example.com")
        .env("TRK_NOW", "2026-11-20T10:00:00Z")
        .env_remove("TRK_DIR")
        .env_remove("TRK_FORMAT")
        .env_remove("VISUAL")
        .env("EDITOR", format!("sh {}", editor.display()))
        .env("CAPTURE", e.dir.path().join("type-editor-capture.md"))
        .env("EDITED", e.dir.path().join("type-editor-ran"))
        .arg("--json")
        .args(args)
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave))
        .output()
        .unwrap();
    output.stdout = reader.join().unwrap();
    output
}

fn assert_unknown_type(error: &Value, allowed: &[String]) {
    assert_eq!(error["code"], "invalid_field");
    let mut actual: Vec<String> = serde_json::from_value(error["allowed"].clone()).unwrap();
    actual.sort();
    assert_eq!(actual, allowed);
    let hint = error["hint"].as_str().unwrap();
    assert!(hint.contains("project's .trk/") && hint.contains("user config directory"));
}

fn project_types(e: &Env) -> Vec<String> {
    let mut types: Vec<String> = std::fs::read_dir(e.trk_dir().join("types"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
        .map(|path| path.file_stem().unwrap().to_str().unwrap().to_owned())
        .collect();
    types.sort();
    types
}

#[test]
fn unknown_type_is_rejected_on_create_and_explicit_edit() {
    let e = Env::new();
    let allowed = project_types(&e);
    let error = e.err(
        &["create", "Unknown type", "--type", "not-a-project-type"],
        4,
        "invalid_field",
    );
    assert_unknown_type(&error, &allowed);
    assert_eq!(e.ok(&["list"]), json!([]));

    let id = e.create(&["Original title"]);
    let before = e.ok(&["show", &id]);
    let error = e.err(
        &[
            "edit",
            &id,
            "--type",
            "not-a-project-type",
            "--title",
            "Must not save",
        ],
        4,
        "invalid_field",
    );
    assert_unknown_type(&error, &allowed);
    assert_eq!(e.ok(&["show", &id]), before);

    std::fs::write(
        e.trk_dir().join("types/project-task.toml"),
        "name = \"project-task\"\ndescription = \"Custom project task\"\nagent = \"implementer\"\n",
    )
    .unwrap();
    let custom = e.create(&["Custom task", "--type", "project-task"]);
    assert_eq!(e.ok(&["show", &custom])["type"], "project-task");
    e.ok(&["edit", &id, "--type", "project-task"]);
    assert_eq!(e.ok(&["show", &id])["type"], "project-task");
}

#[test]
fn removed_type_remains_readable_and_editable_without_changing_type() {
    let e = Env::new();
    let id = e.create(&["Legacy issue", "--type", "research"]);
    std::fs::remove_file(e.trk_dir().join("types/research.toml")).unwrap();
    assert_eq!(e.ok(&["show", &id])["type"], "research");
    let listed = e.ok(&["list"]);
    assert_eq!(listed[0]["id"], id);
    assert_eq!(listed[0]["type"], "research");
    e.ok(&["edit", &id, "--title", "Retitled legacy issue"]);
    assert_eq!(e.ok(&["show", &id])["title"], "Retitled legacy issue");

    let output = run_editor(
        &e,
        &["edit", &id],
        "if [ -e \"$EDITED\" ]; then exit 1; fi\ntouch \"$EDITED\"\nsed 's/Retitled legacy issue/Editor legacy title/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"\n",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let issue = e.ok(&["show", &id]);
    assert_eq!(issue["title"], "Editor legacy title");
    assert_eq!(issue["type"], "research");
    let error = e.err(&["edit", &id, "--type", "research"], 4, "invalid_field");
    assert_unknown_type(&error, &project_types(&e));
}

#[test]
fn editor_create_and_edit_reject_changed_unknown_type() {
    for creating in [true, false] {
        let e = Env::new();
        let id = if creating {
            None
        } else {
            Some(e.create(&["Original title"]))
        };
        let before = id.as_ref().map(|id| e.ok(&["show", id]));
        let args = match id.as_deref() {
            Some(id) => vec!["edit", id],
            None => vec!["create"],
        };
        let output = run_editor(
            &e,
            &args,
            "if [ -e \"$EDITED\" ]; then cp \"$1\" \"$CAPTURE\"; exit 1; fi\ntouch \"$EDITED\"\nsed -e 's/^title    = .*/title    = \"Unknown editor type\"/' -e 's/^type     = .*/type     = \"not-a-project-type\"/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"\n",
        );
        assert!(!output.status.success());
        let retry = std::fs::read_to_string(e.dir.path().join("type-editor-capture.md"))
            .expect("invalid editor type should reopen the editor with validation errors");
        assert!(retry.contains("# error:"), "{retry}");
        assert!(retry.contains("not-a-project-type"), "{retry}");
        assert!(
            retry.contains("project's .trk/") && retry.contains("user config directory"),
            "{retry}"
        );
        match id {
            Some(id) => assert_eq!(e.ok(&["show", &id]), before.unwrap()),
            None => assert_eq!(e.ok(&["list"]), json!([])),
        }
    }
}

#[test]
fn epic_editor_assigns_preserves_archived_membership_and_clears() {
    let e = Env::new();
    e.ok(&["epic", "create", "session-safety"]);
    let output = run_editor(
        &e,
        &["create"],
        "cat > \"$1\" <<'EOF'\n+++\ntitle = \"Editor epic\"\npriority = \"P2\"\ntype = \"change\"\nepic = \"session-safety\"\n+++\nCreated through editor.\nEOF\n",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let issue = e.ok(&["list", "title=\"Editor epic\""]);
    let id = issue[0]["id"].as_str().unwrap();
    assert_eq!(e.ok(&["show", id])["epic"], "session-safety");
    e.ok(&["epic", "archive", "session-safety"]);
    let output = run_editor(&e, &["edit", id], "exit 0\n");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(e.ok(&["show", id])["epic"], "session-safety");
    let output = run_editor(
        &e,
        &["edit", id],
        "cat > \"$1\" <<'EOF'\n+++\ntitle = \"Editor epic\"\npriority = \"P2\"\ntype = \"change\"\nepic = \"\"\n+++\nCleared through editor.\nEOF\n",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(e.ok(&["show", id])["epic"], Value::Null);
}

#[test]
fn difficulty_editor_creates_changes_preserves_and_clears() {
    let e = Env::new();
    let output = run_editor(
        &e,
        &["create", "--difficulty", "small"],
        "sed 's/^title    = .*/title = \"Editor difficulty\"/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"\n",
    );
    assert!(output.status.success(), "{output:?}");
    let issues = e.ok(&["list"]);
    let id = issues[0]["id"].as_str().unwrap();
    assert_eq!(e.ok(&["show", id])["difficulty"], "small");
    for (script, expected) in [
        ("exit 0\n", json!("small")),
        (
            "sed 's/^difficulty = .*/difficulty = \"hard\"/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"\n",
            json!("hard"),
        ),
        (
            "sed 's/^difficulty = .*/difficulty = \"\"/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"\n",
            Value::Null,
        ),
        (
            "sed 's/^difficulty = .*/difficulty = \"standard\"/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"\n",
            json!("standard"),
        ),
        (
            "sed '/^difficulty = /d' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"\n",
            Value::Null,
        ),
    ] {
        let output = run_editor(&e, &["edit", id], script);
        assert!(output.status.success(), "{output:?}");
        let issue = e.ok(&["show", id]);
        assert_eq!(issue.get("difficulty"), Some(&expected));
        assert_eq!(issue["priority"], "P2");
    }
    let log = e.ok(&["log", id]);
    let events: Vec<_> = log
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["op"] == "create" || event["op"] == "set")
        .collect();
    assert_eq!(events.len(), 5); // Unchanged editor saves do not add events.
    assert!(
        events
            .iter()
            .all(|event| event["actor"] == "human:alice@example.com")
    );
    assert_eq!(events[0]["payload"]["difficulty"], "small");
    assert_eq!(
        events[4]["payload"]["changes"]["difficulty"],
        json!({"from": "standard", "to": null})
    );
}

#[test]
fn difficulty_editor_rejects_invalid_create_and_edit_atomically() {
    for creating in [true, false] {
        let e = Env::new();
        let id = if creating {
            None
        } else {
            Some(e.create(&["Original", "--difficulty", "hard"]))
        };
        let before = id.as_ref().map(|id| e.ok(&["show", id, "--with", "all"]));
        let args = match id.as_deref() {
            Some(id) => vec!["edit", id],
            None => vec!["create"],
        };
        let output = run_editor(
            &e,
            &args,
            "if [ -e \"$EDITED\" ]; then cp \"$1\" \"$CAPTURE\"; exit 1; fi\ntouch \"$EDITED\"\nsed -e 's/^title    = .*/title = \"Must not save\"/' -e 's/^difficulty = .*/difficulty = \"impossible\"/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"\n",
        );
        assert!(!output.status.success());
        let retry = std::fs::read_to_string(e.dir.path().join("type-editor-capture.md")).unwrap();
        assert!(
            retry.contains("# error:") && retry.contains("impossible"),
            "{retry}"
        );
        match id {
            Some(id) => assert_eq!(e.ok(&["show", &id, "--with", "all"]), before.unwrap()),
            None => assert_eq!(e.ok(&["list"]), json!([])),
        }
    }
}

fn section_doc(title: &str, issue_type: &str, answers: &[(&str, &str)], body: &str) -> String {
    let mut doc = format!("+++\ntitle = \"{title}\"\npriority = \"P2\"\ntype = \"{issue_type}\"\n");
    for (name, text) in answers {
        doc.push_str(&format!(
            "[[fields]]\nname = \"{name}\"\ntext = '''\n{text}'''\n"
        ));
    }
    doc.push_str(&format!("+++\n{body}"));
    doc
}

fn write_editor_doc(doc: &str) -> String {
    format!("cat > \"$1\" <<'TRK_DOC'\n{doc}\nTRK_DOC\n")
}

fn captured_front(e: &Env, suffix: &str) -> toml::Table {
    let text =
        std::fs::read_to_string(e.dir.path().join(format!("type-editor-capture.md{suffix}")))
            .unwrap();
    // Fixtures with +++ inside text use the closing delimiter followed by EOF.
    let front = text
        .strip_prefix("+++\n")
        .unwrap()
        .rsplit_once("\n+++")
        .unwrap()
        .0;
    toml::from_str(front).unwrap()
}

#[test]
fn sections_editor_files_corrects_missing_and_blank_then_reopens_saved_answers() {
    let e = Env::with_install(false);
    let scope = "  first line\n\n+++\n# error: authored text\nsecond=value  \n";
    let blank = section_doc(
        "Filed in editor",
        "change",
        &[("scope", scope), ("acceptance_criteria", " \n")],
        "",
    );
    let missing = section_doc("Filed in editor", "change", &[("scope", scope)], "");
    let valid = section_doc(
        "Filed in editor",
        "change",
        &[
            ("scope", scope),
            ("acceptance_criteria", "observable\nresult"),
        ],
        "",
    );
    let script = format!(
        "case \"$(cat \"$EDITED\" 2>/dev/null)\" in\n\
         '') cp \"$1\" \"$CAPTURE\"; echo 1 > \"$EDITED\"\n{};;\n\
         1) cp \"$1\" \"$CAPTURE.blank\"; echo 2 > \"$EDITED\"\n{};;\n\
         2) cp \"$1\" \"$CAPTURE.missing\"; echo 3 > \"$EDITED\"\n\
         \"$TRK_TEST_BIN\" --json list > \"$CAPTURE.atomic\"\n{};;\n\
         *) exit 1;;\nesac\n",
        write_editor_doc(&blank),
        write_editor_doc(&missing),
        write_editor_doc(&valid),
    );
    let output = run_editor(&e, &["create"], &script);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let initial = captured_front(&e, "");
    let fields = initial["fields"].as_array().unwrap();
    assert_eq!(fields[0]["name"].as_str(), Some("scope"));
    assert_eq!(fields[1]["name"].as_str(), Some("acceptance_criteria"));
    for (suffix, expected) in [
        (".blank", "# error: blank: acceptance_criteria"),
        (".missing", "# error: missing: acceptance_criteria"),
    ] {
        let text =
            std::fs::read_to_string(e.dir.path().join(format!("type-editor-capture.md{suffix}")))
                .unwrap();
        assert!(text.contains(expected), "{text}");
        assert!(text.contains("# error: authored text"), "{text}");
    }
    let atomic: Value = serde_json::from_slice(
        &std::fs::read(e.dir.path().join("type-editor-capture.md.atomic")).unwrap(),
    )
    .unwrap();
    assert_eq!(atomic["data"], json!([]));
    let listed = e.ok(&["list"]);
    let id = listed[0]["id"].as_str().unwrap();
    let saved = e.ok(&["show", id]);
    assert_eq!(saved["content"]["answers"]["scope"], scope);
    assert_eq!(
        saved["content"]["answers"]["acceptance_criteria"],
        "observable\nresult"
    );
    let output = run_editor(
        &e,
        &["edit", id],
        "cp \"$1\" \"$CAPTURE\"\nsed 's/Filed in editor/Reopened in editor/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"\n",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reopened = captured_front(&e, "");
    assert_eq!(reopened["fields"][0]["text"].as_str(), Some(scope));
    let edited = e.ok(&["show", id]);
    assert_eq!(edited["title"], "Reopened in editor");
    assert_eq!(edited["content"], saved["content"]);
}

#[test]
fn sections_editor_cancels_and_rejects_partial_edits() {
    let e = Env::with_install(false);
    let id = e.create(&[
        "Saved",
        "--field",
        "scope=original",
        "--field",
        "acceptance_criteria=retained",
    ]);
    let before = e.ok(&["show", &id]);
    for args in [vec!["create"], vec!["edit", &id]] {
        for script in ["exit 1\n", ": > \"$1\"\n"] {
            let output = run_editor(&e, &args, script);
            assert!(!output.status.success());
            assert_eq!(e.ok(&["show", &id]), before);
            assert_eq!(e.ok(&["list"]).as_array().unwrap().len(), 1);
        }
    }
    let invalid = section_doc(
        "Must not save",
        "change",
        &[("scope", "changed"), ("acceptance_criteria", "")],
        "",
    );
    let output = run_editor(
        &e,
        &["edit", &id],
        &format!(
            "if [ -e \"$EDITED\" ]; then cp \"$1\" \"$CAPTURE\"; exit 1; fi\ntouch \"$EDITED\"\n{}",
            write_editor_doc(&invalid)
        ),
    );
    assert!(!output.status.success());
    let retry = std::fs::read_to_string(e.dir.path().join("type-editor-capture.md")).unwrap();
    assert!(
        retry.contains("# error: blank: acceptance_criteria"),
        "{retry}"
    );
    assert_eq!(e.ok(&["show", &id]), before);
}

#[test]
fn sections_editor_type_changes_show_target_fields_and_retain_historical_text() {
    let e = Env::with_install(false);
    let id = e.create(&[
        "Change type",
        "--field",
        "scope=historical scope",
        "--field",
        "acceptance_criteria=historical criteria",
    ]);
    let valid = section_doc(
        "Changed type",
        "bug",
        &[
            ("how_to_reproduce", "trigger\nfailure"),
            ("testing_criteria", "no regression"),
        ],
        "",
    );
    let output = run_editor(
        &e,
        &["edit", &id],
        &format!(
            "if [ -e \"$EDITED\" ]; then cp \"$1\" \"$CAPTURE\"; \"$TRK_TEST_BIN\" --json show {} > \"$CAPTURE.atomic\"; {}exit 0; fi\n\
         touch \"$EDITED\"\nsed -e 's/type     = \"change\"/type     = \"bug\"/' -e 's/Change type/Draft title/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"\n",
            id,
            write_editor_doc(&valid)
        ),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let retry = std::fs::read_to_string(e.dir.path().join("type-editor-capture.md")).unwrap();
    assert!(
        retry.contains("# error: blank: how_to_reproduce, testing_criteria"),
        "{retry}"
    );
    assert!(
        retry.contains("# error: unknown: acceptance_criteria, scope"),
        "{retry}"
    );
    let atomic: Value = serde_json::from_slice(
        &std::fs::read(e.dir.path().join("type-editor-capture.md.atomic")).unwrap(),
    )
    .unwrap();
    assert_eq!(atomic["data"]["type"], "change");
    assert_eq!(atomic["data"]["title"], "Change type");
    let target = captured_front(&e, "");
    assert_eq!(target["type"].as_str(), Some("bug"));
    assert_eq!(target["title"].as_str(), Some("Draft title"));
    let fields = target["fields"].as_array().unwrap();
    for (index, name) in [
        "how_to_reproduce",
        "testing_criteria",
        "scope",
        "acceptance_criteria",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(fields[index]["name"].as_str(), Some(*name));
    }
    assert_eq!(fields[0]["text"].as_str(), Some(""));
    assert_eq!(fields[1]["text"].as_str(), Some(""));
    assert_eq!(fields[2]["text"].as_str(), Some("historical scope"));
    assert_eq!(fields[3]["text"].as_str(), Some("historical criteria"));
    let changed = e.ok(&["show", &id]);
    assert_eq!(changed["type"], "bug");
    assert_eq!(
        changed["content"]["fields"],
        json!(["how_to_reproduce", "testing_criteria"])
    );
    assert_eq!(
        changed["content"]["answers"]["how_to_reproduce"],
        "trigger\nfailure"
    );

    std::fs::remove_file(e.dir.path().join("type-editor-ran")).unwrap();
    let output = run_editor(
        &e,
        &["create", "--type", "bug"],
        &format!("cp \"$1\" \"$CAPTURE\"\n{}", write_editor_doc(&valid)),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let explicit = captured_front(&e, "");
    assert_eq!(
        explicit["fields"][0]["name"].as_str(),
        Some("how_to_reproduce")
    );
    assert_eq!(
        explicit["fields"][1]["name"].as_str(),
        Some("testing_criteria")
    );
}

#[test]
fn sections_editor_keeps_legacy_rules_and_preserves_body_during_conversion() {
    let e = Env::new();
    let id = e.create(&["Legacy", "-d", "historical\n\nmarkdown"]);
    std::fs::write(
        e.trk_dir().join("config.toml"),
        "schema = 2\nuse = 'std.compositions.local'\n[imports]\nstd = 'builtin:standard@1'\n",
    )
    .unwrap();
    let output = run_editor(
        &e,
        &["edit", &id],
        "cp \"$1\" \"$CAPTURE\"\nsed -e 's/Legacy/Legacy edited/' -e 's/historical/updated/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"\n",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!captured_front(&e, "").contains_key("fields"));
    let before = e.ok(&["show", &id]);
    assert_eq!(
        before["content"],
        json!({"kind": "legacy_description", "text": "updated\n\nmarkdown"})
    );
    let output = run_editor(
        &e,
        &["edit", &id],
        "if [ -e \"$EDITED\" ]; then cp \"$1\" \"$CAPTURE\"; exit 1; fi\ntouch \"$EDITED\"\nsed 's/type     = \"change\"/type     = \"bug\"/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"\n",
    );
    assert!(!output.status.success());
    let target = std::fs::read_to_string(e.dir.path().join("type-editor-capture.md")).unwrap();
    assert!(target.contains("updated\n\nmarkdown"), "{target}");
    assert_eq!(
        captured_front(&e, "")["fields"][0]["text"].as_str(),
        Some("")
    );
    assert_eq!(e.ok(&["show", &id]), before);
}

#[test]
fn sections_editor_type_change_with_shared_fields_preserves_answers() {
    let e = Env::with_install(false);
    let id = e.create(&[
        "Shared fields",
        "--field",
        "scope=preserved scope",
        "--field",
        "acceptance_criteria=preserved criteria",
    ]);
    let before = e.ok(&["show", &id]);
    let output = run_editor(
        &e,
        &["edit", &id],
        "if [ -e \"$EDITED\" ]; then exit 1; fi\ntouch \"$EDITED\"\nsed 's/type     = \"change\"/type     = \"feature\"/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"\n",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let changed = e.ok(&["show", &id]);
    assert_eq!(changed["type"], "feature");
    assert_eq!(changed["content"]["answers"], before["content"]["answers"]);
}

#[test]
fn sections_editor_complete_target_answers_save_on_first_editor_exit() {
    for creating in [true, false] {
        let e = Env::with_install(false);
        let id = if creating {
            None
        } else {
            Some(e.create(&[
                "Original",
                "--field",
                "scope=old scope",
                "--field",
                "acceptance_criteria=old criteria",
            ]))
        };
        let args = match id.as_deref() {
            Some(id) => vec!["edit", id],
            None => vec!["create"],
        };
        let valid = section_doc(
            "Complete target draft",
            "bug",
            &[
                ("how_to_reproduce", "trigger failure"),
                ("testing_criteria", "verify result"),
            ],
            "",
        );
        let output = run_editor(
            &e,
            &args,
            &format!(
                "if [ -e \"$EDITED\" ]; then exit 1; fi\ntouch \"$EDITED\"\n{}",
                write_editor_doc(&valid)
            ),
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let listed = e.ok(&["list"]);
        let saved = e.ok(&["show", listed[0]["id"].as_str().unwrap()]);
        assert_eq!(saved["type"], "bug");
        assert_eq!(saved["title"], "Complete target draft");
        assert_eq!(
            saved["content"]["answers"],
            json!({"how_to_reproduce": "trigger failure", "testing_criteria": "verify result"})
        );
    }
}

#[test]
fn sections_editor_create_type_change_and_default_use_target_list() {
    let e = Env::with_install(false);
    let valid = section_doc(
        "Target filing",
        "bug",
        &[
            ("how_to_reproduce", "reproduce"),
            ("testing_criteria", "verify"),
        ],
        "",
    );
    let output = run_editor(
        &e,
        &["create"],
        &format!(
            "if [ -e \"$EDITED\" ]; then cp \"$1\" \"$CAPTURE\"; {}exit 0; fi\n\
         touch \"$EDITED\"\nsed 's/type     = \"change\"/type     = \"bug\"/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"\n",
            write_editor_doc(&valid)
        ),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let target = captured_front(&e, "");
    assert_eq!(
        target["fields"][0]["name"].as_str(),
        Some("how_to_reproduce")
    );
    assert_eq!(
        target["fields"][1]["name"].as_str(),
        Some("testing_criteria")
    );
    assert_eq!(target["fields"][0]["text"].as_str(), Some(""));

    std::fs::write(e.trk_dir().join("config.toml"), "schema = 2\nuse = 'std.compositions.local'\n[imports]\nstd = 'builtin:standard@1'\n[issues]\ndefault_type = 'bug'\n").unwrap();
    let output = run_editor(
        &e,
        &["create"],
        &format!("cp \"$1\" \"$CAPTURE\"\n{}", write_editor_doc(&valid)),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let default = captured_front(&e, "");
    assert_eq!(default["type"].as_str(), Some("bug"));
    assert_eq!(
        default["fields"][0]["name"].as_str(),
        Some("how_to_reproduce")
    );
    assert_eq!(
        default["fields"][1]["name"].as_str(),
        Some("testing_criteria")
    );
}

#[test]
fn sections_editor_unrelated_edits_keep_snapshot_without_active_catalog() {
    let e = Env::new();
    let config = std::fs::read(e.trk_dir().join("config.toml")).unwrap();
    std::fs::write(
        e.trk_dir().join("config.toml"),
        "schema = 2\nuse = 'std.compositions.local'\n[imports]\nstd = 'builtin:standard@1'\n",
    )
    .unwrap();
    let id = e.create(&[
        "Historical fields",
        "--field",
        "scope=saved scope",
        "--field",
        "acceptance_criteria=saved criteria",
    ]);
    let before = e.ok(&["show", &id]);
    std::fs::write(e.trk_dir().join("config.toml"), config).unwrap();
    e.ok(&["edit", &id, "-p", "P1"]);
    let output = run_editor(
        &e,
        &["edit", &id],
        "sed 's/Historical fields/Historical title edited/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"\n",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let edited = e.ok(&["show", &id]);
    assert_eq!(edited["title"], "Historical title edited");
    assert_eq!(edited["priority"], "P1");
    assert_eq!(edited["content"], before["content"]);
}
