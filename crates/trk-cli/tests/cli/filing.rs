use super::*;

const REPRO: &str = "  First line\n\nsecond=value\n尾\n  ";

fn custom_catalog(e: &Env, fields: &str) {
    let config = include_str!("../../../../examples/config-v2/custom.toml").replace(
        "fields = [\"question\", \"scope\"]",
        &format!("fields = {fields}"),
    );
    std::fs::write(e.trk_dir().join("config.toml"), config).unwrap();
}

fn bug(e: &Env) -> String {
    e.create(&[
        "Separate title",
        "--type",
        "bug",
        "--field",
        &format!("how_to_reproduce={REPRO}"),
        "--field",
        "testing_criteria=@literal-not-a-file",
    ])
}

#[test]
fn filing_documented_follow_up_uses_standard_change_fields() {
    let e = Env::with_install(false);
    // A follow-up must select its intended type even when the project default differs.
    e.set_config("[claims]", "[issues]\ndefault_type = \"bug\"\n\n[claims]");
    assert_eq!(
        e.ok(&["fields", "--type", "change"])["fields"],
        json!(["scope", "acceptance_criteria"])
    );
    let id = e.create(&[
        "Add claim expiry coverage",
        "--type",
        "change",
        "--field",
        "scope=Cover expired claim handling in the CLI.",
        "--field",
        "acceptance_criteria=Expired claims become available; live claims remain owned.",
    ]);
    let issue = e.ok(&["show", &id]);
    assert_eq!(issue["type"], "change");
    assert_eq!(issue["title"], "Add claim expiry coverage");
    assert_eq!(
        issue["content"]["answers"],
        json!({
            "scope": "Cover expired claim handling in the CLI.",
            "acceptance_criteria": "Expired claims become available; live claims remain owned."
        })
    );
}

#[test]
fn filing_research_json_consumers_can_opt_into_full_detail() {
    let e = Env::with_install(false);
    let (code, routine) = e.run(&["fields", "--type", "research"]);
    assert_eq!(code, 0);
    assert_eq!(routine["schema_version"], trk_core::SCHEMA_VERSION);
    assert_eq!(
        routine["data"],
        json!({"type": "research", "repository": "optional", "fields": ["question", "scope"]})
    );
    let (code, mut detailed) = e.run(&["fields", "--type", "research", "--verbose"]);
    assert_eq!(code, 0);
    assert!(detailed["data"]["origin"]["lineage"].is_array());
    let detailed_bytes = serde_json::to_vec(&detailed).unwrap().len();
    detailed["data"].as_object_mut().unwrap().remove("origin");
    detailed["data"].as_object_mut().unwrap().remove("context");
    assert_eq!(detailed, routine);
    let jsonl = e
        .cmd()
        .args(["--format", "jsonl", "fields", "--type", "research"])
        .output()
        .unwrap();
    assert!(jsonl.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&jsonl.stdout).unwrap(),
        routine["data"]
    );
    println!(
        "research fields compact envelope bytes: detailed={detailed_bytes}, routine={}",
        serde_json::to_vec(&routine).unwrap().len()
    );
}

#[test]
fn filing_discovery_and_creation_use_explicit_and_effective_default_bug() {
    let e = Env::with_install(false);
    e.set_config("[claims]", "[issues]\ndefault_type = \"bug\"\n\n[claims]");
    let before = std::fs::read(e.trk_dir().join("trk.db")).unwrap();
    let fields = e.ok(&["fields", "--type", "bug"]);
    assert_eq!(e.ok(&["fields", "--repo", "."]), fields);
    assert_eq!(fields["type"], "bug");
    assert_eq!(
        fields["fields"],
        json!(["how_to_reproduce", "testing_criteria"])
    );
    assert!(fields.get("origin").is_none());
    let detailed = e.ok(&["fields", "--type", "bug", "--verbose"]);
    assert!(detailed["origin"].is_object());
    assert_eq!(detailed["fields"], fields["fields"]);
    let unknown = e.err(&["fields", "--type", "inactive"], 4, "invalid_field");
    assert!(
        unknown["allowed"]
            .as_array()
            .unwrap()
            .contains(&json!("bug"))
    );
    assert_eq!(std::fs::read(e.trk_dir().join("trk.db")).unwrap(), before);
    assert_eq!(e.ok(&["list"]), json!([]));
    assert_eq!(e.ok(&["log"]), json!([]));

    for explicit in [false, true] {
        let mut args = vec![
            "Exact title",
            "--field",
            "testing_criteria=@literal-not-a-file",
            "--field",
        ];
        let repro = format!("how_to_reproduce={REPRO}");
        args.push(&repro);
        if explicit {
            args.extend(["--type", "bug"]);
        }
        let id = e.create(&args);
        let issue = e.ok(&["show", &id, "--verbose"]);
        assert_eq!(issue["title"], "Exact title");
        assert_eq!(issue["type"], "bug");
        assert_eq!(issue["description"], "");
        assert_eq!(issue["content"]["fields"], fields["fields"]);
        assert_eq!(issue["content"]["origin"], detailed["origin"]);
        assert_eq!(issue["content"]["answers"]["how_to_reproduce"], REPRO);
        assert_eq!(
            issue["content"]["answers"]["testing_criteria"],
            "@literal-not-a-file"
        );
    }
}

