#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};
use trk_agent::plan_harness::{LowerInput, LoweredHarness, lower};
use trk_core::config_v2::{
    Harness, Integration, IntegrationTransport, Name, Reasoning, ToolMode, ToolPolicy,
};
use trk_core::error::{Code, Result};

const TEXT: &str =
    "Literal {{ unknown }} {% broken {model_args} ${env:PATH}\n<&> \"quoted\" \\ end";

fn context() -> Value {
    json!({
        "cwd": "/work/issue",
        "session_dir": "/state/session",
        "briefing_file": "/state/session/briefing.md",
        "instructions_file": "/state/session/instructions.md",
        "mcp_json_file": "/state/session/mcp.json",
        "briefing": TEXT,
        "instructions": TEXT,
        "trk_command": "/bin/trk",
        "trk_env": {
            "TRK_HOME": "/project/.trk", "TRK_ACTOR": "agent:managed:session",
            "TRK_RUN_ID": "selected-run",
        },
        "issue": {"content": {"kind": "fields", "answers": {"literal": TEXT}}}
    })
}

fn adapter() -> Harness {
    Harness {
        command: Some("agent".into()),
        tool_policy: Some(BTreeMap::from([
            (ToolMode::Unrestricted, vec![]),
            (
                ToolMode::Allow,
                vec!["--allow".into(), "{{ tools.tools | tojson }}".into()],
            ),
            (
                ToolMode::Deny,
                vec!["--deny".into(), "{{ tool_policy.tools | tojson }}".into()],
            ),
            (ToolMode::None, vec!["--no-tools".into()]),
        ])),
        integrations: Some(vec![
            IntegrationTransport::Stdio,
            IntegrationTransport::Http,
        ]),
        ..Harness::default()
    }
}

fn lower_with(
    adapter: &Harness,
    tools: &ToolPolicy,
    integrations: &BTreeMap<Name, Integration>,
    model: Option<&str>,
    reasoning: Option<Reasoning>,
    context: &Value,
) -> Result<LoweredHarness> {
    lower(LowerInput {
        adapter,
        tools,
        integrations,
        model,
        reasoning,
        context,
    })
}

#[allow(
    clippy::unwrap_used,
    reason = "fixture names must be valid configuration names"
)]
fn name(text: &str) -> Name {
    serde_json::from_value(json!(text)).unwrap()
}

