use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};
use trk_agent::agent::{AgentDef, McpServer};
use trk_agent::harness::{self, HarnessProfile, LaunchInput, LaunchSpec};
use trk_core::config_v2::{
    Briefing, ComputeProfile, Harness, IntegrationTransport, Manifest, Name, Reasoning, ToolMode,
};
use trk_core::error::Code;

const SOURCE: &str = include_str!("../../../bundles/standard/compute.toml");
const BRIEFING: &str = "--literal {{ briefing }} {issue}\nDon't expand or split this.";

fn manifest() -> Manifest {
    Manifest::parse(Path::new("bundles/standard/compute.toml"), SOURCE).unwrap()
}

fn named<'a, T>(map: &'a BTreeMap<Name, T>, name: &str) -> &'a T {
    map.iter().find(|(key, _)| key.as_str() == name).unwrap().1
}

// Conformance fixture expansion only; the catalog/compiler owns general resolution.
fn compute(manifest: &Manifest, name: &str) -> ComputeProfile {
    let child = named(&manifest.compute.profiles, name);
    let Some(parent) = &child.extends else {
        return child.clone();
    };
    let mut resolved = compute(manifest, parent.name());
    resolved.harness = child.harness.clone().or(resolved.harness);
    resolved.model = child.model.clone().or(resolved.model);
    resolved.reasoning = child.reasoning.or(resolved.reasoning);
    resolved
}

fn render(adapter: &Harness, compute: &ComputeProfile, servers: Vec<McpServer>) -> LaunchSpec {
    harness::validate_binding(
        adapter,
        compute.model.as_deref(),
        compute.reasoning,
        ToolMode::Unrestricted,
        if servers.is_empty() {
            &[]
        } else {
            &[IntegrationTransport::Stdio]
        },
    )
    .unwrap();
    // Exercise real legacy template rendering with the resolved reasoning group.
    // The schema-2 compiler will lower this group alongside model/tool arguments.
    let reasoning_args = compute
        .reasoning
        .map(|level| &adapter.reasoning_args.as_ref().unwrap()[&level]);
    let args = adapter
        .args
        .as_ref()
        .unwrap()
        .iter()
        .flat_map(|arg| {
            if arg == "{reasoning_args}" {
                reasoning_args.map(Vec::as_slice).unwrap_or_default()
            } else {
                std::slice::from_ref(arg)
            }
        })
        .cloned()
        .collect();
    let profile = HarnessProfile {
        command: adapter.command.clone().unwrap(),
        args,
        args_json: adapter.args_json.clone(),
        model: compute.model.clone(),
        model_args: adapter.model_args.clone().unwrap(),
        env: adapter.env.clone().unwrap_or_default(),
        files: adapter.files.clone().unwrap_or_default(),
        builtin_tools: BTreeMap::new(),
        briefing: Some(
            match adapter.briefing.unwrap() {
                Briefing::Arg => "arg",
                Briefing::Send => "send",
            }
            .into(),
        ),
    };
    let mut agent: AgentDef = toml::from_str("name = 'implementer'").unwrap();
    agent.mcp = servers;
    harness::build(LaunchInput {
        issue: "proj-abc",
        agent: &agent,
        harness: compute.harness.as_ref().unwrap().name(),
        profile: &profile,
        model: None,
        actor: "agent:omp:session",
        on_behalf_of: None,
        terminal: "session",
        cwd: "/work/issue",
        worktree: Some("/work/issue"),
        session_dir: "/state/session",
        trk_bin: "/bin/trk",
        trk_env: BTreeMap::from([("TRK_DIR".into(), "/project/.trk".into())]),
        briefing: BRIEFING.into(),
        instructions: "Selected role and task evidence remain intact.".into(),
    })
    .unwrap()
}

