use super::*;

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
fn install_compositions_share_embedded_routes_with_distinct_landings() {
    for composition in ["local", "github"] {
        let e = Env::new();
        std::fs::remove_dir_all(e.trk_dir()).unwrap();
        let result = e.ok(&["install", "--bundle", composition, "--prefix", "orch"]);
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
            Some(format!("std.compositions.{composition}").as_str())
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
                "kind": "bundle", "name": "builtin:standard@1", "composition": composition
            })
        );
        assert_eq!(e.ok(&["fields"])["type"], "change");
        let checked = e.ok(&["agent", "check"]);
        assert_eq!(checked["plans"].as_array().unwrap().len(), 11 * 4);
        let again = e.ok(&["install", "--bundle", composition]);
        assert_eq!(again["written"], json!([]));
        assert_eq!(sorted_paths(&again["kept"]), [".gitignore", "config.toml"]);
        assert_eq!(again["differ"], json!([]));

        std::fs::remove_dir_all(e.repo().join(".git")).unwrap();
        assert_eq!(e.ok(&["fields"])["type"], "research");
        e.err(
            &["create", "Missing question and scope"],
            4,
            "invalid_field",
        );
        assert_eq!(e.ok(&["list"]), json!([]));
        let checked = e.ok(&["agent", "check"]);
        let plans = checked["plans"].as_array().unwrap();
        assert_eq!(plans.len(), 4 * 4);
        for plan in plans {
            assert_eq!(plan["repository"], "optional");
            assert!(plan["base"].is_null());
            assert!(plan["landing"].is_null());
            assert!(plan["issue"]["repository"].is_null());
            assert!(plan["workspace"]["worktree"].is_null());
            if plan["issue_type"] == "trk_config" {
                assert_eq!(
                    plan["workspace"]["configuration"],
                    json!(e.user_dir().join("config.toml"))
                );
            }
        }
    }
}

#[test]
fn install_lists_compositions_outside_a_project_without_writing() {
    let e = Env {
        dir: tempfile::tempdir().unwrap(),
    };
    std::fs::create_dir(e.repo()).unwrap();
    assert_eq!(
        e.ok(&["install", "--list-bundles"]),
        json!({"bundles": ["github", "local"]})
    );
    assert_eq!(std::fs::read_dir(e.repo()).unwrap().count(), 0);
    assert_eq!(std::fs::read_dir(e.dir.path()).unwrap().count(), 1);
}

#[test]
fn install_rejects_unknown_compositions_and_conflicting_options() {
    let e = Env::new();
    for command in ["install", "upgrade"] {
        let error = e.err(&[command, "--bundle", "unknown"], 2, "bad_args");
        assert_eq!(
            error["message"],
            "unknown standard bundle composition \"unknown\""
        );
    }
    std::fs::remove_dir_all(e.trk_dir()).unwrap();
    let missing = e.dir.path().join("missing-seed");
    let file = e.dir.path().join("invalid.toml");
    std::fs::write(&file, "not a bundle manifest").unwrap();
    let empty = e.dir.path().join("directory-seed");
    std::fs::create_dir(&empty).unwrap();
    for args in [
        vec!["install", "--bundle", "unknown"],
        vec!["install", "--bundle", "default"],
        vec!["install", "--bundle", "minimal"],
        vec!["install", "--from", missing.to_str().unwrap()],
        vec!["install", "--from", empty.to_str().unwrap()],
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
            "--bundle",
            "local",
        ],
        vec!["install", "--list-bundles", "--force"],
        vec!["install", "--preset", "local"],
        vec!["install", "--list-presets"],
        vec!["install", "--list-bundles", "--prefix", "orch"],
        vec!["install", "--list-bundles", "--bundle", "github"],
        vec![
            "install",
            "--list-bundles",
            "--from",
            empty.to_str().unwrap(),
        ],
        vec!["install", "--minimal", "--bundle", "local"],
        vec!["install", "--minimal", "--from", empty.to_str().unwrap()],
        vec!["install", "--minimal", "--list-bundles"],
        vec!["install", "--bundle"],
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
        let bin = e.dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        std::os::unix::fs::symlink("/usr/bin/git", bin.join("git")).unwrap();
    }
    let output = StdCommand::new(binary)
        .current_dir(e.repo())
        .env("PATH", e.dir.path().join("bin"))
        .env("TRK_USER_DIR", e.user_dir())
        .env("HOME", e.dir.path().join("home"))
        .env("TRK_ACTOR", "human:alice@example.com")
        .env_remove("TRK_DIR")
        .env_remove("TRK_RUN_ID")
        .env_remove("TRK_AUTHORITY_GENERATION")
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
        let spec = packaged(&e, &["run", id, "--dry-run", "--full"]);
        assert_eq!(spec["harness"]["reference"]["identity"]["name"], "omp");
        assert_eq!(spec["model"], "openai-codex/gpt-6.2-sol");
        assert_eq!(spec["reasoning"], "medium");
        let rendered = format!("{}\n{}", spec["instructions"], spec["briefing"]);
        assert!(rendered.contains("first line"), "{spec:#}");
        assert!(rendered.contains("second=value"), "{spec:#}");
        let kind = if bundle == "github" {
            "github_pr"
        } else {
            "local_merge"
        };
        assert_eq!(spec["landing_kind"], kind);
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
                "--full",
            ],
        );
        assert_eq!(bug_spec["model"], "openai-codex/gpt-6.1-sol");
        assert_eq!(bug_spec["reasoning"], "medium");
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
    assert_eq!(config["schema"].as_integer(), Some(2));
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
    let spec = packaged(
        &e,
        &[
            "run",
            created["id"].as_str().unwrap(),
            "--dry-run",
            "--full",
        ],
    );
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

#[test]
fn install_preserves_custom_catalog_and_history_and_force_keeps_unrelated_resources() {
    let e = Env::new();
    e.configure(|config| {
        let route = config["routes"]["change"].clone();
        config["routes"]
            .as_table_mut()
            .unwrap()
            .insert("team-change".into(), route);
        config["issues"]["default_type"] = "team-change".into();
    });
    std::fs::create_dir_all(e.trk_dir().join("prompts")).unwrap();
    std::fs::write(
        e.trk_dir().join("prompts/custom.j2"),
        "Retained custom instructions",
    )
    .unwrap();
    let existing = e.create(&["Existing custom type"]);
    let original = std::fs::read(e.trk_dir().join("config.toml")).unwrap();
    e.ok(&["install"]);
    assert_eq!(
        std::fs::read(e.trk_dir().join("config.toml")).unwrap(),
        original
    );
    assert_eq!(e.ok(&["whoami"])["default_type"], "team-change");
    assert_eq!(e.ok(&["show", &existing])["type"], "team-change");
    e.ok(&["install", "--force"]);
    assert_eq!(
        std::fs::read_to_string(e.trk_dir().join("prompts/custom.j2")).unwrap(),
        "Retained custom instructions"
    );
    assert_eq!(e.ok(&["show", &existing])["type"], "team-change");
    assert_eq!(e.ok(&["whoami"])["default_type"], "change");
    let id = e.create(&[
        "New standard default",
        "--field",
        "scope=Standard",
        "--field",
        "acceptance_criteria=Selected",
    ]);
    assert_eq!(e.ok(&["show", &id])["type"], "change");
}
