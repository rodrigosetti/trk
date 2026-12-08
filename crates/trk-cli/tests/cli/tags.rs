use super::*;

fn projects() -> [Env; 2] {
    [Env::named(), Env::with_install(false)]
}

#[test]
fn tag_catalog_defaults_empty_and_ignores_user_tags() {
    for e in projects() {
        assert_eq!(e.ok(&["tag", "list"]), json!([]));
        std::fs::create_dir_all(e.user_dir()).unwrap();
        let config: toml::Value =
            toml::from_str(&std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap())
                .unwrap();
        let schema = if config.get("schema").is_some() {
            "schema = 2\n"
        } else {
            ""
        };
        std::fs::write(
            e.user_dir().join("config.toml"),
            format!("{schema}[tags]\nuser-only = 'Not project approved'\n"),
        )
        .unwrap();
        assert_eq!(e.ok(&["tag", "list"]), json!([]));
        e.cmd()
            .args(["--format", "pretty", "--no-color", "tag", "list"])
            .assert()
            .success()
            .stdout("no tags\n");
    }
}

#[test]
fn tag_catalog_lists_sorted_literal_multiline_descriptions() {
    for e in projects() {
        let path = e.trk_dir().join("config.toml");
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str(
            "\n[tags]\nvisual-proof = '''\nVerify the surface.\nKeep {{ missing }} {% include 'missing' %} $(touch evaluated) literal.\n'''\nmeasure-first = '  Measure before optimizing.  '\n",
        );
        std::fs::write(&path, text).unwrap();
        let expected = json!([
            {"name": "measure-first", "description": "  Measure before optimizing.  "},
            {"name": "visual-proof", "description": "Verify the surface.\nKeep {{ missing }} {% include 'missing' %} $(touch evaluated) literal.\n"}
        ]);
        assert_eq!(e.ok(&["tag", "list"]), expected);
        assert_eq!(e.ok(&["tag", "list"]), expected);
        let output = e
            .cmd()
            .args(["--format", "pretty", "--no-color", "tag", "list"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let pretty = String::from_utf8(output.stdout).unwrap();
        assert!(pretty.contains("NAME") && pretty.contains("DESCRIPTION"));
        assert!(pretty.find("measure-first").unwrap() < pretty.find("visual-proof").unwrap());
        assert!(pretty.contains("Verify the surface."));
        assert!(pretty.contains("{{ missing }} {% include 'missing' %} $(touch evaluated)"));
        assert!(!e.repo().join("evaluated").exists());
    }
}

#[test]
fn tag_catalog_rejects_invalid_names_types_and_blank_descriptions() {
    for e in projects() {
        let path = e.trk_dir().join("config.toml");
        let original = std::fs::read_to_string(&path).unwrap();
        for (input, diagnostic) in [
            ("tags = []", "[tags] must be a table"),
            ("tags = 'text'", "[tags] must be a table"),
            ("[tags]\n'Bad-name' = 'text'", "lowercase kebab-case"),
            ("[tags]\n'bad_name' = 'text'", "lowercase kebab-case"),
            ("[tags]\n'' = 'text'", "lowercase kebab-case"),
            ("[tags]\n'-bad' = 'text'", "lowercase kebab-case"),
            ("[tags]\n'bad-' = 'text'", "lowercase kebab-case"),
            ("[tags]\n'bad--name' = 'text'", "lowercase kebab-case"),
            ("[tags]\n'1bad' = 'text'", "lowercase kebab-case"),
            ("[tags]\n'café' = 'text'", "lowercase kebab-case"),
            (
                "[tags]\nvalid = 1",
                "tags.valid must be a nonblank instruction string",
            ),
            (
                "[tags]\nvalid = true",
                "tags.valid must be a nonblank instruction string",
            ),
            (
                "[tags]\nvalid = []",
                "tags.valid must be a nonblank instruction string",
            ),
            (
                "[tags]\nvalid = {}",
                "tags.valid must be a nonblank instruction string",
            ),
            (
                "[tags]\nvalid = ''",
                "tags.valid must be a nonblank instruction string",
            ),
            (
                "[tags]\nvalid = \" \\t\\n\"",
                "tags.valid must be a nonblank instruction string",
            ),
        ] {
            let text = if input.starts_with("[tags]") {
                format!("{original}\n{input}\n")
            } else {
                format!("{input}\n{original}")
            };
            std::fs::write(&path, text).unwrap();
            let output = e.cmd().args(["--json", "tag", "list"]).output().unwrap();
            assert!(!output.status.success(), "accepted {input}");
            let error: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(error["error"]["code"], "config_invalid", "{error}");
            let message = error["error"]["message"].as_str().unwrap();
            assert!(message.contains("config.toml"), "{message}");
            assert!(message.contains(diagnostic), "{input}: {message}");
        }
    }
}

fn configure_membership_tags(e: &Env) {
    let path = e.trk_dir().join("config.toml");
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("\n[tags]\nzulu = 'Verify {{ literal }}'\nalpha = 'Measure first'\n");
    std::fs::write(path, text).unwrap();
}

fn membership_create<'a>(schema2: bool, title: &'a str) -> Vec<&'a str> {
    let mut args = vec!["create", title];
    if schema2 {
        args.extend([
            "--type",
            "feature",
            "--field",
            "scope=Tags",
            "--field",
            "acceptance_criteria=Sets",
        ]);
    }
    args
}