#[test]
fn standard_tiers_render_concrete_models_reasoning_and_literal_briefings() {
    let manifest = manifest();
    for (suffix, adapter_name, models, flag) in [
        (
            "",
            "omp",
            [
                "openai-codex/gpt-6-luna",
                "openai-codex/gpt-6.1-sol",
                "openai-codex/gpt-6-astra",
            ],
            "--thinking",
        ),
        (
            "_codex",
            "codex",
            ["gpt-6-luna", "gpt-6.1-sol", "gpt-6-astra"],
            "-c",
        ),
        (
            "_claude",
            "claude-code",
            ["claude-sonnet-4-6", "claude-sonnet-4-6", "claude-opus-4-6"],
            "--effort",
        ),
        (
            "_pi",
            "pi",
            [
                "openai-codex/gpt-6-luna",
                "openai-codex/gpt-6.1-sol",
                "openai-codex/gpt-6-astra",
            ],
            "--thinking",
        ),
    ] {
        for ((tier, level), model) in [("light", "low"), ("normal", "medium"), ("deep", "high")]
            .into_iter()
            .zip(models)
        {
            let compute = compute(&manifest, &format!("{tier}{suffix}"));
            let actual = render(named(&manifest.harnesses, adapter_name), &compute, vec![]);
            let mut expected: Vec<String> = match adapter_name {
                "omp" => vec!["omp", "--plugin-dir", "/state/session/trk"],
                "codex" => vec!["codex", "--add-dir", "/project/.trk"],
                "claude-code" => vec![
                    "claude",
                    "--mcp-config",
                    "/state/session/mcp.json",
                    "--permission-mode",
                    "dontAsk",
                    "--allowedTools",
                    "Bash,Edit,Write,NotebookEdit",
                ],
                "pi" => vec!["pi", "--extension", "/state/session/trk-mcp.js"],
                _ => unreachable!(),
            }
            .into_iter()
            .map(String::from)
            .collect();
            expected.extend([
                "--model".into(),
                model.into(),
                flag.into(),
                if flag == "-c" {
                    format!("model_reasoning_effort=\"{level}\"")
                } else {
                    level.into()
                },
                "--".into(),
                BRIEFING.into(),
            ]);
            assert_eq!(actual.argv, expected, "{tier}{suffix}");
            assert!(!actual.send_briefing);
            assert_eq!(actual.files["/state/session/briefing.md"], BRIEFING);
            assert_eq!(actual.env["TRK_ACTOR"], "agent:omp:session");
            assert_eq!(actual.env["TRK_DIR"], "/project/.trk");
            assert!(!actual.env.contains_key("PI_CODING_AGENT_DIR"));
        }
    }
    // An absent estimate selects the declared default, without a synthetic estimate.
    let default = compute(&manifest, manifest.compute.default.as_ref().unwrap().name());
    let actual = render(
        named(
            &manifest.harnesses,
            default.harness.as_ref().unwrap().name(),
        ),
        &default,
        vec![],
    );
    assert_eq!(actual.model.as_deref(), Some("openai-codex/gpt-6.1-sol"));
    assert!(
        actual
            .argv
            .windows(2)
            .any(|pair| pair == ["--thinking", "medium"])
    );
}

fn servers() -> Vec<McpServer> {
    ["docs", "other-server"]
        .into_iter()
        .map(|name| McpServer {
            name: name.into(),
            command: "server".into(),
            args: vec!["quoted \"arg\"\n{{ literal }}".into()],
            env: BTreeMap::from([("TOKEN".into(), "literal <&> ' \" \\".into())]),
        })
        .collect()
}

#[test]
fn integrations_reach_each_harness_without_changing_briefing_delivery() {
    let manifest = manifest();
    let expected = json!({"command":"server", "args":["quoted \"arg\"\n{{ literal }}"], "env":{"TOKEN":"literal <&> ' \" \\"}});
    for (name, profile) in [
        ("omp", "normal"),
        ("claude-code", "normal_claude"),
        ("codex", "normal_codex"),
        ("pi", "normal_pi"),
        ("opencode", "normal"),
    ] {
        let mut compute = compute(&manifest, profile);
        if name == "opencode" {
            compute.harness = Some(
                toml::from_str::<ComputeProfile>("harness = 'harnesses.opencode'")
                    .unwrap()
                    .harness
                    .unwrap(),
            );
            compute.model = Some("openai/gpt-6.1-sol".into());
            compute.reasoning = None;
        }
        let actual = render(named(&manifest.harnesses, name), &compute, servers());
        match name {
            "omp" | "claude-code" => {
                let path = if name == "omp" {
                    "/state/session/trk/.mcp.json"
                } else {
                    "/state/session/mcp.json"
                };
                let config: Value = serde_json::from_str(&actual.files[path]).unwrap();
                assert_eq!(config["mcpServers"]["docs"], expected);
                assert_eq!(config["mcpServers"]["other-server"], expected);
            }
            "codex" => {
                let mut config = toml::Table::new();
                for pair in actual.argv[1..].chunks_exact(2) {
                    if pair[0] != "-c" || !pair[1].starts_with("mcp_servers.") {
                        break;
                    }
                    let value: toml::Table = toml::from_str(&pair[1]).unwrap();
                    let field = pair[1]
                        .split('=')
                        .next()
                        .unwrap()
                        .rsplit('.')
                        .next()
                        .unwrap();
                    config.insert(field.into(), value["mcp_servers"]["docs"][field].clone());
                    if field == "env" {
                        break;
                    }
                }
                assert_eq!(serde_json::to_value(config).unwrap(), expected);
            }
            "opencode" => {
                let config: Value =
                    serde_json::from_str(&actual.env["OPENCODE_CONFIG_CONTENT"]).unwrap();
                assert_eq!(
                    config["mcp"]["docs"]["command"],
                    json!(["server", "quoted \"arg\"\n{{ literal }}"])
                );
                assert_eq!(config["mcp"]["docs"]["environment"], expected["env"]);
                assert!(actual.send_briefing);
                assert!(!actual.argv.iter().any(|arg| arg == BRIEFING));
            }
            "pi" => {
                // Parse the actual registration arguments, including JS-safe JSON escaping.
                let script = &actual.files["/state/session/trk-mcp.js"];
                for server in ["docs", "other-server"] {
                    let prefix = format!("pi.registerMcpServer({server:?}, ");
                    let config = script
                        .lines()
                        .find_map(|line| line.strip_prefix(&prefix))
                        .unwrap();
                    assert_eq!(
                        serde_json::from_str::<Value>(config.strip_suffix(");").unwrap()).unwrap(),
                        expected
                    );
                }
            }
            _ => unreachable!(),
        }
        assert_eq!(actual.briefing, BRIEFING);
    }
}

