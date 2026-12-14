use super::*;

#[test]
fn run_print_creates_private_session_and_harness_files() {
    use std::os::unix::fs::PermissionsExt;

    let e = Env::new();
    e.configure(|config| {
        config["workflows"]["fixture"] = toml::Value::try_from(json!({
            "workspace": "project_root", "deliverable": "notes"
        }))
        .unwrap();
        config["bindings"]["landing"]
            .as_table_mut()
            .unwrap()
            .remove("workflows.fixture");
        config["compute"] = toml::Value::try_from(json!({
            "default": "compute.private",
            "profiles": {"private": {"harness": "harnesses.private-files"}}
        }))
        .unwrap();
    });
    let config = e.trk_dir().join("config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        config,
        format!(
            "{text}\n\
             [harnesses.private-files]\n\
             command = 'sh'\n\
             tool_policy = {{ unrestricted = [] }}\n\
             [harnesses.private-files.files]\n\
             '.generated/nested/new.json' = '{{{{ mcp_servers | tojson }}}}'\n\
             '.generated/existing.json' = '{{{{ actor }}}}'\n\
             '{{{{ session_dir }}}}/nested/profile.json' = '{{{{ actor }}}}'\n\
             '{{{{ cwd }}}}/absolute/nested/profile.json' = '{{{{ actor }}}}'\n"
        ),
    )
    .unwrap();
    let existing = e.repo().join(".generated/existing.json");
    std::fs::create_dir_all(existing.parent().unwrap()).unwrap();
    std::fs::write(
        &existing,
        "old public contents that must be replaced completely",
    )
    .unwrap();
    std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o666)).unwrap();
    let id = e.create(&["Private generated files", "--type", "research"]);

    // Set the umask only in the child, independent of concurrent tests and the host.
    let out = StdCommand::new("sh")
        .args(["-c", "umask 000; exec \"$@\"", "sh"])
        .arg(env!("CARGO_BIN_EXE_trk"))
        .args([
            "--json",
            "run",
            &id,
            "--harness",
            "harnesses.private-files",
            "--print",
            "--full",
        ])
        .current_dir(e.repo())
        .env("TRK_USER_DIR", e.user_dir())
        .env("TRK_HOME", e.trk_dir())
        .env("HOME", e.dir.path().join("home"))
        .env("TRK_ACTOR", "human:alice@example.com")
        .env("TRK_NOW", "2026-11-20T10:00:00Z")
        .env_remove("TRK_FORMAT")
        .env_remove("TRK_DIR")
        .env_remove("TRK_RUN_ID")
        .env_remove("TRK_AUTHORITY_GENERATION")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let envelope: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(envelope["ok"], true, "{envelope:#}");
    let spec = &envelope["data"];
    let session = PathBuf::from(spec["identity"]["session_dir"].as_str().unwrap());
    for dir in [
        e.trk_dir().join("sessions"),
        session.clone(),
        session.join("nested"),
        e.repo().join(".generated/nested"),
        e.repo().join("absolute"),
        e.repo().join("absolute/nested"),
    ] {
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o7777,
            0o700,
            "{}",
            dir.display()
        );
    }
    for name in ["briefing.md", "instructions.md", "mcp.json"] {
        assert!(session.join(name).is_file(), "{name}");
    }
    let actor = spec["identity"]["actor"].as_str().unwrap();
    let expected_files = [
        (
            session.join("briefing.md"),
            spec["briefing"].as_str().unwrap().to_owned(),
        ),
        (
            session.join("instructions.md"),
            spec["instructions"].as_str().unwrap().to_owned(),
        ),
        (session.join("nested/profile.json"), actor.to_owned()),
        (e.repo().join(".generated/nested/new.json"), "[]".to_owned()),
        (existing.clone(), actor.to_owned()),
        (
            e.repo().join("absolute/nested/profile.json"),
            actor.to_owned(),
        ),
    ];
    for (path, content) in expected_files {
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
            0o600,
            "{}",
            path.display()
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            content,
            "{}",
            path.display()
        );
    }
    let mcp_path = session.join("mcp.json");
    assert_eq!(
        std::fs::metadata(&mcp_path).unwrap().permissions().mode() & 0o7777,
        0o600,
    );
    let mcp: Value = serde_json::from_slice(&std::fs::read(mcp_path).unwrap()).unwrap();
    assert_eq!(mcp, json!({"mcpServers": {}}));
}