#[test]
fn tag_membership_cli_is_atomic_sorted_and_exposed_to_clients() {
    for (index, e) in projects().into_iter().enumerate() {
        configure_membership_tags(&e);
        let plain = e.ok(&membership_create(index == 1, "Plain"));
        assert_eq!(plain["tags"], json!([]));
        let mut args = membership_create(index == 1, "Tagged");
        args.extend(["--tag", "zulu", "--tag", "alpha", "--tag", "zulu"]);
        let tagged = e.ok(&args);
        let id = tagged["id"].as_str().unwrap();
        let expected = json!(["alpha", "zulu"]);
        assert_eq!(tagged["tags"], expected);
        assert_eq!(e.ok(&["show", id])["tags"], expected);
        for command in ["list", "ready"] {
            let rows = e.ok(&[command]);
            assert_eq!(
                rows.as_array()
                    .unwrap()
                    .iter()
                    .find(|row| row["id"] == id)
                    .unwrap()["tags"],
                expected
            );
        }
        let dashboard = e.ok(&["dashboard"]);
        assert_eq!(
            dashboard["issues"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == id)
                .unwrap()["tags"],
            expected
        );
        assert_eq!(
            dashboard["tags"],
            json!({"alpha":"Measure first", "zulu":"Verify {{ literal }}"})
        );
        e.ok(&["edit", id, "--title", "Unrelated"]);
        assert_eq!(e.ok(&["show", id])["tags"], expected);
        let before = e.ok(&["log", id]);
        let error = e.err(
            &[
                "edit",
                id,
                "--title",
                "Must rollback",
                "--remove-tag",
                "zulu",
                "--add-tag",
                "unknown",
                "--add-tag",
                "alpha",
            ],
            4,
            "invalid_field",
        );
        assert_eq!(error["allowed"], expected);
        assert_eq!(e.ok(&["show", id])["title"], "Unrelated");
        assert_eq!(e.ok(&["show", id])["tags"], expected);
        assert_eq!(e.ok(&["log", id]), before);
        let mut invalid = membership_create(index == 1, "Must not exist");
        invalid.extend(["--tag", "alpha", "--tag", "unknown"]);
        assert_eq!(e.err(&invalid, 4, "invalid_field")["allowed"], expected);
        assert_eq!(e.ok(&["list"]).as_array().unwrap().len(), 2);

        let preview = e.ok(&["edit", id, "--remove-tag", "zulu", "--dry-run"]);
        assert_eq!(preview["tags"], json!(["alpha"]));
        assert_eq!(e.ok(&["show", id])["tags"], expected);
        assert_eq!(e.ok(&["log", id]), before);
        let mut preview_create = membership_create(index == 1, "Preview");
        preview_create.extend(["--tag", "zulu", "--dry-run"]);
        assert_eq!(e.ok(&preview_create)["tags"], json!(["zulu"]));
        assert_eq!(e.ok(&["list"]).as_array().unwrap().len(), 2);
        e.ok(&["edit", id, "--remove-tag", "zulu", "--remove-tag", "zulu"]);
        assert_eq!(e.ok(&["show", id])["tags"], json!(["alpha"]));
        e.ok(&["edit", id, "--add-tag", "zulu", "--add-tag", "zulu"]);
        assert_eq!(e.ok(&["show", id])["tags"], expected);
        let before_removal = e.ok(&["dashboard"]);
        e.set_config("zulu = 'Verify {{ literal }}'", "");
        let removed = e.ok(&["dashboard"]);
        assert_ne!(removed["etag"], before_removal["etag"]);
        assert_eq!(removed["tags"], json!({"alpha":"Measure first"}));
        assert_eq!(e.ok(&["show", id])["tags"], expected);
        e.ok(&["edit", id, "--remove-tag", "zulu"]);
        assert_eq!(e.ok(&["show", id])["tags"], json!(["alpha"]));
        e.ok(&["edit", id, "--clear-tags", "--dry-run"]);
        assert_eq!(e.ok(&["show", id])["tags"], json!(["alpha"]));
        e.ok(&["edit", id, "--clear-tags"]);
        assert_eq!(e.ok(&["show", id])["tags"], json!([]));
        let history = e.ok(&["log", id]);
        assert!(
            history
                .as_array()
                .unwrap()
                .iter()
                .any(|event| event["payload"]["changes"]["tags"]
                    == json!({"from":["alpha"],"to":[]}))
        );
        for flags in [
            vec!["--clear-tags", "--add-tag", "alpha"],
            vec!["--clear-tags", "--remove-tag", "alpha"],
        ] {
            e.cmd().args(["edit", id]).args(flags).assert().code(2);
        }
    }
}