#[test]
fn standard_adapters_lower_real_templates_without_expanding_integration_values() {
    #[derive(Deserialize)]
    struct Standard {
        harnesses: BTreeMap<String, Harness>,
    }
    let standard: Standard =
        toml::from_str(include_str!("../../../bundles/standard/compute.toml")).unwrap();
    let integrations = BTreeMap::from([(
        name("docs"),
        Integration::Stdio {
            command: "never-execute-me".into(),
            args: vec![TEXT.into(), "two words".into()],
            env: BTreeMap::from([("TOKEN".into(), "${env:PATH}".into())]),
        },
    )]);
    for (name, model, reasoning) in [
        ("omp", "openai-codex/gpt-6.1-sol", Some(Reasoning::Medium)),
        ("claude-code", "claude-sonnet-4-6", Some(Reasoning::Medium)),
        ("codex", "gpt-6.1-sol", Some(Reasoning::Medium)),
        ("opencode", "openai/gpt-6.1-sol", None),
        ("pi", "openai-codex/gpt-6.1-sol", Some(Reasoning::Medium)),
    ] {
        let mut adapter = standard.harnesses[name].clone();
        let env = adapter.env.get_or_insert_default();
        for key in [
            "TRK_HOME",
            "TRK_ACTOR",
            "TRK_RUN_ID",
            "TRK_AUTHORITY_GENERATION",
        ] {
            env.insert(key.into(), "stale".into());
        }
        let lowered = lower_with(
            &adapter,
            &ToolPolicy::Unrestricted {},
            &integrations,
            Some(model),
            reasoning,
            &context(),
        )
        .unwrap();
        assert_eq!(lowered.env["TRK_HOME"], "/project/.trk");
        assert_eq!(lowered.env["TRK_ACTOR"], "agent:managed:session");
        assert_eq!(lowered.env["TRK_RUN_ID"], "selected-run");
        assert!(!lowered.env.contains_key("TRK_AUTHORITY_GENERATION"));
        assert!(lowered.argv.iter().any(|arg| arg == model), "{name}");
        assert!(
            !lowered.argv.iter().any(|arg| matches!(
                arg.as_str(),
                "{model_args}" | "{reasoning_args}" | "{tool_policy_args}"
            )),
            "{name}"
        );
        assert_eq!(lowered.send_briefing, name == "opencode");
        if name != "opencode" {
            assert_eq!(lowered.argv.last().unwrap(), TEXT);
        }
        assert_eq!(lowered.files["/state/session/briefing.md"], TEXT);
        assert_eq!(lowered.files["/state/session/instructions.md"], TEXT);
        let mcp: Value = serde_json::from_str(&lowered.files["/state/session/mcp.json"]).unwrap();
        assert_eq!(mcp, lowered.mcp_servers);
        assert_eq!(mcp["mcpServers"]["docs"]["env"]["TOKEN"], "${env:PATH}");
        assert_eq!(mcp["mcpServers"]["docs"]["args"][0], TEXT);
        match name {
            "omp" => {
                let config: Value =
                    serde_json::from_str(&lowered.files["/state/session/trk/.mcp.json"]).unwrap();
                assert_eq!(config, mcp);
            }
            "codex" => {
                assert_eq!(lowered.argv[1], "-c");
                for pair in lowered.argv.windows(2).filter(|pair| pair[0] == "-c") {
                    let config: toml::Value = toml::from_str(&pair[1]).unwrap();
                    if let Some(servers) = config.get("mcp_servers") {
                        let server = &servers["docs"];
                        let key = server.as_table().unwrap().keys().next().unwrap();
                        assert_eq!(
                            server[key],
                            toml::Value::try_from(&lowered.mcp_servers["mcpServers"]["docs"][key])
                                .unwrap()
                        );
                    }
                }
            }
            "opencode" => {
                let config: Value =
                    serde_json::from_str(&lowered.env["OPENCODE_CONFIG_CONTENT"]).unwrap();
                assert_eq!(
                    config["mcp"]["docs"]["command"],
                    json!(["never-execute-me", TEXT, "two words"])
                );
                assert_eq!(config["mcp"]["docs"]["environment"]["TOKEN"], "${env:PATH}");
            }
            "pi" => {
                let extension = &lowered.files["/state/session/trk-mcp.js"];
                assert!(extension.contains(&serde_json::to_string(TEXT).unwrap()));
                assert!(extension.contains("${env:PATH}"));
            }
            _ => {}
        }
    }
}