fn apply_documented_omp_override(e: &Env) -> String {
    let docs = include_str!("../../../../docs/configuration.md");
    let section = docs
        .split_once("### Models and launch arguments")
        .unwrap()
        .1;
    let example = section.split_once("```toml\n").unwrap().1;
    let example = example.split_once("```").unwrap().0;
    let overlay: toml::Value = toml::from_str(example).unwrap();
    let model = overlay["compute"]["profiles"]["project"]["model"]
        .as_str()
        .unwrap()
        .to_owned();
    e.configure(|config| {
        config.insert("compute".into(), overlay["compute"].clone());
    });
    model
}

#[test]
fn omp_session_plugins_preserve_workspace_config_and_concurrent_identities() {
    for existing in [false, true] {
        let e = Env::new();
        let model = apply_documented_omp_override(&e);
        let workspace_mcp = e.repo().join(".omp/mcp.json");
        let original = "{\"mcpServers\":{\"personal\":{\"command\":\"personal-mcp\"}}}\n";
        if existing {
            std::fs::create_dir_all(workspace_mcp.parent().unwrap()).unwrap();
            std::fs::write(&workspace_mcp, original).unwrap();
        }
        e.configure(|config| {
            config["agents"]["researcher"] = toml::Value::try_from(json!({
                "extends": "std.agents.researcher",
                "integrations": {"extra": {
                    "transport": "stdio", "command": "extra-mcp",
                    "args": ["stdio"], "env": {"TOKEN": "session-only"}
                }}
            }))
            .unwrap();
            config["routes"]["research"]["agent"] = "agents.researcher".into();
        });
        let first = e.create(&["First research", "--type", "research"]);
        let second = e.create(&["Concurrent research", "--type", "research"]);
        std::fs::create_dir_all(e.repo().join(".agents/skills/trk")).unwrap();
        std::fs::write(
            e.repo().join(".agents/skills/trk/SKILL.md"),
            "outdated skill",
        )
        .unwrap();
        let specs = std::thread::scope(|scope| {
            let a = scope.spawn(|| {
                e.ok(&[
                    "run",
                    &first,
                    "--harness",
                    "harnesses.omp",
                    "--print",
                    "--full",
                ])
            });
            let b = scope.spawn(|| {
                e.ok(&[
                    "run",
                    &second,
                    "--harness",
                    "harnesses.omp",
                    "--print",
                    "--full",
                ])
            });
            [a.join().unwrap(), b.join().unwrap()]
        });
        assert_eq!(
            std::fs::read_to_string(e.repo().join(".agents/skills/trk/SKILL.md")).unwrap(),
            "outdated skill"
        );
        assert_ne!(
            specs[0]["identity"]["session_dir"],
            specs[1]["identity"]["session_dir"]
        );
        assert_ne!(specs[0]["identity"]["actor"], specs[1]["identity"]["actor"]);
        let ops = e.create(&["Operate", "--type", "ops"]);
        let bug = e.create(&["Fix", "--type", "bug"]);
        for (id, spec, extra) in [
            (&first, specs[0].clone(), true),
            (&second, specs[1].clone(), true),
            (
                &ops,
                e.ok(&[
                    "run",
                    &ops,
                    "--harness",
                    "harnesses.omp",
                    "--print",
                    "--full",
                ]),
                false,
            ),
            (
                &bug,
                e.ok(&[
                    "run",
                    &bug,
                    "--harness",
                    "harnesses.omp",
                    "--print",
                    "--full",
                ]),
                false,
            ),
        ] {
            let session = PathBuf::from(spec["identity"]["session_dir"].as_str().unwrap());
            let plugin = session.join("trk");
            let argv = spec["execution"]["argv"].as_array().unwrap();
            assert_eq!(spec["model"], model);
            assert!(
                argv.windows(2)
                    .any(|args| args[0] == "--model" && args[1] == model)
            );
            assert!(argv.iter().any(|arg| arg == "--plugin-dir"));
            for name in [
                "briefing.md",
                "instructions.md",
                "mcp.json",
                "trk/.mcp.json",
                "trk-issue.ts",
            ] {
                assert!(session.join(name).is_file(), "{name}");
            }
            let mcp: Value =
                serde_json::from_slice(&std::fs::read(plugin.join(".mcp.json")).unwrap()).unwrap();
            let generic: Value =
                serde_json::from_slice(&std::fs::read(session.join("mcp.json")).unwrap()).unwrap();
            assert_eq!(mcp, generic);
            assert!(mcp["mcpServers"].get("trk").is_none());
            let environment_keys = spec["execution"]["environment_keys"].as_array().unwrap();
            for key in ["TRK_HOME", "TRK_ISSUE", "TRK_ACTOR", "TRK_RUN_ID"] {
                assert!(
                    environment_keys.contains(&json!(key)),
                    "{environment_keys:?}"
                );
            }
            let claim = e.ok(&["show", id])["claim"].clone();
            assert_eq!(claim["actor"], spec["identity"]["actor"]);
            assert_eq!(claim["run_id"], spec["identity"]["run_id"]);
            if extra {
                assert_eq!(
                    mcp["mcpServers"]["extra"],
                    json!({
                        "command": "extra-mcp",
                        "args": ["stdio"],
                        "env": {"TOKEN": "session-only"}
                    })
                );
            }
            if let Some(worktree) = spec["workspace"]["worktree"].as_str() {
                assert!(!Path::new(worktree).join(".agents/skills/trk").exists());
            } else {
                assert_eq!(
                    spec["workspace"]["cwd"],
                    json!(std::fs::canonicalize(e.repo()).unwrap())
                );
            }
        }
        if existing {
            assert_eq!(std::fs::read_to_string(workspace_mcp).unwrap(), original);
        } else {
            assert!(!e.repo().join(".omp").exists());
        }
    }
}