#[test]
fn filing_uses_inherited_replaced_and_cleared_fields_for_explicit_and_default_types() {
    let e = Env::with_install(false);
    custom_catalog(&e, "[\"question\", \"scope\"]");
    let config = std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap()
        + r#"
[types.inherited]
extends = "types.investigation"
[types.replaced]
extends = "types.inherited"
fields = ["evidence"]
[types.cleared]
extends = "types.replaced"
fields = []
[routes.inherited]
type = "types.inherited"
agent = "agents.researcher"
workflow = "workflows.notes"
[routes.replaced]
type = "types.replaced"
agent = "agents.researcher"
workflow = "workflows.notes"
[routes.cleared]
type = "types.cleared"
agent = "agents.researcher"
workflow = "workflows.notes"
"#;
    for (issue_type, fields, answers, expected) in [
        (
            "inherited",
            json!(["question", "scope"]),
            vec![
                "--field",
                "scope=Independent scope",
                "--field",
                "question=Independent question",
            ],
            json!({"question": "Independent question", "scope": "Independent scope"}),
        ),
        (
            "replaced",
            json!(["evidence"]),
            vec!["--field", "evidence=Independent evidence"],
            json!({"evidence": "Independent evidence"}),
        ),
        ("cleared", json!([]), vec![], json!({})),
    ] {
        std::fs::write(
            e.trk_dir().join("config.toml"),
            config.replace(
                "default_type = \"investigation\"",
                &format!("default_type = \"{issue_type}\""),
            ),
        )
        .unwrap();
        let discovered = e.ok(&["fields", "--type", issue_type]);
        assert_eq!(e.ok(&["fields", "--repo", "."]), discovered);
        assert_eq!(discovered["fields"], fields);
        let detailed = e.ok(&["fields", "--type", issue_type, "--verbose"]);
        assert_eq!(detailed["fields"], fields);
        for explicit in [false, true] {
            let mut args = vec!["Author's title, not catalog metadata"];
            args.extend_from_slice(&answers);
            if explicit {
                args.extend(["--type", issue_type]);
            }
            let id = e.create(&args);
            let issue = e.ok(&["show", &id, "--verbose"]);
            assert_eq!(issue["title"], "Author's title, not catalog metadata");
            assert_eq!(issue["description"], "");
            assert_eq!(issue["type"], issue_type);
            assert_eq!(issue["content"]["fields"], fields);
            assert_eq!(issue["content"]["answers"], expected);
            assert_eq!(issue["content"]["origin"], detailed["origin"]);
        }
    }
}

#[test]
fn filing_routine_discovery_is_independent_of_provenance_depth() {
    let e = Env::with_install(false);
    custom_catalog(&e, "[\"question\", \"scope\"]");
    let base = std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap();
    let mut routine = None;
    let mut baseline_detail_bytes = 0;
    for depth in [1, 12] {
        let mut config = base.clone();
        let mut parent = "types.investigation".to_owned();
        for index in 0..depth {
            let name = format!("layer{index}");
            writeln!(config, "\n[types.{name}]\nextends = \"{parent}\"").unwrap();
            parent = format!("types.{name}");
        }
        writeln!(
            config,
            "\n[types.discovery]\nextends = \"{parent}\"\n\
             [routes.discovery]\ntype = \"types.discovery\"\n\
             agent = \"agents.researcher\"\nworkflow = \"workflows.notes\""
        )
        .unwrap();
        std::fs::write(e.trk_dir().join("config.toml"), config).unwrap();
        let current = e.ok(&["fields", "--type", "discovery"]);
        assert_eq!(
            current,
            json!({"type": "discovery", "repository": "required", "fields": ["question", "scope"]})
        );
        if let Some(previous) = &routine {
            assert_eq!(&current, previous);
        }
        routine = Some(current);
        let detailed = e.ok(&["fields", "--type", "discovery", "--verbose"]);
        let bytes = serde_json::to_vec(&detailed).unwrap().len();
        if depth == 1 {
            baseline_detail_bytes = bytes;
        } else {
            assert!(
                bytes > baseline_detail_bytes,
                "detail must retain the added lineage"
            );
        }
        assert!(detailed["origin"]["lineage"].is_array());
    }
}

