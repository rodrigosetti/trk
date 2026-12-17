#![forbid(unsafe_code)]
#![allow(
    clippy::unwrap_used,
    reason = "fixture helpers require valid profiles, names and adapters"
)]

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};
use trk_agent::harness;
use trk_agent::plan_harness::{LowerInput, LoweredHarness, lower};
use trk_core::config_v2::{
    ComputeProfile, Harness, Integration, IntegrationTransport, Manifest, Name, Reasoning,
    ToolMode, ToolPolicy,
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

fn render(
    adapter: &Harness,
    compute: &ComputeProfile,
    servers: &BTreeMap<Name, Integration>,
) -> LoweredHarness {
    let context = json!({
        "issue": "00a7z",
        "agent": "implementer",
        "harness": compute.harness.as_ref().unwrap().name(),
        "actor": "agent:omp:session",
        "terminal": "session",
        "cwd": "/work/issue",
        "worktree": "/work/issue",
        "session_dir": "/state/session",
        "trk_command": "/bin/trk",
        "briefing_file": "/state/session/briefing.md",
        "instructions_file": "/state/session/instructions.md",
        "mcp_json_file": "/state/session/mcp.json",
        "trk_env": {
            "TRK_HOME": "/state/tracker", "TRK_ACTOR": "agent:omp:session",
            "TRK_RUN_ID": "prepared-run", "PATH": "/not-for-settings",
        },
        "briefing": BRIEFING,
        "instructions": "Selected role and task evidence remain intact.",
    });
    lower(LowerInput {
        adapter,
        tools: &ToolPolicy::Unrestricted {},
        integrations: servers,
        model: compute.model.as_deref(),
        reasoning: compute.reasoning,
        context: &context,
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
                "openai-codex/gpt-6.2-sol",
                "openai-codex/gpt-6.2-sol",
                "openai-codex/gpt-6.3-astra",
            ],
            "--thinking",
        ),
        (
            "_codex",
            "codex",
            ["gpt-6.2-sol", "gpt-6.2-sol", "gpt-6.3-astra"],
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
                "openai-codex/gpt-6.2-sol",
                "openai-codex/gpt-6.2-sol",
                "openai-codex/gpt-6.3-astra",
            ],
            "--thinking",
        ),
    ] {
        for ((tier, level), model) in [("light", "low"), ("normal", "medium"), ("deep", "high")]
            .into_iter()
            .zip(models)
        {
            let compute = compute(&manifest, &format!("{tier}{suffix}"));
            let actual = render(
                named(&manifest.harnesses, adapter_name),
                &compute,
                &BTreeMap::new(),
            );
            // Compare structured settings semantically, independently of TOML
            // and JSON key order, whitespace and quoting choices.
            let mut argv = actual.argv;
            let authority = json!({
                "TRK_HOME": "/state/tracker", "TRK_ACTOR": "agent:omp:session",
                "TRK_RUN_ID": "prepared-run",
            });
            match adapter_name {
                "codex" => {
                    assert_eq!(argv[3], "-c");
                    let config: toml::Value = toml::from_str(&argv[4]).unwrap();
                    assert_eq!(
                        serde_json::to_value(config).unwrap(),
                        json!({"shell_environment_policy": {"set": authority}})
                    );
                    argv.drain(3..5);
                }
                "claude-code" => {
                    assert_eq!(argv[3], "--settings");
                    assert_eq!(
                        serde_json::from_str::<Value>(&argv[4]).unwrap(),
                        json!({"env": authority})
                    );
                    argv.drain(3..5);
                }
                _ => {}
            }
            let mut expected: Vec<String> = match adapter_name {
                "omp" => vec![
                    "omp",
                    "--plugin-dir",
                    "/state/session/trk",
                    "--extension",
                    "/state/session/trk-issue.ts",
                ],
                "codex" => vec!["codex", "--add-dir", "/state/tracker"],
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
            assert_eq!(argv, expected, "{tier}{suffix}");
            assert!(!actual.send_briefing);
            assert_eq!(actual.files["/state/session/briefing.md"], BRIEFING);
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
        &BTreeMap::new(),
    );
    assert!(
        actual
            .argv
            .windows(2)
            .any(|pair| pair == ["--model", "openai-codex/gpt-6.2-sol"])
    );
    assert!(
        actual
            .argv
            .windows(2)
            .any(|pair| pair == ["--thinking", "medium"])
    );
}

fn servers() -> BTreeMap<Name, Integration> {
    ["docs", "other-server"]
        .into_iter()
        .map(|name| {
            (
                serde_json::from_value(json!(name)).unwrap(),
                Integration::Stdio {
                    command: "server".into(),
                    args: vec!["quoted \"arg\"\n{{ literal }}".into()],
                    env: BTreeMap::from([("TOKEN".into(), "literal <&> ' \" \\".into())]),
                },
            )
        })
        .collect()
}

#[test]
fn integrations_reach_each_harness_without_changing_briefing_delivery() {
    let manifest = manifest();
    let expected = json!({"command":"server", "args":["quoted \"arg\"\n{{ literal }}"], "env":{"TOKEN":"literal <&> ' \" \\"}});
    let integrations = servers();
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
        let actual = render(named(&manifest.harnesses, name), &compute, &integrations);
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
                for pair in actual.argv[1..].as_chunks::<2>().0 {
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
        assert_eq!(actual.files["/state/session/briefing.md"], BRIEFING);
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
}

#[test]
fn openai_adapters_accept_explicit_models_at_xhigh() {
    let manifest = manifest();
    for (name, profile, prefix, flag, value) in [
        ("omp", "normal", "openai-codex/", "--thinking", "xhigh"),
        (
            "codex",
            "normal_codex",
            "",
            "-c",
            "model_reasoning_effort=\"xhigh\"",
        ),
        ("pi", "normal_pi", "openai-codex/", "--thinking", "xhigh"),
    ] {
        let mut selected = compute(&manifest, profile);
        selected.reasoning = Some(Reasoning::Xhigh);
        for model in [
            "gpt-6-luna",
            "gpt-6.1-sol",
            "gpt-6-astra",
            "gpt-6.2-sol",
            "gpt-6.3-astra",
        ] {
            let model = format!("{prefix}{model}");
            selected.model = Some(model.clone());
            let actual = render(
                named(&manifest.harnesses, name),
                &selected,
                &BTreeMap::new(),
            );
            assert!(
                actual
                    .argv
                    .windows(2)
                    .any(|pair| pair == ["--model", model.as_str()]),
                "{name}: {model}"
            );
            assert!(
                actual.argv.windows(2).any(|pair| pair == [flag, value]),
                "{name}: {model}"
            );
        }
    }
}