#[test]
fn final_capabilities_are_checked_before_rendering_and_never_broaden_tools() {
    let mut adapter = adapter();
    adapter.command = Some("{{ malformed".into());
    adapter.models = Some(BTreeMap::from([("chosen".into(), vec![Reasoning::Low])]));
    adapter.reasoning_args = Some(BTreeMap::from([(Reasoning::Low, vec!["--low".into()])]));
    adapter.tool_policy = Some(BTreeMap::from([(ToolMode::Unrestricted, vec![])]));
    let integrations = BTreeMap::new();
    let context = context();
    for tools in [
        ToolPolicy::Allow {
            tools: vec!["read".into()],
        },
        ToolPolicy::Deny {
            tools: vec!["write".into()],
        },
        ToolPolicy::None {},
    ] {
        let error = lower_with(
            &adapter,
            &tools,
            &integrations,
            Some("chosen"),
            None,
            &context,
        )
        .unwrap_err();
        assert_eq!(error.code(), Code::ConfigInvalid);
        assert!(error.to_string().contains("cannot enforce tool mode"));
    }
    for model in [None, Some("override")] {
        let error = lower_with(
            &adapter,
            &ToolPolicy::Unrestricted {},
            &integrations,
            model,
            None,
            &context,
        )
        .unwrap_err();
        assert!(error.to_string().contains(if model.is_none() {
            "explicit model"
        } else {
            "does not support model"
        }));
    }
    let error = lower_with(
        &adapter,
        &ToolPolicy::Unrestricted {},
        &integrations,
        Some("chosen"),
        Some(Reasoning::High),
        &context,
    )
    .unwrap_err();
    assert!(error.to_string().contains("cannot express reasoning"));
    adapter
        .reasoning_args
        .as_mut()
        .unwrap()
        .insert(Reasoning::High, vec!["--high".into()]);
    let error = lower_with(
        &adapter,
        &ToolPolicy::Unrestricted {},
        &integrations,
        Some("chosen"),
        Some(Reasoning::High),
        &context,
    )
    .unwrap_err();
    assert!(error.to_string().contains("no model capability"));
}

#[test]
fn unsupported_transports_fail_before_template_rendering() {
    for (supported, integration, rejected) in [
        (
            IntegrationTransport::Stdio,
            Integration::Http {
                url: "https://example.invalid".into(),
                headers: BTreeMap::new(),
            },
            "Http",
        ),
        (
            IntegrationTransport::Http,
            Integration::Stdio {
                command: "never-execute".into(),
                args: vec![],
                env: BTreeMap::new(),
            },
            "Stdio",
        ),
    ] {
        let mut adapter = adapter();
        adapter.command = Some("{{ malformed".into());
        adapter.integrations = Some(vec![supported]);
        let error = lower_with(
            &adapter,
            &ToolPolicy::Unrestricted {},
            &BTreeMap::from([(name("external"), integration)]),
            None,
            None,
            &context(),
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("cannot deliver {rejected}"))
        );
    }
}

#[test]
fn marker_groups_and_fallbacks_have_stable_positions() {
    let mut adapter = adapter();
    adapter.models = Some(BTreeMap::from([("chosen".into(), vec![Reasoning::Low])]));
    adapter.model_args = Some(vec!["--model".into(), "{{ model }}".into()]);
    adapter.reasoning_args = Some(BTreeMap::from([(
        Reasoning::Low,
        vec!["--reasoning".into(), "{{ reasoning }}".into()],
    )]));
    let tools = ToolPolicy::Allow {
        tools: vec!["read".into(), "search".into()],
    };
    for (args, expected) in [
        (
            vec!["prefix", "{{ briefing }}", "suffix"],
            vec![
                "agent",
                "prefix",
                "--model",
                "chosen",
                "--reasoning",
                "low",
                "--allow",
                "[\"read\",\"search\"]",
                TEXT,
                "suffix",
            ],
        ),
        (
            vec![
                "{tool_policy_args}",
                "prefix",
                "{reasoning_args}",
                "{model_args}",
                "{{ briefing }}",
            ],
            vec![
                "agent",
                "--allow",
                "[\"read\",\"search\"]",
                "prefix",
                "--reasoning",
                "low",
                "--model",
                "chosen",
                TEXT,
            ],
        ),
        (
            vec!["{tool_policy_args}", "{{ briefing | string }}"],
            vec![
                "agent",
                "--allow",
                "[\"read\",\"search\"]",
                "--model",
                "chosen",
                "--reasoning",
                "low",
                TEXT,
            ],
        ),
        (
            vec!["prefix"],
            vec![
                "agent",
                "prefix",
                "--model",
                "chosen",
                "--reasoning",
                "low",
                "--allow",
                "[\"read\",\"search\"]",
            ],
        ),
    ] {
        adapter.args = Some(args.into_iter().map(str::to_owned).collect());
        let lowered = lower_with(
            &adapter,
            &tools,
            &BTreeMap::new(),
            Some("chosen"),
            Some(Reasoning::Low),
            &context(),
        )
        .unwrap();
        assert_eq!(lowered.argv, expected);
    }
}