#[test]
fn filing_explicit_empty_lists_and_saved_labels_survive_catalog_changes() {
    let e = Env::with_install(false);
    custom_catalog(&e, "[]");
    assert_eq!(e.ok(&["fields", "--repo", "."])["fields"], json!([]));
    let id = e.create(&["No answers needed"]);
    assert_eq!(e.ok(&["show", &id])["content"]["kind"], "fields");
    assert_eq!(e.ok(&["show", &id])["content"]["answers"], json!({}));
    e.err(
        &["create", "--repo", ".", "Extra", "--field", "question=no"],
        4,
        "invalid_field",
    );

    custom_catalog(&e, "[\"question\", \"scope\"]");
    let id = e.create(&[
        "Historical headings",
        "--field",
        "scope=Second answer",
        "--field",
        "question=First answer\nwith another line",
    ]);
    let stored = e.ok(&["show", &id, "--verbose"])["content"].clone();
    custom_catalog(&e, "[\"replacement\"]");
    assert_eq!(
        e.ok(&["fields", "--repo", "."])["fields"],
        json!(["replacement"])
    );
    assert_eq!(e.ok(&["show", &id, "--verbose"])["content"], stored);
    let out = e
        .cmd()
        .args(["--no-color", "--format", "pretty", "show", &id])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    let question = text.find("\nquestion\n").unwrap();
    let first = text.find("First answer").unwrap();
    let scope = text.find("\nscope\n").unwrap();
    let second = text.find("Second answer").unwrap();
    assert!(
        question < first && first < scope && scope < second,
        "{text}"
    );
    assert!(text.contains("with another line"), "{text}");
    assert!(!text.contains("replacement"), "{text}");
    let edited = e.ok(&["edit", &id, "-t", "Still historical"]);
    assert_eq!(edited["content"], stored);
}

#[test]
fn filing_rejects_all_invalid_create_answers_without_writes() {
    let e = Env::with_install(false);
    e.set_config("[claims]", "[issues]\ndefault_type = \"bug\"\n\n[claims]");
    let cases: Vec<(Vec<&str>, &str, Value)> = vec![
        (
            vec![],
            "missing",
            json!(["how_to_reproduce", "testing_criteria"]),
        ),
        (
            vec!["--field", "how_to_reproduce=reported"],
            "missing",
            json!(["testing_criteria"]),
        ),
        (
            vec![
                "--field",
                "how_to_reproduce=",
                "--field",
                "testing_criteria=ok",
            ],
            "blank",
            json!(["how_to_reproduce"]),
        ),
        (
            vec![
                "--field",
                "how_to_reproduce= \n\t\u{2003}",
                "--field",
                "testing_criteria=ok",
            ],
            "blank",
            json!(["how_to_reproduce"]),
        ),
        (
            vec![
                "--field",
                "how_to_reproduce=one",
                "--field",
                "how_to_reproduce=two",
                "--field",
                "testing_criteria=ok",
            ],
            "duplicate",
            json!(["how_to_reproduce"]),
        ),
        (
            vec![
                "--field",
                "how_to_reproduce=one",
                "--field",
                "testing_criteria=ok",
                "--field",
                "other=extra",
            ],
            "unknown",
            json!(["other"]),
        ),
        (vec!["--field", "=empty name"], "unknown", json!([""])),
    ];
    let before = e.ok(&["log"]);
    for explicit in [false, true] {
        for (fields, category, expected) in &cases {
            let mut args = vec!["create", "--repo", ".", "Invalid"];
            if explicit {
                args.extend(["--type", "bug"]);
            }
            args.extend(fields);
            let error = e.err(&args, 4, "invalid_field");
            assert_eq!(error[*category], *expected, "{error:#}");
            assert_eq!(
                error["allowed"],
                json!(["how_to_reproduce", "testing_criteria"])
            );
        }
    }
    for fields in [
        vec![],
        vec![
            "--field",
            "how_to_reproduce=repro",
            "--field",
            "testing_criteria=ok",
        ],
    ] {
        let mut args = vec![
            "create",
            "--repo",
            ".",
            "Cannot bypass",
            "-d",
            "generic description",
        ];
        args.extend(fields);
        e.err(&args, 4, "invalid_field");
    }
    e.err(
        &["create", "Malformed", "--field", "how_to_reproduce"],
        2,
        "bad_args",
    );
    e.err(
        &[
            "create",
            "--repo",
            ".",
            "",
            "--field",
            "how_to_reproduce=not a title",
            "--field",
            "testing_criteria=ok",
        ],
        4,
        "invalid_field",
    );
    e.err(
        &["create", "Unknown type", "--type", "inactive"],
        4,
        "invalid_field",
    );
    assert_eq!(e.ok(&["list"]), json!([]));
    assert_eq!(e.ok(&["log"]), before);
}

