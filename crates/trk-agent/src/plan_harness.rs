//! Pure lowering of an effective schema-2 adapter into in-memory launch data.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;
use trk_core::config_v2::{Briefing, Harness, Integration, Name, Reasoning, ToolPolicy};
use trk_core::error::{Code, Error, Result};

use crate::harness::template::{Renderer, uses_briefing};

#[derive(Clone, Copy)]
pub struct LowerInput<'a> {
    pub adapter: &'a Harness,
    pub tools: &'a ToolPolicy,
    pub integrations: &'a BTreeMap<Name, Integration>,
    pub model: Option<&'a str>,
    pub reasoning: Option<Reasoning>,
    pub context: &'a serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct LoweredHarness {
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub files: BTreeMap<String, String>,
    pub mcp_servers: serde_json::Value,
    pub send_briefing: bool,
}

// Only stdio helpers that explicitly configure tracker variables need an
// override. Unrelated integrations keep their literal settings.
const TRACKER_KEYS: [&str; 5] = [
    "TRK_HOME",
    "TRK_ACTOR",
    "TRK_RUN_ID",
    "TRK_ISSUE",
    "TRK_AGENT",
];

fn reserved(key: &str) -> bool {
    key == "TRK_AUTHORITY_GENERATION" || TRACKER_KEYS.contains(&key)
}

#[derive(Serialize)]
struct TemplateServer<'a> {
    name: &'a str,
    #[serde(flatten)]
    config: &'a serde_json::Value,
}

/// Validate the final selection before interpreting any adapter templates. This
/// function never looks up commands, expands the environment, or writes files.
///
/// # Errors
/// Rejects unsupported capabilities, missing command or context fields,
/// invalid templates, malformed argument JSON and unusable file paths.
pub fn lower(input: LowerInput<'_>) -> Result<LoweredHarness> {
    let mode = input.tools.mode();
    let transports: Vec<_> = input
        .integrations
        .values()
        .map(Integration::transport)
        .collect();
    crate::harness::validate_binding(
        input.adapter,
        input.model,
        input.reasoning,
        mode,
        &transports,
    )?;
    let command = input
        .adapter
        .command
        .as_deref()
        .ok_or_else(|| Error::new(Code::ConfigInvalid, "effective adapter has no command"))?;
    let trk_env = &input.context["trk_env"];
    let authority: BTreeMap<_, _> = TRACKER_KEYS
        .into_iter()
        .filter_map(|key| trk_env[key].as_str().map(|value| (key, value)))
        .collect();
    let mut servers = serde_json::Map::new();
    for (name, integration) in input.integrations {
        let config = match integration {
            Integration::Stdio { command, args, env } => {
                let mut env: serde_json::Map<_, _> = env
                    .iter()
                    .map(|(key, value)| (key.clone(), serde_json::Value::String(value.clone())))
                    .collect();
                if env.keys().any(|key| reserved(key)) {
                    env.retain(|key, _| !reserved(key));
                    for (&key, &value) in &authority {
                        env.insert(key.into(), value.into());
                    }
                }
                let mut config = serde_json::json!({"command": command, "args": args});
                config["env"] = serde_json::Value::Object(env);
                config
            }
            Integration::Http { url, headers } => {
                serde_json::json!({"url": url, "headers": headers})
            }
        };
        servers.insert(name.as_str().to_owned(), config);
    }
    let template_servers: Vec<_> = servers
        .iter()
        .map(|(name, config)| TemplateServer { name, config })
        .collect();
    let context = minijinja::context! {
        model => input.model.unwrap_or_default(),
        reasoning => minijinja::value::Serde(&input.reasoning),
        tools => minijinja::value::Serde(input.tools),
        tool_policy => minijinja::value::Serde(input.tools),
        trk_authority => minijinja::value::Serde(&authority),
        mcp_servers => minijinja::value::Serde(&template_servers),
        ..minijinja::Value::from(minijinja::value::Serde(input.context))
    };
    let renderer = Renderer::new()?;
    let render = |source: &str| renderer.render(source, &context);
    let args = input.adapter.args.as_deref().unwrap_or_default();
    let model_args = input
        .model
        .and(input.adapter.model_args.as_deref())
        .unwrap_or_default();
    let reasoning_args = input
        .reasoning
        .and_then(|level| input.adapter.reasoning_args.as_ref()?.get(&level))
        .map(Vec::as_slice)
        .unwrap_or_default();
    // validate_binding has already required an exact policy-mode match.
    let tool_args = input
        .adapter
        .tool_policy
        .as_ref()
        .and_then(|policies| policies.get(&mode))
        .ok_or_else(|| Error::new(Code::ConfigInvalid, "missing adapter tool policy"))?
        .as_slice();
    let groups = [
        ("{model_args}", model_args),
        ("{reasoning_args}", reasoning_args),
        ("{tool_policy_args}", tool_args),
    ];
    let fallback_groups = groups.map(|(marker, group)| {
        let marked = args.iter().any(|source| source == marker);
        if marked { &[][..] } else { group }
    });
    let prefix_args: Vec<String> = input
        .adapter
        .args_json
        .as_deref()
        .map(|source| {
            serde_json::from_str(&render(source)?).map_err(|error| {
                Error::new(
                    Code::ConfigInvalid,
                    format!("harness args_json must render a JSON array of strings: {error}"),
                )
            })
        })
        .transpose()?
        .unwrap_or_default();
    let mut arguments = Vec::with_capacity(
        1 + prefix_args.len()
            + args.len()
            + model_args.len()
            + reasoning_args.len()
            + tool_args.len(),
    );
    arguments.push(render(command)?);
    arguments.extend(prefix_args);
    let insertion = args
        .iter()
        .position(|source| uses_briefing(source))
        .unwrap_or(args.len());
    for index in 0..=args.len() {
        if index == insertion {
            for source in fallback_groups.into_iter().flatten() {
                arguments.push(render(source)?);
            }
        }
        if let Some(source) = args.get(index) {
            let sources = match source.as_str() {
                "{model_args}" => model_args,
                "{reasoning_args}" => reasoning_args,
                "{tool_policy_args}" => tool_args,
                _ => std::slice::from_ref(source),
            };
            for source in sources {
                arguments.push(render(source)?);
            }
        }
    }
    let mut env = BTreeMap::new();
    for (key, source) in input.adapter.env.iter().flatten() {
        if !reserved(key) {
            env.insert(key.clone(), render(source)?);
        }
    }
    for (key, value) in trk_env.as_object().into_iter().flatten() {
        if key != "TRK_AUTHORITY_GENERATION"
            && let Some(value) = value.as_str()
        {
            env.insert(key.clone(), value.into());
        }
    }
    let mut mcp_servers = serde_json::json!({});
    mcp_servers["mcpServers"] = serde_json::Value::Object(servers);
    let files = render_files(input.adapter, input.context, &mcp_servers, render)?;
    Ok(LoweredHarness {
        argv: arguments,
        env,
        files,
        mcp_servers,
        send_briefing: match input.adapter.briefing {
            Some(Briefing::Send) => true,
            Some(Briefing::Arg) => false,
            None => !input
                .adapter
                .args_json
                .iter()
                .chain(args)
                .any(|source| uses_briefing(source)),
        },
    })
}