fn tag_section(briefing: &Value) -> &str {
    briefing
        .as_str()
        .unwrap()
        .split_once("\n\n## Tag instructions")
        .unwrap()
        .1
}

#[test]
fn tag_briefings_share_literal_sorted_snapshot_across_preview_and_prepared_launch() {
    for (index, e) in projects().into_iter().enumerate() {
        let agent = if index == 0 {
            "implementer"
        } else {
            "std.agents.implementer"
        };
        let created = e.ok(&membership_create(index == 1, "Tag briefing"));
        let id = created["id"].as_str().unwrap();
        let before = e.ok(&["agent", "preview", agent, "--issue", id]);
        configure_membership_tags(&e);
        let path = e.trk_dir().join("config.toml");
        let config = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            format!("{config}unused = 'Never include this rule'\n"),
        )
        .unwrap();
        let untagged = e.ok(&["agent", "preview", agent, "--issue", id]);
        assert_eq!(before["briefing"], untagged["briefing"]);
        e.ok(&["edit", id, "--add-tag", "zulu", "--add-tag", "alpha"]);
        let preview = e.ok(&["agent", "preview", agent, "--issue", id]);
        let dry = e.ok(&["run", id, "--dry-run"]);
        let expected = "\n\n### alpha\n\nMeasure first\n\n### zulu\n\nVerify {{ literal }}";
        assert_eq!(tag_section(&preview["briefing"]), expected);
        assert_eq!(tag_section(&dry["briefing"]), expected);
        let prepared = e.ok(&["run", id, "--print"]);
        assert_eq!(tag_section(&prepared["briefing"]), expected);
        let briefing_path = std::fs::read_dir(e.trk_dir().join("sessions"))
            .unwrap()
            .map(|entry| entry.unwrap().path().join("briefing.md"))
            .find(|path| path.is_file())
            .unwrap();
        let saved = std::fs::read_to_string(&briefing_path).unwrap();
        assert_eq!(saved, prepared["briefing"].as_str().unwrap());
        e.set_config(
            "alpha = 'Measure first'",
            "alpha = '''  Updated literal {% include 'missing' %}\n'''",
        );
        let next = e.ok(&["agent", "preview", agent, "--issue", id]);
        assert_eq!(
            tag_section(&next["briefing"]),
            "\n\n### alpha\n\n  Updated literal {% include 'missing' %}\n\n\n### zulu\n\nVerify {{ literal }}"
        );
        assert_eq!(std::fs::read_to_string(&briefing_path).unwrap(), saved);
        let mut args = membership_create(index == 1, "Next launch");
        args.extend(["--tag", "alpha", "--tag", "zulu"]);
        let next_issue = e.ok(&args);
        let next_launch = e.ok(&["run", next_issue["id"].as_str().unwrap(), "--dry-run"]);
        assert_eq!(
            tag_section(&next_launch["briefing"]),
            tag_section(&next["briefing"])
        );
        let capture = e.dir.path().join("launched-briefing.md");
        let adapter = if index == 0 {
            json!({"harness": {"capture": {
                "command": "/bin/sh",
                "args": ["-c", "cp \"$1\" \"$2\"", "capture", "{{ briefing_file }}", capture],
                "builtin_tools": {"read-only": []}
            }}})
        } else {
            json!({"harnesses": {"capture": {
                "extends": "std.harnesses.omp",
                "command": "/bin/sh",
                "args": [],
                "args_json": serde_json::to_string(&json!(["-c", "cp \"$1\" \"$2\"", "capture", "{{ briefing_file }}", capture])).unwrap(),
                "model_args": [],
                "tool_policy": {"unrestricted": [], "allow": [], "deny": [], "none": []},
                "env": {},
                "files": {"{{ briefing_file }}": "{{ briefing }}"},
                "briefing": "arg"
            }}})
        };
        let config = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            format!("{config}\n{}", toml::to_string(&adapter).unwrap()),
        )
        .unwrap();
        let harness = if index == 0 {
            "capture"
        } else {
            "harnesses.capture"
        };
        let launched = e.ok(&[
            "run",
            next_issue["id"].as_str().unwrap(),
            "--harness",
            harness,
            "--foreground",
        ]);
        assert_eq!(launched["exit_code"], 0);
        let delivered = json!(std::fs::read_to_string(capture).unwrap());
        assert_eq!(
            tag_section(&delivered),
            tag_section(&next_launch["briefing"])
        );
    }
}