#[test]
fn filing_named_edits_and_type_changes_are_atomic_full_replacements() {
    let e = Env::with_install(false);
    let id = bug(&e);
    let original = e.ok(&["show", &id]);
    let log = e.ok(&["log", &id]);
    for fields in [
        vec!["--field", "how_to_reproduce=only one"],
        vec![
            "--field",
            "how_to_reproduce=",
            "--field",
            "testing_criteria=ok",
        ],
        vec![
            "--field",
            "how_to_reproduce= \n\t",
            "--field",
            "testing_criteria=ok",
        ],
        vec![
            "--field",
            "how_to_reproduce=one",
            "--field",
            "how_to_reproduce=two",
            "--field",
            "testing_criteria=ok",
        ],
        vec![
            "--field",
            "how_to_reproduce=one",
            "--field",
            "testing_criteria=ok",
            "--field",
            "other=extra",
        ],
        vec!["--field", "=empty name"],
    ] {
        let mut args = vec!["edit", &id, "-t", "Must roll back"];
        args.extend(fields);
        e.err(&args, 4, "invalid_field");
        assert_eq!(e.ok(&["show", &id]), original);
        assert_eq!(e.ok(&["log", &id]), log);
    }
    e.err(&["edit", &id, "--field", "missing-equals"], 2, "bad_args");
    e.err(
        &["edit", &id, "-d", "cannot overwrite fields"],
        4,
        "invalid_field",
    );
    for fields in [
        vec![],
        vec!["--field", "scope=partial"],
        vec![
            "--field",
            "how_to_reproduce=old",
            "--field",
            "testing_criteria=old",
        ],
    ] {
        let mut args = vec!["edit", &id, "--type", "change", "-t", "Must roll back"];
        args.extend(fields);
        e.err(&args, 4, "invalid_field");
        assert_eq!(e.ok(&["show", &id]), original);
        assert_eq!(e.ok(&["log", &id]), log);
    }
    let dry = e.ok(&[
        "edit",
        &id,
        "--dry-run",
        "--type",
        "change",
        "--field",
        "scope=preview",
        "--field",
        "acceptance_criteria=preview",
    ]);
    assert_eq!(dry["type"], "change");
    assert_eq!(e.ok(&["show", &id]), original);
    assert_eq!(e.ok(&["log", &id]), log);

    let edited = e.ok(&[
        "edit",
        &id,
        "--field",
        "how_to_reproduce=New\nrepro=value",
        "--field",
        "testing_criteria=New criteria",
    ]);
    assert_eq!(edited["title"], "Separate title");
    assert_eq!(
        edited["content"]["answers"]["how_to_reproduce"],
        "New\nrepro=value"
    );
    let changed = e.ok(&[
        "edit",
        &id,
        "--type",
        "change",
        "-t",
        "New title",
        "--field",
        "scope=New scope",
        "--field",
        "acceptance_criteria=New acceptance",
    ]);
    assert_eq!(changed["title"], "New title");
    assert_eq!(changed["type"], "change");
    assert_eq!(
        changed["content"]["fields"],
        json!(["scope", "acceptance_criteria"])
    );
    assert_eq!(
        changed["content"]["answers"],
        json!({"scope":"New scope", "acceptance_criteria":"New acceptance"})
    );
    custom_catalog(&e, "[]");
    let empty = e.ok(&["edit", &id, "--type", "investigation"]);
    assert_eq!(empty["content"]["fields"], json!([]));
    assert_eq!(empty["content"]["answers"], json!({}));
}

