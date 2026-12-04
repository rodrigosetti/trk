use super::*;

#[test]
fn install_preserves_legacy_files_and_issue_types_even_when_forced() {
    let e = Env::new();
    let legacy = [
        (
            "types/code-change.toml",
            "description = 'Legacy code change'\nagent = 'implementer'\nworktree = true\n",
        ),
        (
            "types/review.toml",
            "description = 'Legacy review'\nagent = 'reviewer'\nworktree = false\n",
        ),
        ("agents/reviewer.toml", "name = 'reviewer'\n"),
        (
            "prompts/reviewer.instructions.md.j2",
            "Legacy reviewer instructions",
        ),
    ];
    for (path, content) in legacy {
        std::fs::write(e.trk_dir().join(path), content).unwrap();
    }
    e.set_config(
        "default_type = \"change\"",
        "default_type = \"code-change\"",
    );
    let existing = e.create(&["Legacy issue"]);
    for (args, expected_default) in [
        (vec!["install"], "code-change"),
        (vec!["install", "--force"], "change"),
    ] {
        e.ok(&args);
        for (path, content) in legacy {
            assert_eq!(
                std::fs::read_to_string(e.trk_dir().join(path)).unwrap(),
                content
            );
        }
        assert_eq!(e.ok(&["whoami"])["default_type"], expected_default);
        assert_eq!(e.ok(&["show", &existing])["type"], "code-change");
        let id = e.create(&["Legacy default remains available"]);
        assert_eq!(e.ok(&["show", &id])["type"], expected_default);
    }
}

const DEFAULT_FILES: &[&str] = &[
    ".gitignore",
    "agents/implementer.toml",
    "agents/operator.toml",
    "agents/researcher.toml",
    "agents/trk_config.toml",
    "config.toml",
    "prompts/_landing.merge.md.j2",
    "prompts/_landing.pr.md.j2",
    "prompts/_rules.md.j2",
    "prompts/briefing.md.j2",
    "prompts/implementer.instructions.md.j2",
    "prompts/operator.instructions.md.j2",
    "prompts/researcher.instructions.md.j2",
    "prompts/trk_config.instructions.md.j2",
    "types/bug.toml",
    "types/change.toml",
    "types/ops.toml",
    "types/research.toml",
    "types/trk_config.toml",
];

fn sorted_paths(value: &Value) -> Vec<&str> {
    let mut paths: Vec<_> = value
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap())
        .collect();
    paths.sort_unstable();
    paths
}

#[test]
fn install_bundles_share_embedded_routes_with_distinct_landings() {
    for bundle in ["local", "github"] {
        let e = Env::new();
        std::fs::remove_dir_all(e.trk_dir()).unwrap();
        let result = e.ok(&["install", "--bundle", bundle, "--prefix", "orch"]);
        assert_eq!(
            sorted_paths(&result["written"]),
            [".gitignore", "config.toml"]
        );
        assert_eq!(result["kept"], json!([]));
        assert_eq!(result["differ"], json!([]));
        assert_eq!(result["db_created"], true);
        let config: toml::Value =
            toml::from_str(&std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap())
                .unwrap();
        assert_eq!(config["schema"].as_integer(), Some(2));
        assert_eq!(
            config["use"].as_str(),
            Some(format!("std.compositions.{bundle}").as_str())
        );
        assert_eq!(
            config["imports"]["std"].as_str(),
            Some("builtin:standard@1")
        );
        for resource in ["agents", "types", "prompts", "presets"] {
            assert!(!e.trk_dir().join(resource).exists(), "{resource}");
        }
        assert_eq!(
            result["install_source"]["source"],
            json!({
                "kind": "bundle", "name": "builtin:standard@1", "composition": bundle
            })
        );
        e.ok(&["agent", "check"]);
        let again = e.ok(&["install", "--preset", bundle]);
        assert_eq!(again["written"], json!([]));
        assert_eq!(sorted_paths(&again["kept"]), [".gitignore", "config.toml"]);
        assert_eq!(again["differ"], json!([]));
    }
}