#[test]
#[ignore = "requires omp 19.4.0 on PATH; inspects real discovery without model calls"]
fn omp_live_session_plugin_discovery() {
    let e = Env::new();
    let model = apply_documented_omp_override(&e);
    let extension = e.dir.path().join("probe.mjs");
    std::fs::write(
        &extension,
        r#"import { writeFile } from "node:fs/promises";
export default function (pi) {
    pi.on("session_start", async (_event, ctx) => {
        await writeFile(process.env.TRK_OMP_PROBE, JSON.stringify({
            tools: pi.getAllTools().filter(t => t.sourceInfo.source === "mcp"),
            active: pi.getActiveTools(),
            prompt: ctx.getSystemPrompt()
        }));
        ctx.shutdown();
    });
}
"#,
    )
    .unwrap();
    let flags = [
        "--mode",
        "rpc",
        "--no-session",
        "--no-extensions",
        "--no-skills",
        "--no-rules",
        "--no-context-files",
        "--extension",
        extension.to_str().unwrap(),
    ];
    e.configure(|config| {
        let adapters: toml::Value =
            toml::from_str(include_str!("../../../../bundles/standard/compute.toml")).unwrap();
        let mut args = adapters["harnesses"]["omp"]["args"]
            .as_array()
            .unwrap()
            .clone();
        args.splice(0..0, flags.iter().copied().map(toml::Value::from));
        config["harnesses"]["omp"]
            .as_table_mut()
            .unwrap()
            .insert("args".into(), args.into());
    });
    {
        let level = "default";
        let id = e.create(&[level, "--type", "research"]);
        let probe = e.dir.path().join(format!("{level}.json"));
        let out = e
            .std_cmd()
            .env("PI_CODING_AGENT_DIR", e.dir.path().join("omp-state"))
            .env("TRK_OMP_PROBE", &probe)
            .args([
                "--json",
                "run",
                &id,
                "--harness",
                "harnesses.omp",
                "--foreground",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let record: Value =
            serde_json::from_slice(&std::fs::read(&probe).expect("omp startup probe")).unwrap();
        let tools = record["tools"].as_array().unwrap();
        assert!(
            !tools
                .iter()
                .any(|tool| tool["name"].as_str().unwrap().starts_with("mcp__trk")),
            "{record:#}"
        );
        assert!(
            record["prompt"]
                .as_array()
                .unwrap()
                .iter()
                .any(|part| part.as_str().unwrap().contains(&id)),
            "{record:#}"
        );
        assert!(!e.repo().join(".omp/mcp.json").exists());
    }
    // A fresh manual process must not discover session-bound tracker tools.
    let probe = e.dir.path().join("bare.json");
    let out = StdCommand::new("omp")
        .current_dir(e.repo())
        .env("HOME", e.dir.path().join("home"))
        .env("PI_CODING_AGENT_DIR", e.dir.path().join("omp-state"))
        .env("TRK_OMP_PROBE", &probe)
        .env_remove("TRK_ACTOR")
        .env_remove("TRK_DIR")
        .args(flags)
        .args(["--model", &model])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let record: Value = serde_json::from_slice(&std::fs::read(probe).unwrap()).unwrap();
    assert_eq!(record["tools"], json!([]), "{record:#}");
    assert!(
        !record["active"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name.as_str().unwrap().starts_with("mcp__trk")),
        "{record:#}"
    );
}