fn render_files(
    adapter: &Harness,
    context: &serde_json::Value,
    mcp_servers: &serde_json::Value,
    render: impl Fn(&str) -> Result<String>,
) -> Result<BTreeMap<String, String>> {
    let mut files = BTreeMap::new();
    let context_string = |key: &str| {
        context
            .get(key)
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                Error::new(
                    Code::ConfigInvalid,
                    format!("adapter context requires string '{key}'"),
                )
            })
    };
    let session_dir = context_string("session_dir")?;
    files.insert(
        format!("{session_dir}/briefing.md"),
        context_string("briefing")?.to_owned(),
    );
    files.insert(
        format!("{session_dir}/instructions.md"),
        context_string("instructions")?.to_owned(),
    );
    files.insert(
        format!("{session_dir}/mcp.json"),
        serde_json::to_string_pretty(mcp_servers)?,
    );
    for (path, source) in adapter.files.iter().flatten() {
        let path = render(path)?;
        let path = if Path::new(&path).is_absolute() {
            path
        } else {
            let cwd = context
                .get("cwd")
                .and_then(serde_json::Value::as_str)
                .filter(|cwd| Path::new(cwd).is_absolute())
                .ok_or_else(|| {
                    Error::new(
                        Code::ConfigInvalid,
                        "relative adapter file path requires an absolute context cwd",
                    )
                })?;
            Path::new(cwd).join(path).to_string_lossy().into_owned()
        };
        files.insert(path, render(source)?);
    }
    Ok(files)
}