#[test]
fn missing_assigned_tag_fails_before_claim_or_session_preparation() {
    for (index, e) in projects().into_iter().enumerate() {
        let agent = if index == 0 {
            "implementer"
        } else {
            "std.agents.implementer"
        };
        configure_membership_tags(&e);
        let mut args = membership_create(index == 1, "Missing definition");
        args.extend(["--tag", "alpha", "--tag", "zulu"]);
        let created = e.ok(&args);
        let id = created["id"].as_str().unwrap();
        e.set_config("alpha = 'Measure first'\n", "");
        for args in [
            vec!["agent", "preview", agent, "--issue", id],
            vec!["run", id, "--dry-run"],
            vec!["run", id, "--print"],
            vec!["run", id],
        ] {
            let (status, envelope) = e.run(&args);
            assert_ne!(status, 0, "{args:?}");
            let error = &envelope["error"];
            assert_eq!(error["code"], "config_invalid");
            assert!(error["message"].as_str().unwrap().contains("alpha"));
            let hint = error["hint"].as_str().unwrap();
            assert!(hint.contains(&format!("trk edit {id} --remove-tag alpha")));
            assert!(hint.contains("restore") && hint.contains(".trk/config.toml"));
            let issue = e.ok(&["show", id, "--with", "claims"]);
            assert_eq!(issue["state"], "open");
            assert!(issue["claims"].as_array().unwrap().is_empty());
            assert!(issue["runs"].as_array().unwrap().is_empty());
            assert!(!e.trk_dir().join("worktrees").join(id).exists());
            assert!(!e.trk_dir().join("sessions").exists());
        }
    }
}

#[test]
fn tag_queries_match_exact_stored_membership_including_removed_definitions() {
    let e = Env::new();
    let path = e.trk_dir().join("config.toml");
    let original = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        format!(
            "{original}\n[tags]\na = 'Description only'\nb = 'a'\naa = 'Prefix'\nme = 'Literal'\n"
        ),
    )
    .unwrap();
    let a = e.create(&["A", "--tag", "a"]);
    let b = e.create(&["B", "--tag", "b"]);
    let both = e.create(&["Both", "--tag", "a", "--tag", "b"]);
    let neither = e.create(&["Neither"]);
    let prefix = e.create(&["Prefix", "--tag", "aa"]);
    let literal = e.create(&["Literal", "--tag", "me"]);
    // Definitions are not needed to query historical membership.
    std::fs::write(&path, original).unwrap();
    assert_eq!(e.ok(&["tag", "list"]), json!([]));
    for command in ["list", "ready"] {
        for (query, expected) in [
            ("tag=a", vec![a.clone(), both.clone()]),
            ("tag=a tag=b", vec![both.clone()]),
            ("tag in (a,b)", vec![a.clone(), b.clone(), both.clone()]),
            ("tag in (a,a,b)", vec![a.clone(), b.clone(), both.clone()]),
            (
                "tag!=a",
                vec![b.clone(), neither.clone(), prefix.clone(), literal.clone()],
            ),
            (
                "NOT tag=a",
                vec![b.clone(), neither.clone(), prefix.clone(), literal.clone()],
            ),
            ("tag=\"\"", vec![neither.clone()]),
            (
                "tag!=\"\"",
                vec![
                    a.clone(),
                    b.clone(),
                    both.clone(),
                    prefix.clone(),
                    literal.clone(),
                ],
            ),
            (
                "NOT tag=\"\"",
                vec![
                    a.clone(),
                    b.clone(),
                    both.clone(),
                    prefix.clone(),
                    literal.clone(),
                ],
            ),
            ("NOT tag!=\"\"", vec![neither.clone()]),
            (
                "tag in (a,\"\")",
                vec![a.clone(), both.clone(), neither.clone()],
            ),
            ("tag=me", vec![literal.clone()]),
            ("tag=A", vec![]),
            ("tag=a*", vec![]),
            ("tag=Description", vec![]),
            ("tag=missing", vec![]),
        ] {
            let rows = e.ok(&[command, query, "--fields", "id"]);
            let mut actual = rows
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>();
            let mut expected = expected;
            actual.sort();
            expected.sort();
            assert_eq!(actual, expected, "{command} {query}");
        }
        for query in ["tag~a", "tag<a", "tag<=a", "tag>a", "tag>=a"] {
            e.err(&[command, query], 2, "bad_query");
        }
    }
}