#[test]
fn filing_historical_descriptions_and_unrelated_edits_remain_compatible() {
    let e = Env::new();
    let id = e.create(&["Historical description"]);
    let connection = rusqlite::Connection::open(e.trk_dir().join("trk.db")).unwrap();
    connection
        .execute(
            "UPDATE issue SET content = NULL, description = ?1 WHERE id = ?2",
            rusqlite::params![REPRO, id],
        )
        .unwrap();
    drop(connection);
    let edited = e.ok(&["edit", &id, "-d", "Legacy replacement"]);
    assert_eq!(edited["description"], "Legacy replacement");
    assert_eq!(
        edited["content"],
        json!({"kind":"legacy_description", "text":"Legacy replacement"})
    );
    let config = e.trk_dir().join("config.toml");
    let original = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        "schema = 2\nuse = \"std.compositions.local\"\n[imports]\nstd = \"builtin:standard@1\"\n",
    )
    .unwrap();
    let updated = e.ok(&["edit", &id, "-t", "Unrelated title", "-p", "P1"]);
    assert_eq!(updated["content"], edited["content"]);
    let old_text = e.ok(&["edit", &id, "-d", "Still legacy"]);
    assert_eq!(
        old_text["content"],
        json!({"kind":"legacy_description", "text":"Still legacy"})
    );
    let converted = e.ok(&[
        "edit",
        &id,
        "--field",
        "scope=Explicit conversion",
        "--field",
        "acceptance_criteria=Preserve history",
    ]);
    assert_eq!(converted["description"], "");
    assert_eq!(converted["content"]["kind"], "fields");
    std::fs::write(&config, original).unwrap();
    let preserved = e.ok(&["edit", &id, "-t", "Historical fields after catalog edit"]);
    assert_eq!(preserved["content"], converted["content"]);
    assert_eq!(
        e.ok(&["show", &id, "--verbose"])["content"],
        converted["content"]
    );
}

#[test]
fn discovery_explains_unavailable_types_and_uses_the_same_context_default_as_create() {
    let e = Env::with_install(false);
    custom_catalog(&e, "[]");
    e.set_config(
        "[issues]",
        "[issues]\ndefault_type_without_repository = 'personal'",
    );
    e.set_config(
        "[types.investigation]",
        r#"[types.personal]
extends = "types.investigation"
repository = "forbidden"
[workflows.scratch]
extends = "workflows.notes"
workspace = "session_directory"
[routes.personal]
agent = "agents.researcher"
workflow = "workflows.scratch"
[types.investigation]"#,
    );
    assert_eq!(e.ok(&["fields", "--repo", "."])["type"], "investigation");
    assert_eq!(
        e.ok(&["fields", "--type", "personal"])["repository"],
        "forbidden"
    );
    let forbidden = e.err(
        &[
            "create",
            "--repo",
            ".",
            "Wrong context",
            "--type",
            "personal",
        ],
        4,
        "invalid_field",
    );
    assert!(forbidden["hint"].as_str().unwrap().contains("omit --repo"));
    let required = e.ok(&["fields", "--type", "investigation", "--verbose"]);
    assert_eq!(required["repository"], "required");
    assert_eq!(
        required["origin"]["repository"]["compatibility_default"],
        true
    );
    let required_error = e.err(
        &["create", "Missing checkout", "--type", "investigation"],
        4,
        "invalid_field",
    );
    assert!(
        required_error["hint"]
            .as_str()
            .unwrap()
            .contains("--repo . or --repo PATH")
    );
    assert_eq!(e.ok(&["list"]), json!([]));
    let personal = e.ok(&["fields", "--verbose"]);
    assert_eq!(personal["type"], "personal");
    assert_eq!(personal["repository"], "forbidden");
    assert_eq!(
        personal["origin"]["repository"]["origins"][0]["field"],
        json!(["types", "personal", "repository"])
    );
    assert_eq!(e.ok(&["whoami"])["default_type"], "personal");
    let issue = e.ok(&["create", "Without a checkout"]);
    assert!(issue["repository"].is_null());
    assert_eq!(issue["type"], "personal");
    let id = issue["id"].as_str().unwrap();
    e.err(&["edit", id, "--repo", "."], 4, "invalid_field");
    e.err(&["edit", id, "--type", "investigation"], 4, "invalid_field");
    assert_eq!(e.ok(&["repo", "list"]), json!([]));
    let attached = e.ok(&["edit", id, "--repo", ".", "--type", "investigation"]);
    assert!(attached["repository"]["id"].is_string());
    let refused = e.err(&["edit", id, "--type", "personal"], 4, "invalid_field");
    assert!(refused["hint"].as_str().unwrap().contains("--clear-repo"));
    let detached = e.ok(&["edit", id, "--clear-repo", "--type", "personal"]);
    assert!(detached["repository"].is_null());
    assert_eq!(detached["type"], "personal");
}
