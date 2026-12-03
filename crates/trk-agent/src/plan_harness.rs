//! Pure lowering of an effective schema-2 adapter into in-memory launch data.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;
use trk_core::config_v2::{
    Briefing, Harness, Integration, IntegrationTransport, Name, Reasoning, ToolMode, ToolPolicy,
};
use trk_core::error::{Code, Error, Result};

use crate::harness::template::{Renderer, uses_briefing};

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

// Templates iterate a list of named servers; the launch artifact uses the usual
// name-keyed mcpServers object. Borrow the configured values in the template view.
#[derive(Serialize)]
#[serde(untagged)]
enum TemplateServer<'a> {
    Stdio {
        name: &'a str,
        command: &'a str,
        args: &'a [String],
        env: &'a BTreeMap<String, String>,
    },
    Http {
        name: &'a str,
        url: &'a str,
        headers: &'a BTreeMap<String, String>,
    },
}

/// Validate the final selection before interpreting any adapter templates. This
/// function never looks up commands, expands the environment, or writes files.
pub fn lower(input: LowerInput<'_>) -> Result<LoweredHarness> {
    let mode = match input.tools {
        ToolPolicy::Unrestricted {} => ToolMode::Unrestricted,
        ToolPolicy::Allow { .. } => ToolMode::Allow,
        ToolPolicy::Deny { .. } => ToolMode::Deny,
        ToolPolicy::None {} => ToolMode::None,
    };
    let transports: Vec<_> = input
        .integrations
        .values()
        .map(|integration| match integration {
            Integration::Stdio { .. } => IntegrationTransport::Stdio,
            Integration::Http { .. } => IntegrationTransport::Http,
        })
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
    let mut template_servers = Vec::with_capacity(input.integrations.len());
    let mut servers = serde_json::Map::new();
    for (name, integration) in input.integrations {
        let (template, value) = match integration {
            Integration::Stdio { command, args, env } => (
                TemplateServer::Stdio {
                    name: name.as_str(),
                    command,
                    args,
                    env,
                },
                serde_json::json!({"command": command, "args": args, "env": env}),
            ),
            Integration::Http { url, headers } => (
                TemplateServer::Http {
                    name: name.as_str(),
                    url,
                    headers,
                },
                serde_json::json!({"url": url, "headers": headers}),
            ),
        };
        template_servers.push(template);
        servers.insert(name.as_str().to_owned(), value);
    }
    let context = minijinja::context! {
        model => input.model.unwrap_or_default(),
        reasoning => minijinja::value::Serde(&input.reasoning),
        tools => minijinja::value::Serde(input.tools),
        tool_policy => minijinja::value::Serde(input.tools),
        mcp_servers => minijinja::value::Serde(&template_servers),
        ..minijinja::Value::from(minijinja::value::Serde(input.context))
    };
    let renderer = Renderer::new();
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
    let tool_args = input.adapter.tool_policy.as_ref().unwrap()[&mode].as_slice();
    let groups = [
        ("{model_args}", model_args),
        ("{reasoning_args}", reasoning_args),
        ("{tool_policy_args}", tool_args),
    ];
    let fallback_groups = groups.map(|(marker, group)| {
        let marked = args.iter().any(|source| {
            source == marker || (marker == "{tool_policy_args}" && source == "{builtin_tools_args}")
        });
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
    let mut argv = Vec::with_capacity(
        1 + prefix_args.len()
            + args.len()
            + model_args.len()
            + reasoning_args.len()
            + tool_args.len(),
    );
    argv.push(render(command)?);
    argv.extend(prefix_args);
    let insertion = args
        .iter()
        .position(|source| uses_briefing(source))
        .unwrap_or(args.len());
    for index in 0..=args.len() {
        if index == insertion {
            for source in fallback_groups.into_iter().flatten() {
                argv.push(render(source)?);
            }
        }
        if let Some(source) = args.get(index) {
            let sources = match source.as_str() {
                "{model_args}" => model_args,
                "{reasoning_args}" => reasoning_args,
                "{tool_policy_args}" | "{builtin_tools_args}" => tool_args,
                // Standard adapters retain this legacy extension point; schema 2
                // has no agent-owned harness argv to insert here.
                "{agent_args}" => &[],
                _ => std::slice::from_ref(source),
            };
            for source in sources {
                argv.push(render(source)?);
            }
        }
    }
    let mut env = BTreeMap::new();
    for (key, source) in input.adapter.env.iter().flatten() {
        env.insert(key.clone(), render(source)?);
    }
    let mut files = BTreeMap::new();
    let context_string = |key: &str| {
        input
            .context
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
    let mcp_servers = serde_json::json!({"mcpServers": servers});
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
        serde_json::to_string_pretty(&mcp_servers)?,
    );
    for (path, source) in input.adapter.files.iter().flatten() {
        let path = render(path)?;
        let path = if Path::new(&path).is_absolute() {
            path
        } else {
            let cwd = input
                .context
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
    Ok(LoweredHarness {
        argv,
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