#[test]
fn text_and_policy_json_are_data_in_every_rendered_surface() {
    let mut adapter = adapter();
    adapter.command = Some("{{ issue.content.answers.literal }}".into());
    adapter.args_json = Some("[{{ issue.content.answers.literal | tojson }}, {{ (tools | tojson) | tojson }}, {{ (tool_policy | tojson) | tojson }}]".into());
    adapter.args = Some(vec!["{{ briefing }}".into()]);
    adapter.env = Some(BTreeMap::from([(
        "TEXT".into(),
        "{{ issue.content.answers.literal }}".into(),
    )]));
    adapter.files = Some(BTreeMap::from([
        (
            "relative.json".into(),
            "{{ issue.content.answers.literal | tojson }}".into(),
        ),
        (
            "{{ session_dir }}/instructions.md".into(),
            "override: {{ instructions }}".into(),
        ),
    ]));
    let tools = ToolPolicy::Deny {
        tools: vec!["write\"quoted".into(), "shell".into()],
    };
    let mut context = context();
    context["tools"] = json!({"mode": "unrestricted"});
    context["tool_policy"] = json!({"mode": "unrestricted"});
    let lowered = lower_with(&adapter, &tools, &BTreeMap::new(), None, None, &context).unwrap();
    assert_eq!(lowered.argv[0], TEXT);
    assert_eq!(lowered.argv[1], TEXT);
    assert_eq!(
        serde_json::from_str::<Value>(&lowered.argv[2]).unwrap(),
        serde_json::to_value(&tools).unwrap()
    );
    assert_eq!(lowered.argv[2], lowered.argv[3]);
    assert_eq!(lowered.argv[4], "--deny");
    assert_eq!(
        serde_json::from_str::<Value>(&lowered.argv[5]).unwrap(),
        json!(["write\"quoted", "shell"])
    );
    assert_eq!(lowered.argv[6], TEXT);
    assert_eq!(lowered.env["TEXT"], TEXT);
    assert_eq!(
        serde_json::from_str::<String>(&lowered.files["/work/issue/relative.json"]).unwrap(),
        TEXT
    );
    assert_eq!(
        lowered.files["/state/session/instructions.md"],
        format!("override: {TEXT}")
    );
}

#[test]
fn http_templates_keep_headers_and_urls_literal() {
    let mut adapter = adapter();
    adapter.args = Some(vec!["{{ mcp_servers | tojson }}".into()]);
    let integrations = BTreeMap::from([(
        name("remote"),
        Integration::Http {
            url: "https://example.invalid/${env:HOST}/{{ literal }}".into(),
            headers: BTreeMap::from([("Authorization".into(), "Bearer ${env:TOKEN}".into())]),
        },
    )]);
    let lowered = lower_with(
        &adapter,
        &ToolPolicy::Unrestricted {},
        &integrations,
        None,
        None,
        &context(),
    )
    .unwrap();
    let servers: Value = serde_json::from_str(&lowered.argv[1]).unwrap();
    assert_eq!(
        servers,
        json!([{"name": "remote", "url": "https://example.invalid/${env:HOST}/{{ literal }}", "headers": {"Authorization": "Bearer ${env:TOKEN}"}}])
    );
    assert_eq!(
        lowered.mcp_servers["mcpServers"]["remote"]["headers"]["Authorization"],
        "Bearer ${env:TOKEN}"
    );
}

