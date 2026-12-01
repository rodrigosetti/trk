use super::*;

#[test]
fn run_print_creates_private_session_and_harness_files() {
    use std::os::unix::fs::PermissionsExt;

    let e = Env::new();
    let config = e.trk_dir().join("config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        config,
        format!(
            "{text}\n\
             [harness.private-files]\n\
             command = 'sh'\n\
             builtin_tools = {{ read-only = [] }}\n\
             [harness.private-files.files]\n\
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
            "private-files",
            "--print",
        ])
        .current_dir(e.repo())
        .env("TRK_USER_DIR", e.user_dir())
        .env("HOME", e.dir.path().join("home"))
        .env("TRK_ACTOR", "human:alice@example.com")
        .env("TRK_NOW", "2026-11-20T10:00:00Z")
        .env_remove("TRK_FORMAT")
        .env_remove("TRK_DIR")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let envelope: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(envelope["ok"], true, "{envelope:#}");
    let spec = &envelope["data"];
    let session = PathBuf::from(spec["session_dir"].as_str().unwrap());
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
    let files = spec["files"].as_object().unwrap();
    assert_eq!(files.len(), 7);
    for (path, content) in files {
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o7777,
            0o600,
            "{path}"
        );
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            content.as_str().unwrap(),
            "{path}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(existing).unwrap(),
        spec["actor"].as_str().unwrap()
    );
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
    let profile = overlay["harness"]["omp"].as_table().unwrap();
    let model = profile["model"].as_str().unwrap().to_owned();
    let path = e.trk_dir().join("config.toml");
    let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["harness"]["omp"]
        .as_table_mut()
        .unwrap()
        .extend(profile.clone());
    std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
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
        let agent_path = e.trk_dir().join("agents/researcher.toml");
        let agent = std::fs::read_to_string(&agent_path).unwrap();
        std::fs::write(
            agent_path,
            format!(
                "{agent}\n[[mcp]]\nname = 'extra'\ncommand = 'extra-mcp'\n\
                 args = ['stdio']\nenv = {{ TOKEN = 'session-only' }}\n"
            ),
        )
        .unwrap();
        let first = e.create(&["First research", "--type", "research"]);
        let second = e.create(&["Concurrent research", "--type", "research"]);
        let specs = std::thread::scope(|scope| {
            let a = scope.spawn(|| e.ok(&["run", &first, "--harness", "omp", "--print"]));
            let b = scope.spawn(|| e.ok(&["run", &second, "--harness", "omp", "--print"]));
            [a.join().unwrap(), b.join().unwrap()]
        });
        assert_ne!(specs[0]["session_dir"], specs[1]["session_dir"]);
        assert_ne!(specs[0]["actor"], specs[1]["actor"]);
        let ops = e.create(&["Operate", "--type", "ops"]);
        let bug = e.create(&["Fix", "--type", "bug"]);
        for (id, spec, extra) in [
            (&first, specs[0].clone(), true),
            (&second, specs[1].clone(), true),
            (
                &ops,
                e.ok(&["run", &ops, "--harness", "omp", "--print"]),
                false,
            ),
            (
                &bug,
                e.ok(&["run", &bug, "--harness", "omp", "--print"]),
                false,
            ),
        ] {
            let session = PathBuf::from(spec["session_dir"].as_str().unwrap());
            let plugin = session.join("trk");
            let argv = spec["argv"].as_array().unwrap();
            assert_eq!(spec["model"], model);
            assert!(
                argv.windows(2)
                    .any(|args| args[0] == "--model" && args[1] == model)
            );
            assert!(
                argv.windows(2)
                    .any(|args| args[0] == "--plugin-dir" && args[1] == json!(plugin))
            );
            for path in spec["files"].as_object().unwrap().keys() {
                assert!(Path::new(path).starts_with(&session), "{path}");
            }
            let mcp: Value =
                serde_json::from_slice(&std::fs::read(plugin.join(".mcp.json")).unwrap()).unwrap();
            let generic: Value =
                serde_json::from_slice(&std::fs::read(session.join("mcp.json")).unwrap()).unwrap();
            assert_eq!(mcp, generic);
            assert_eq!(mcp["mcpServers"]["trk"]["args"][2], id.as_str());
            assert_eq!(mcp["mcpServers"]["trk"]["args"][4], spec["actor"]);
            assert_eq!(
                mcp["mcpServers"]["trk"]["env"]["TRK_DIR"],
                json!(std::fs::canonicalize(e.trk_dir()).unwrap())
            );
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
            if let Some(worktree) = spec["worktree"].as_str() {
                assert!(!Path::new(worktree).join(".omp").exists());
            } else {
                assert_eq!(spec["cwd"], json!(std::fs::canonicalize(e.repo()).unwrap()));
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
    apply_documented_omp_override(&e);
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
    let agent_path = e.trk_dir().join("agents/researcher.toml");
    let agent = std::fs::read_to_string(&agent_path).unwrap();
    for level in ["default", "read-only"] {
        std::fs::write(
            &agent_path,
            format!(
                "{}\n[harness.args]\nomp = {}\n",
                agent.replace(
                    "builtin_tools = \"default\"",
                    &format!("builtin_tools = \"{level}\"")
                ),
                toml::Value::try_from(flags.to_vec()).unwrap()
            ),
        )
        .unwrap();
        let id = e.create(&[level, "--type", "research"]);
        let probe = e.dir.path().join(format!("{level}.json"));
        let out = e
            .std_cmd()
            .env("PI_CODING_AGENT_DIR", e.dir.path().join("omp-state"))
            .env("TRK_OMP_PROBE", &probe)
            .args(["--json", "run", &id, "--harness", "omp", "--foreground"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let record: Value =
            serde_json::from_slice(&std::fs::read(&probe).expect("omp startup probe")).unwrap();
        let tools = record["tools"].as_array().unwrap();
        let expected = e.ok(&["agent", "preview", "researcher"]);
        for tool in expected["tools"].as_array().unwrap() {
            let name = format!("mcp__trk_trk_{}", tool["name"].as_str().unwrap());
            assert!(tools.iter().any(|tool| tool["name"] == name), "{record:#}");
            assert!(
                record["active"].as_array().unwrap().contains(&json!(name)),
                "{record:#}"
            );
        }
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
    // A fresh manual process in the same checkout must not discover either
    // retained session's tools or issue-bound server instructions.
    let probe = e.dir.path().join("bare.json");
    let out = StdCommand::new("omp")
        .current_dir(e.repo())
        .env("HOME", e.dir.path().join("home"))
        .env("PI_CODING_AGENT_DIR", e.dir.path().join("omp-state"))
        .env("TRK_OMP_PROBE", &probe)
        .env_remove("TRK_ACTOR")
        .env_remove("TRK_DIR")
        .args(flags)
        .args(["--model", "openai/gpt-4.1"])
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