#[test]
fn unsupported_overrides_fail_instead_of_erasing_reasoning_or_broadening_tools() {
    let manifest = manifest();
    for (name, adapter) in &manifest.harnesses {
        let (model, supported) = adapter.models.as_ref().unwrap().iter().next().unwrap();
        for tools in [ToolMode::Allow, ToolMode::Deny, ToolMode::None] {
            let error =
                harness::validate_binding(adapter, Some(model), None, tools, &[]).unwrap_err();
            assert_eq!(error.code(), Code::ConfigInvalid);
            assert!(
                error.message().contains("cannot enforce"),
                "{name:?}: {error}"
            );
        }
        for level in [
            Reasoning::None,
            Reasoning::Minimal,
            Reasoning::Low,
            Reasoning::Medium,
            Reasoning::High,
            Reasoning::Xhigh,
        ]
        .into_iter()
        .filter(|level| !supported.contains(level))
        {
            assert!(
                harness::validate_binding(
                    adapter,
                    Some(model),
                    Some(level),
                    ToolMode::Unrestricted,
                    &[]
                )
                .is_err()
            );
        }
        assert!(
            harness::validate_binding(
                adapter,
                Some("unknown-model"),
                None,
                ToolMode::Unrestricted,
                &[]
            )
            .is_err()
        );
        assert!(
            harness::validate_binding(adapter, None, None, ToolMode::Unrestricted, &[]).is_err()
        );
        assert!(
            harness::validate_binding(
                adapter,
                Some(model),
                None,
                ToolMode::Unrestricted,
                &[IntegrationTransport::Http]
            )
            .is_err()
        );
    }
    let opencode = named(&manifest.harnesses, "opencode");
    for level in [
        Reasoning::Low,
        Reasoning::Medium,
        Reasoning::High,
        Reasoning::Xhigh,
    ] {
        assert!(
            harness::validate_binding(
                opencode,
                Some("openai/gpt-6.1-sol"),
                Some(level),
                ToolMode::Unrestricted,
                &[]
            )
            .is_err()
        );
    }
    let claude = named(&manifest.harnesses, "claude-code");
    assert!(
        harness::validate_binding(
            claude,
            Some("claude-opus-4-6"),
            Some(Reasoning::Xhigh),
            ToolMode::Unrestricted,
            &[]
        )
        .is_err()
    );

    let mut codex = named(&manifest.harnesses, "codex").clone();
    codex
        .models
        .as_mut()
        .unwrap()
        .get_mut("gpt-6.1-sol")
        .unwrap()
        .retain(|level| *level != Reasoning::High);
    assert!(
        harness::validate_binding(
            &codex,
            Some("gpt-6.1-sol"),
            Some(Reasoning::High),
            ToolMode::Unrestricted,
            &[]
        )
        .is_err()
    );
    codex.models = None;
    assert!(
        harness::validate_binding(
            &codex,
            Some("gpt-6.1-sol"),
            Some(Reasoning::Medium),
            ToolMode::Unrestricted,
            &[]
        )
        .is_err()
    );
    codex = named(&manifest.harnesses, "codex").clone();
    codex
        .reasoning_args
        .as_mut()
        .unwrap()
        .insert(Reasoning::Medium, vec![]);
    assert!(
        harness::validate_binding(
            &codex,
            Some("gpt-6.1-sol"),
            Some(Reasoning::Medium),
            ToolMode::Unrestricted,
            &[]
        )
        .is_err()
    );

    let mut supported = compute(&manifest, "normal_codex");
    supported.model = Some("gpt-6-astra".into());
    supported.reasoning = Some(Reasoning::Xhigh);
    let actual = render(named(&manifest.harnesses, "codex"), &supported, vec![]);
    assert!(
        actual
            .argv
            .windows(2)
            .any(|pair| pair == ["--model", "gpt-6-astra"])
    );
    assert!(
        actual
            .argv
            .windows(2)
            .any(|pair| pair == ["-c", "model_reasoning_effort=\"xhigh\""])
    );
}
