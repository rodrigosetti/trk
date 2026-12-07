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