#[test]
fn install_adds_configuration_agent_and_preserves_project_and_user_customizations() {
    let configuration_files = [
        "agents/trk_config.toml",
        "prompts/trk_config.instructions.md.j2",
        "types/trk_config.toml",
    ];
    for preset in ["local", "github"] {
        let e = Env::new();
        // Simulate an existing installation without the new configuration resources.
        for path in configuration_files {
            std::fs::remove_file(e.trk_dir().join(path)).unwrap();
        }
        e.set_config("default_type = \"change\"", "default_type = \"team\"");
        for (path, content) in [
            (
                "types/team.toml",
                "description = 'Team advice'\nagent = 'researcher'\nworktree = false\n",
            ),
            (
                "types/change.toml",
                "description = 'Custom change'\nagent = 'operator'\nworktree = false\n",
            ),
            (
                "prompts/implementer.instructions.md.j2",
                "Team instructions",
            ),
        ] {
            std::fs::write(e.trk_dir().join(path), content).unwrap();
        }
        let existing: Vec<_> = DEFAULT_FILES
            .iter()
            .copied()
            .filter(|path| !configuration_files.contains(path))
            .chain(["types/team.toml"])
            .map(|path| (path, std::fs::read(e.trk_dir().join(path)).unwrap()))
            .collect();
        let user_files = [
            (
                "config.toml",
                "[user]\nemail = 'shared@example.com'\n[harness.omp.builtin_tools]\nteam = ['--team-policy']\n",
            ),
            (
                "types/trk_config.toml",
                "agent = 'researcher'\nworktree = true\n",
            ),
            (
                "agents/trk_config.toml",
                "name = 'trk_config'\ninstructions = 'prompts/trk_config.instructions.md.j2'\n[harness]\nbuiltin_tools = 'team'\n",
            ),
            (
                "prompts/trk_config.instructions.md.j2",
                "Shared configuration rules",
            ),
        ];
        for (path, content) in user_files {
            let path = e.user_dir().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        let installed = e.ok(&["install", "--preset", preset]);
        assert_eq!(installed["written"], json!([]));
        for path in configuration_files {
            assert!(!e.trk_dir().join(path).exists(), "{path}");
        }
        let preserved = std::fs::read(e.trk_dir().join("config.toml")).unwrap();
        let parsed: toml::Value = toml::from_str(std::str::from_utf8(&preserved).unwrap()).unwrap();
        assert!(parsed.get("schema").is_none());
        assert!(parsed.get("use").is_none());
        // Explicit reseeding may restore the missing legacy resources.
        e.ok(&["install", "--preset", preset, "--force"]);
        for (path, content) in &existing {
            std::fs::write(e.trk_dir().join(path), content).unwrap();
        }
        std::fs::write(e.trk_dir().join("config.toml"), &preserved).unwrap();
        let id = e.create(&["Configure project", "--type", "trk_config"]);

        let customized = [
            (
                "agents/trk_config.toml",
                "name = 'trk_config'\ninstructions = 'prompts/trk_config.instructions.md.j2'\n[harness]\nbuiltin_tools = 'team'\n",
            ),
            (
                "prompts/trk_config.instructions.md.j2",
                "Project configuration rules for {{ issue.id }}",
            ),
            (
                "types/trk_config.toml",
                "description = 'Custom configuration'\nagent = 'researcher'\nworktree = true\n",
            ),
        ];
        for (path, content) in customized {
            std::fs::write(e.trk_dir().join(path), content).unwrap();
        }
        let other_preset = if preset == "local" { "github" } else { "local" };
        let updated = e.ok(&["install", "--preset", other_preset]);
        assert_eq!(updated["written"], json!([]));
        for (path, content) in customized {
            assert_eq!(
                std::fs::read_to_string(e.trk_dir().join(path)).unwrap(),
                content
            );
            assert!(updated["differ"].as_array().unwrap().contains(&json!(path)));
        }
        for (path, content) in existing {
            assert_eq!(
                std::fs::read(e.trk_dir().join(path)).unwrap(),
                content,
                "{path}"
            );
        }
        for (path, content) in user_files {
            assert_eq!(
                std::fs::read_to_string(e.user_dir().join(path)).unwrap(),
                content
            );
        }
        let default = e.create(&["Team default"]);
        assert_eq!(e.ok(&["show", &default])["type"], "team");
        let change = e.create(&["Custom change", "--type", "change"]);
        let route = e.ok(&["run", &change, "--harness", "omp", "--dry-run"]);
        assert_eq!(route["agent"], "operator");
        assert_eq!(route["routing"]["worktree"], false);
        let route = e.ok(&["run", &id, "--harness", "omp", "--dry-run"]);
        assert_eq!(route["agent"], "researcher");
        assert_eq!(route["routing"]["worktree"], true);
        let preview = e.ok(&["agent", "preview", "trk_config", "--issue", &id]);
        assert_eq!(
            preview["instructions"],
            format!("Project configuration rules for {id}")
        );
        e.ok(&["agent", "check"]);
    }
}

#[test]
fn install_custom_source_is_direct_recursive_binary_and_has_no_builtin_fallback() {
    let e = Env::new();
    let config = std::fs::read_to_string(e.trk_dir().join("config.toml"))
        .unwrap()
        .replace("email = \"alice@example.com\"", "{{EMAIL_LINE}}")
        .replace("prefix = \"orch\"", "prefix = \"{{PREFIX}}\"")
        .replace("landing = \"merge\"", "landing = {{LANDING}}")
        .replace("base = \"main\"", "base = {{BASE}}");
    assert!(config.contains("{{EMAIL_LINE}}"));
    assert!(config.contains("{{PREFIX}}"));
    assert!(config.contains("{{BASE}}"));
    let source = e.dir.path().join("custom-seed");
    std::fs::create_dir_all(source.join("assets/nested")).unwrap();
    std::fs::create_dir_all(source.join("prompts")).unwrap();
    std::fs::create_dir_all(source.join("presets/local")).unwrap();
    std::fs::write(source.join(".gitignore"), "*\n").unwrap();
    std::fs::write(source.join("config.toml"), config).unwrap();
    let binary = [0, 255, 128, 10];
    std::fs::write(source.join("assets/nested/logo.bin"), binary).unwrap();
    let prompt = "{{EMAIL_LINE}} {{PREFIX}} {{BASE}} {{LANDING}}\n";
    std::fs::write(source.join("prompts/custom.md.j2"), prompt).unwrap();
    std::fs::write(source.join("presets/local/ordinary.txt"), "not an overlay").unwrap();
    std::fs::remove_dir_all(e.trk_dir()).unwrap();
    let source_arg = source.to_str().unwrap();
    let expected = [
        ".gitignore",
        "assets/nested/logo.bin",
        "config.toml",
        "presets/local/ordinary.txt",
        "prompts/custom.md.j2",
    ];

    let installed = e.ok(&["install", "--from", source_arg, "--prefix", "custom"]);
    assert_eq!(sorted_paths(&installed["written"]), expected);
    assert_eq!(installed["kept"], json!([]));
    assert_eq!(installed["differ"], json!([]));
    assert!(
        !installed["warnings"]
            .to_string()
            .contains("skip verification")
    );
    assert!(!installed["warnings"].to_string().contains("gh auth login"));
    assert_eq!(
        std::fs::read(e.trk_dir().join("assets/nested/logo.bin")).unwrap(),
        binary
    );
    assert_eq!(
        std::fs::read_to_string(e.trk_dir().join("prompts/custom.md.j2")).unwrap(),
        prompt,
        "only config.toml substitutes install markers"
    );
    assert_eq!(
        std::fs::read_to_string(e.trk_dir().join("presets/local/ordinary.txt")).unwrap(),
        "not an overlay"
    );
    for path in DEFAULT_FILES.iter().filter(|path| !expected.contains(path)) {
        assert!(
            !e.trk_dir().join(path).exists(),
            "{path}: unexpected builtin fallback"
        );
    }
    let installed_config = std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap();
    for marker in ["{{EMAIL_LINE}}", "{{PREFIX}}", "{{BASE}}", "{{LANDING}}"] {
        assert!(!installed_config.contains(marker), "{marker}");
    }
    let parsed: toml::Table = toml::from_str(&installed_config).unwrap();
    assert_eq!(parsed["user"]["email"].as_str(), Some("alice@example.com"));
    assert_eq!(parsed["issues"]["prefix"].as_str(), Some("custom"));
    assert_eq!(parsed["run"]["base"].as_str(), Some("main"));

    // Project identity is not config drift; custom harness changes are.
    e.set_config("prefix = \"custom\"", "prefix = \"local\"");
    let unchanged = e.ok(&["install", "--from", source_arg]);
    assert_eq!(unchanged["written"], json!([]));
    assert_eq!(sorted_paths(&unchanged["kept"]), expected);
    assert_eq!(unchanged["differ"], json!([]));
    let mut updated: toml::Table = toml::from_str(
        &std::fs::read_to_string(source.join("config.toml"))
            .unwrap()
            .replace("{{EMAIL_LINE}}", "email = \"alice@example.com\"")
            .replace("{{PREFIX}}", "custom")
            .replace("{{LANDING}}", "\"merge\"")
            .replace("{{BASE}}", "\"main\""),
    )
    .unwrap();
    updated["harness"]["omp"]["command"] = toml::Value::String("custom-omp".into());
    let updated_config = toml::to_string(&updated).unwrap();
    std::fs::write(source.join("config.toml"), &updated_config).unwrap();
    std::fs::write(source.join("assets/nested/logo.bin"), [255, 0, 1]).unwrap();
    std::fs::write(source.join("prompts/custom.md.j2"), "updated prompt").unwrap();
    let kept = e.ok(&["install", "--from", source_arg]);
    assert_eq!(kept["written"], json!([]));
    assert_eq!(sorted_paths(&kept["kept"]), expected);
    assert_eq!(
        sorted_paths(&kept["differ"]),
        [
            "assets/nested/logo.bin",
            "config.toml",
            "prompts/custom.md.j2"
        ]
    );
    assert_eq!(
        std::fs::read(e.trk_dir().join("assets/nested/logo.bin")).unwrap(),
        binary
    );
    assert_eq!(
        std::fs::read_to_string(e.trk_dir().join("prompts/custom.md.j2")).unwrap(),
        prompt
    );
    assert_eq!(
        std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap(),
        installed_config.replace("prefix = \"custom\"", "prefix = \"local\"")
    );
    std::fs::write(e.trk_dir().join("local-only.txt"), "keep me").unwrap();
    let forced = e.ok(&["install", "--from", source_arg, "--force"]);
    assert_eq!(sorted_paths(&forced["written"]), expected);
    assert_eq!(forced["kept"], json!([]));
    assert_eq!(forced["differ"], json!([]));
    for path in expected {
        assert_eq!(
            std::fs::read(e.trk_dir().join(path)).unwrap(),
            std::fs::read(source.join(path)).unwrap(),
            "{path}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(e.trk_dir().join("local-only.txt")).unwrap(),
        "keep me",
        "--force overwrites selected files without pruning other content"
    );
}

#[test]
fn install_lists_presets_outside_a_project_without_writing() {
    let e = Env {
        dir: tempfile::tempdir().unwrap(),
    };
    std::fs::create_dir(e.repo()).unwrap();
    assert_eq!(
        e.ok(&["install", "--list-presets"]),
        json!({"bundles": ["github", "local"]})
    );
    assert_eq!(std::fs::read_dir(e.repo()).unwrap().count(), 0);
    assert_eq!(std::fs::read_dir(e.dir.path()).unwrap().count(), 1);
}

#[test]
fn install_rejects_unknown_sources_presets_and_conflicting_options() {
    let e = Env::new();
    std::fs::remove_dir_all(e.trk_dir()).unwrap();
    let missing = e.dir.path().join("missing-seed");
    let file = e.dir.path().join("not-a-directory");
    std::fs::write(&file, "not a seed directory").unwrap();
    let empty = e.dir.path().join("empty-seed");
    std::fs::create_dir(&empty).unwrap();
    for args in [
        vec!["install", "--preset", "unknown"],
        vec!["install", "--preset", "default"],
        vec!["install", "--preset", "minimal"],
        vec!["install", "--from", missing.to_str().unwrap()],
    ] {
        e.err(&args, 2, "bad_args");
        assert!(!e.trk_dir().exists(), "{args:?} wrote an installation");
    }
    e.err(
        &["install", "--from", file.to_str().unwrap()],
        4,
        "config_invalid",
    );
    assert!(!e.trk_dir().exists());
    // Argument parsing errors use clap's stderr, not the runtime JSON envelope.
    for args in [
        vec![
            "install",
            "--from",
            empty.to_str().unwrap(),
            "--preset",
            "local",
        ],
        vec!["install", "--list-presets", "--force"],
        vec!["install", "--list-presets", "--prefix", "orch"],
        vec!["install", "--list-presets", "--preset", "github"],
        vec![
            "install",
            "--list-presets",
            "--from",
            empty.to_str().unwrap(),
        ],
        vec!["install", "--minimal", "--preset", "local"],
        vec!["install", "--minimal", "--from", empty.to_str().unwrap()],
        vec!["install", "--minimal", "--list-presets"],
        vec!["install", "--preset"],
        vec!["install", "--from"],
    ] {
        let output = e.cmd().arg("--json").args(&args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("error:"),
            "{args:?}: {output:?}"
        );
        assert!(!e.trk_dir().exists(), "{args:?} wrote an installation");
    }
}

#[test]
fn install_custom_source_rejects_symlink_files_and_directories() {
    let e = Env::new();
    let source = e.dir.path().join("custom-seed");
    std::fs::create_dir(&source).unwrap();
    std::fs::copy(e.trk_dir().join("config.toml"), source.join("config.toml")).unwrap();
    let outside = e.dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("private.txt"), "not seed content").unwrap();
    std::fs::remove_dir_all(e.trk_dir()).unwrap();

    let link = source.join("linked");
    for target in [outside.join("private.txt"), outside.clone()] {
        std::os::unix::fs::symlink(target, &link).unwrap();
        e.err(
            &["install", "--from", source.to_str().unwrap()],
            2,
            "bad_args",
        );
        assert!(
            !e.trk_dir().exists(),
            "invalid source wrote an installation"
        );
        std::fs::remove_file(&link).unwrap();
    }
}

fn packaged(e: &Env, args: &[&str]) -> Value {
    let binary = e.dir.path().join("packaged-trk");
    if !binary.exists() {
        let staging = e.dir.path().join("release");
        std::fs::create_dir(&staging).unwrap();
        std::fs::copy(
            assert_cmd::cargo::cargo_bin("trk"),
            staging.join("packaged-trk"),
        )
        .unwrap();
        let archive = e.dir.path().join("trk.tar");
        assert!(
            StdCommand::new("tar")
                .arg("-cf")
                .arg(&archive)
                .arg("-C")
                .arg(&staging)
                .arg("packaged-trk")
                .status()
                .unwrap()
                .success()
        );
        std::fs::remove_dir_all(staging).unwrap();
        assert!(
            StdCommand::new("tar")
                .arg("-xf")
                .arg(&archive)
                .arg("-C")
                .arg(e.dir.path())
                .status()
                .unwrap()
                .success()
        );
    }
    let output = StdCommand::new(binary)
        .current_dir(e.repo())
        .env("TRK_USER_DIR", e.user_dir())
        .env("HOME", e.dir.path().join("home"))
        .env("TRK_ACTOR", "human:alice@example.com")
        .env_remove("TRK_DIR")
        .env_remove("TRK_FORMAT")
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{args:?}: {envelope:#}");
    envelope["data"].clone()
}

#[test]
fn packaged_bundles_render_routes_without_checkout_or_resource_copies() {
    for bundle in ["local", "github"] {
        let e = Env::with_install(false);
        std::fs::remove_dir_all(e.trk_dir()).unwrap();
        packaged(&e, &["install", "--bundle", bundle, "--prefix", "orch"]);
        let created = packaged(
            &e,
            &[
                "create",
                "Packaged route",
                "--field",
                "scope=first line\nsecond=value",
                "--field",
                "acceptance_criteria=Render embedded instructions",
            ],
        );
        let id = created["id"].as_str().unwrap();
        let spec = packaged(
            &e,
            &[
                "run",
                id,
                "--harness",
                "std.harnesses.omp",
                "--model",
                "openai-codex/gpt-6.1-sol",
                "--dry-run",
            ],
        );
        assert_eq!(spec["harness"]["reference"]["identity"]["name"], "omp");
        let rendered = format!("{}\n{}", spec["instructions"], spec["briefing"]);
        assert!(rendered.contains("first line"), "{spec:#}");
        assert!(rendered.contains("second=value"), "{spec:#}");
        let (kind, command) = if bundle == "github" {
            ("github_pr", "gh pr create")
        } else {
            ("local_merge", "git merge")
        };
        assert_eq!(spec["landing_kind"], kind);
        assert!(rendered.contains(command), "{spec:#}");
        assert!(rendered.contains("trk wait"), "{spec:#}");
        let bug = packaged(
            &e,
            &[
                "create",
                "Packaged bug",
                "--type",
                "bug",
                "--field",
                "how_to_reproduce=Trigger the reported failure",
                "--field",
                "testing_criteria=Regression is prevented",
            ],
        );
        let bug_spec = packaged(
            &e,
            &[
                "run",
                bug["id"].as_str().unwrap(),
                "--harness",
                "std.harnesses.omp",
                "--model",
                "openai-codex/gpt-6.1-sol",
                "--dry-run",
            ],
        );
        let bug_rendered =
            format!("{}\n{}", bug_spec["instructions"], bug_spec["briefing"]).to_lowercase();
        for expected in ["root cause", "regression", "trigger the reported failure"] {
            assert!(bug_rendered.contains(expected), "{bug_spec:#}");
        }
        for resource in ["agents", "types", "prompts"] {
            assert!(!e.trk_dir().join(resource).exists(), "{resource}");
        }
        let config = std::fs::read(e.trk_dir().join("config.toml")).unwrap();
        let mut customized = config.clone();
        customized.extend_from_slice(b"\n# exact user-owned bytes\n");
        std::fs::write(e.trk_dir().join("config.toml"), &customized).unwrap();
        packaged(&e, &["install"]);
        assert_eq!(
            std::fs::read(e.trk_dir().join("config.toml")).unwrap(),
            customized
        );
        for args in [
            vec!["create", "Missing answers"],
            vec![
                "create",
                "Blank answer",
                "--field",
                "scope=  ",
                "--field",
                "acceptance_criteria=ok",
            ],
            vec![
                "create",
                "Unknown answer",
                "--field",
                "scope=ok",
                "--field",
                "acceptance_criteria=ok",
                "--field",
                "unknown=bad",
            ],
            vec![
                "create",
                "Duplicate answer",
                "--field",
                "scope=ok",
                "--field",
                "scope=again",
                "--field",
                "acceptance_criteria=ok",
            ],
        ] {
            let output = StdCommand::new(e.dir.path().join("packaged-trk"))
                .current_dir(e.repo())
                .env("TRK_USER_DIR", e.user_dir())
                .env("HOME", e.dir.path().join("home"))
                .env("TRK_ACTOR", "human:alice@example.com")
                .env_remove("TRK_DIR")
                .env_remove("TRK_FORMAT")
                .arg("--json")
                .args(&args)
                .output()
                .unwrap();
            let code = output.status.code().unwrap();
            let error: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_ne!(code, 0, "{error:#}");
            assert_eq!(error["ok"], false);
        }
        let listed = packaged(&e, &["list"]);
        assert_eq!(listed.as_array().unwrap().len(), 2, "{listed:#}");
    }
}

#[test]
fn packaged_minimal_inherits_only_explicit_shared_composition() {
    let e = Env::with_install(false);
    std::fs::remove_dir_all(e.trk_dir()).unwrap();
    packaged(&e, &["install", "--minimal", "--prefix", "orch"]);
    let config: toml::Value =
        toml::from_str(&std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap()).unwrap();
    assert!(config.get("schema").is_none());
    assert!(config.get("use").is_none());
    assert!(config.get("imports").is_none());
    std::fs::remove_dir_all(e.trk_dir()).unwrap();
    std::fs::create_dir_all(e.user_dir()).unwrap();
    std::fs::write(
        e.user_dir().join("config.toml"),
        "schema = 2\nuse = 'std.compositions.local'\n[imports]\nstd = 'builtin:standard@1'\n",
    )
    .unwrap();
    packaged(&e, &["install", "--minimal", "--prefix", "orch"]);
    let config: toml::Value =
        toml::from_str(&std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap()).unwrap();
    assert_eq!(config["schema"].as_integer(), Some(2));
    assert!(config.get("use").is_none());
    assert!(config.get("imports").is_none());
    let created = packaged(
        &e,
        &[
            "create",
            "Shared bundle",
            "--field",
            "scope=shared",
            "--field",
            "acceptance_criteria=render",
        ],
    );
    packaged(&e, &["run", created["id"].as_str().unwrap(), "--dry-run"]);
    for resource in ["agents", "types", "prompts"] {
        assert!(!e.trk_dir().join(resource).exists(), "{resource}");
    }
}

#[test]
fn packaged_custom_manifest_has_no_implicit_standard_and_keeps_authored_bytes() {
    let e = Env::with_install(false);
    std::fs::remove_dir_all(e.trk_dir()).unwrap();
    let manifest = e.dir.path().join("custom.toml");
    let authored = r#"schema = 2
[exports.compositions]
local = "compositions.local"
[prompts.custom]
source = "inline"
text = "CUSTOM-ONLY instruction {{ issue.title }}"
[types.task]
fields = ["request"]
[agents.custom]
instructions = ["prompts.custom"]
tools = { mode = "unrestricted" }
integrations = {}
[workflows.notes]
workspace = "project_root"
deliverable = "notes"
[harnesses.custom]
command = "omp"
args = ["{{ briefing }}"]
tool_policy = { unrestricted = [] }
integrations = []
briefing = "arg"
[compute.profiles.normal]
harness = "harnesses.custom"
model = "custom-model"
[compositions.local]
default_type = "task"
types = { task = "types.task" }
routes = { task = { agent = "agents.custom", workflow = "workflows.notes" } }
compute = { default = "compute.normal" }
"#;
    std::fs::write(&manifest, authored).unwrap();
    let installed = packaged(
        &e,
        &["install", "--from", "../custom.toml", "--prefix", "orch"],
    );
    assert_eq!(
        installed["install_source"]["source"],
        json!({
            "kind": "manifest", "path": manifest.canonicalize().unwrap(), "composition": "local"
        })
    );
    let config_path = e.trk_dir().join("config.toml");
    let bytes = std::fs::read(&config_path).unwrap();
    let config: toml::Value = toml::from_str(std::str::from_utf8(&bytes).unwrap()).unwrap();
    assert_eq!(config["schema"].as_integer(), Some(2));
    assert_eq!(config["use"].as_str(), Some("custom.compositions.local"));
    assert_eq!(
        config["imports"]["custom"].as_str(),
        Some(manifest.canonicalize().unwrap().to_str().unwrap())
    );
    assert!(config["imports"].get("std").is_none());
    let created = packaged(
        &e,
        &[
            "create",
            "Custom task",
            "--field",
            "request=Use only authored resources",
        ],
    );
    let spec = packaged(&e, &["run", created["id"].as_str().unwrap(), "--dry-run"]);
    assert!(
        spec["instructions"]
            .as_str()
            .unwrap()
            .contains("CUSTOM-ONLY instruction"),
        "{spec:#}"
    );
    assert_eq!(spec["model"], "custom-model");
    packaged(&e, &["install"]);
    assert_eq!(std::fs::read(&config_path).unwrap(), bytes);
    assert_eq!(std::fs::read_to_string(&manifest).unwrap(), authored);
    for resource in ["agents", "types", "prompts"] {
        assert!(!e.trk_dir().join(resource).exists(), "{resource}");
    }
}