#[test]
fn lowering_never_runs_commands_or_materializes_files() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("executed");
    let mut adapter = adapter();
    adapter.command = Some("sh".into());
    adapter.args = Some(vec!["-c".into(), format!("touch {}", marker.display())]);
    adapter.env = Some(BTreeMap::from([("PATH".into(), "${env:PATH}".into())]));
    adapter.files = Some(BTreeMap::from([(
        "written".into(),
        "{{ briefing }}".into(),
    )]));
    let mut context = context();
    context["cwd"] = json!(dir.path());
    context["session_dir"] = json!(dir.path().join("session"));
    let integrations = BTreeMap::from([(
        name("command"),
        Integration::Stdio {
            command: "sh".into(),
            args: vec!["-c".into(), format!("touch {}", marker.display())],
            env: BTreeMap::from([("PATH".into(), "${env:PATH}".into())]),
        },
    )]);
    let lowered = lower_with(
        &adapter,
        &ToolPolicy::Unrestricted {},
        &integrations,
        None,
        None,
        &context,
    )
    .unwrap();
    assert_eq!(
        lowered.argv,
        ["sh", "-c", &format!("touch {}", marker.display())]
    );
    assert_eq!(lowered.env["PATH"], "${env:PATH}");
    assert!(!marker.exists());
    assert!(!dir.path().join("written").exists());
    assert!(!dir.path().join("session").exists());
}

#[test]
fn invalid_json_arguments_and_unrooted_file_paths_are_rejected() {
    for source in ["{}", "[1]", "[\"ok\",null]", "not json"] {
        let mut adapter = adapter();
        adapter.args_json = Some(source.into());
        let error = lower_with(
            &adapter,
            &ToolPolicy::Unrestricted {},
            &BTreeMap::new(),
            None,
            None,
            &context(),
        )
        .unwrap_err();
        assert_eq!(error.code(), Code::ConfigInvalid);
        assert!(error.to_string().contains("JSON array of strings"));
    }
    let mut adapter = adapter();
    adapter.files = Some(BTreeMap::from([("relative".into(), "content".into())]));
    let mut context = context();
    context["cwd"] = json!("relative");
    let error = lower_with(
        &adapter,
        &ToolPolicy::Unrestricted {},
        &BTreeMap::new(),
        None,
        None,
        &context,
    )
    .unwrap_err();
    assert!(error.to_string().contains("absolute context cwd"));
}

#[test]
fn toml_arguments_roundtrip_nested_values_and_quoted_keys() {
    let mut adapter = adapter();
    adapter.args = Some(vec!["-c".into(), "value={{ value | toml }}".into()]);
    for value in [
        json!({
            "": {},
            "quoted \"key\"": {"dotted.key": [[], {}, {"space key": TEXT}]},
            "array": [1, 1.25, true, false, TEXT],
            "controls": "\u{0000}\u{0008}\u{000c}\u{007f}"
        }),
        json!([{"nested": [1, 2]}, [], {}]),
        json!(TEXT),
        json!(false),
        json!(42),
        json!(1.25),
    ] {
        let mut context = context();
        context["value"] = value.clone();
        let lowered = lower_with(
            &adapter,
            &ToolPolicy::Unrestricted {},
            &BTreeMap::new(),
            None,
            None,
            &context,
        )
        .unwrap();
        assert_eq!(lowered.argv[1], "-c");
        let parsed: toml::Value = toml::from_str(&lowered.argv[2]).unwrap();
        assert_eq!(parsed["value"], toml::Value::try_from(&value).unwrap());
    }
}

#[test]
fn unsupported_toml_values_keep_config_invalid_errors() {
    let mut adapter = adapter();
    adapter.args = Some(vec!["-c".into(), "value={{ value | toml }}".into()]);
    for value in [json!(null), json!([null]), json!({"nested": null})] {
        let mut context = context();
        context["value"] = value;
        let error = lower_with(
            &adapter,
            &ToolPolicy::Unrestricted {},
            &BTreeMap::new(),
            None,
            None,
            &context,
        )
        .unwrap_err();
        assert_eq!(error.code(), Code::ConfigInvalid);
        assert!(error.to_string().contains("cannot serialize profile value"));
    }
}
