//! Harness profiles and the launch spec. A profile says how to run an agent in
//! one harness: command, arguments, environment, files, and how MCP servers
//! and instructions are passed. Profiles render against a structured session
//! context using MiniJinja templates.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use trk_core::config::UserConfig;
use trk_core::error::{Code, Error, Result};

use crate::agent::AgentDef;
use trk_core::config_v2::{Harness, IntegrationTransport, Reasoning, ToolMode};

#[path = "harness_template.rs"]
pub(crate) mod template;
use template::{Renderer, uses_briefing};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessProfile {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Additional arguments prepended to `args`, rendered as a JSON string array.
    #[serde(default)]
    pub args_json: Option<String>,
    /// Default model; omitted leaves model selection to the harness.
    #[serde(default)]
    pub model: Option<String>,
    /// Added only when a model resolves, rendered with the session context.
    #[serde(default)]
    pub model_args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Files written before launch: path (relative to the working directory,
    /// or absolute after rendering) → content.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    /// Extra arguments per project-defined `builtin_tools` level; `default` is reserved.
    #[serde(default)]
    pub builtin_tools: BTreeMap<String, Vec<String>>,
    /// How the briefing reaches the harness: "arg" (the `briefing` template
    /// variable) or "send" (typed in with the launcher's send template).
    #[serde(default)]
    pub briefing: Option<String>,
}

impl HarnessProfile {
    /// Resolve tool restrictions, refusing levels this harness cannot enforce.
    pub fn builtin_args(&self, level: &str, harness: &str) -> Result<Option<&Vec<String>>> {
        if level == "default" {
            return Ok(None);
        }
        if let Some(args) = self.builtin_tools.get(level) {
            let command = Path::new(&self.command)
                .file_name()
                .and_then(|name| name.to_str());
            let read_only_sandbox = command == Some("codex")
                && args
                    .windows(2)
                    .any(|pair| pair == ["--sandbox", "read-only"]);
            let no_shell = matches!(command, Some("omp" | "claude"))
                && args.windows(2).any(|pair| {
                    pair[0] == "--tools"
                        && !pair[1]
                            .split(',')
                            .any(|tool| matches!(tool, "bash" | "Bash"))
                });
            if read_only_sandbox || no_shell {
                return Err(Error::new(Code::ConfigInvalid,
                    format!("harness '{harness}' builtin_tools.{level} prevents trk CLI access"))
                    .with_hint("use builtin_tools = \"default\", or update this custom level to allow shell commands and write access to TRK_DIR; trk MCP is no longer available"));
            }
        }
        self.builtin_tools.get(level).map(Some).ok_or_else(|| {
            Error::new(
                Code::ConfigInvalid,
                format!("harness '{harness}' cannot enforce builtin_tools = \"{level}\" (no builtin_tools.{level} in its profile)"),
            )
            .with_hint(format!(
                "define builtin_tools.{level} in [harness.{harness}] in config.toml, or choose builtin_tools = \"default\"; trk CLI sessions require shell access and write access to TRK_DIR"
            ))
        })
    }

    pub fn resolve_model<'a>(
        &'a self,
        agent: &'a AgentDef,
        harness: &str,
        explicit: Option<&'a str>,
    ) -> Option<&'a str> {
        explicit
            .or_else(|| agent.harness.model_for(harness))
            .or(self.model.as_deref())
    }

    pub fn sends_briefing(&self) -> bool {
        match self.briefing.as_deref() {
            Some("send") => true,
            Some(_) => false,
            None => !self
                .args_json
                .iter()
                .chain(&self.args)
                .any(|a| uses_briefing(a)),
        }
    }

    fn strings(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.command.as_str())
            .chain(self.args_json.as_deref())
            .chain(self.args.iter().map(String::as_str))
            .chain(self.model_args.iter().map(String::as_str))
            .chain(self.env.values().map(String::as_str))
            .chain(
                self.files
                    .iter()
                    .flat_map(|(path, content)| [path.as_str(), content.as_str()]),
            )
            .chain(self.builtin_tools.values().flatten().map(String::as_str))
    }

    pub(crate) fn validate_templates(&self) -> Result<()> {
        let renderer = Renderer::new();
        for source in self.strings() {
            renderer.validate(source)?;
        }
        Ok(())
    }
}

fn preference_values(user: &UserConfig) -> Result<&[toml::Value]> {
    let Some(value) = user.harness.get("prefer") else {
        return Ok(&[]);
    };
    let invalid = || {
        Error::new(
            Code::ConfigInvalid,
            "config.toml [harness] prefer: expected an array of strings",
        )
    };
    let values = value.as_array().ok_or_else(invalid)?;
    if values.iter().any(|value| !value.is_str()) {
        return Err(invalid());
    }
    Ok(values)
}

/// Global harness ordering, inherited only by agents without their own `prefer`.
pub fn default_preferences(user: &UserConfig) -> Result<Vec<String>> {
    Ok(preference_values(user)?
        .iter()
        .map(|value| value.as_str().unwrap().to_owned())
        .collect())
}

pub fn profiles(user: &UserConfig) -> Result<BTreeMap<String, HarnessProfile>> {
    preference_values(user)?;
    let mut out = BTreeMap::new();
    for (name, v) in &user.harness {
        if name == "prefer" {
            continue;
        }
        let p: HarnessProfile = v.clone().try_into().map_err(|e| {
            Error::new(
                Code::ConfigInvalid,
                format!("config.toml [harness.{name}]: {e}"),
            )
        })?;
        out.insert(name.clone(), p);
    }
    Ok(out)
}

/// Check a resolved schema-2 binding before rendering or executing anything.
/// Overrides must be checked again with the final model and adapter.
pub fn validate_binding(
    adapter: &Harness,
    model: Option<&str>,
    reasoning: Option<Reasoning>,
    tools: ToolMode,
    integrations: &[IntegrationTransport],
) -> Result<()> {
    let invalid = |message: String| Error::new(Code::ConfigInvalid, message);
    if !adapter
        .tool_policy
        .as_ref()
        .is_some_and(|policies| policies.contains_key(&tools))
    {
        return Err(invalid(format!(
            "adapter cannot enforce tool mode {tools:?}"
        )));
    }
    for transport in integrations {
        if !adapter.integrations.as_ref().is_some_and(|supported| {
            supported.iter().any(|candidate| {
                matches!(
                    (candidate, transport),
                    (IntegrationTransport::Stdio, IntegrationTransport::Stdio)
                        | (IntegrationTransport::Http, IntegrationTransport::Http)
                )
            })
        }) {
            return Err(invalid(format!(
                "adapter cannot deliver {transport:?} integrations"
            )));
        }
    }
    if let Some(models) = &adapter.models {
        let model = model.ok_or_else(|| invalid("adapter requires an explicit model".into()))?;
        if !models.contains_key(model) {
            return Err(invalid(format!("adapter does not support model '{model}'"))
                .with_hint("select a declared model, or explicitly extend the adapter's models capability map"));
        }
    }
    if let Some(level) = reasoning {
        if !adapter
            .reasoning_args
            .as_ref()
            .and_then(|levels| levels.get(&level))
            .is_some_and(|args| !args.is_empty())
        {
            return Err(invalid(format!(
                "adapter cannot express reasoning {level:?}"
            )));
        }
        let supported = model
            .and_then(|model| adapter.models.as_ref()?.get(model))
            .is_some_and(|levels| levels.contains(&level));
        if !supported {
            return Err(invalid(format!(
                "adapter has no model capability for reasoning {level:?} with model {model:?}"
            )));
        }
    }
    Ok(())
}

/// Is `cmd` an executable on PATH (or an existing path)?
pub fn installed(cmd: &str) -> bool {
    if cmd.contains('/') {
        return Path::new(cmd).exists();
    }
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
        .unwrap_or(false)
}

/// The harness for a run: `--harness`, else the agent's first installed
/// preference, else the first installed profile.
pub fn choose(
    agent: &AgentDef,
    profiles: &BTreeMap<String, HarnessProfile>,
    explicit: Option<&str>,
) -> Result<String> {
    if let Some(h) = explicit {
        if !profiles.contains_key(h) {
            return Err(
                Error::new(Code::NotFound, format!("no harness profile '{h}'")).with_hint(format!(
                    "profiles: {}",
                    profiles.keys().cloned().collect::<Vec<_>>().join(", ")
                )),
            );
        }
        return Ok(h.to_string());
    }
    for h in agent.harness.prefer.as_deref().unwrap_or_default() {
        if let Some(p) = profiles.get(h)
            && installed(&p.command)
        {
            return Ok(h.clone());
        }
    }
    for (h, p) in profiles {
        if installed(&p.command) {
            return Ok(h.clone());
        }
    }
    Err(Error::new(Code::NotFound, "no installed harness found")
        .with_hint("add a [harness.<name>] profile to config.toml whose command is on PATH"))
}

#[derive(Debug, Clone, Serialize)]
pub struct LaunchSpec {
    pub issue: String,
    pub agent: String,
    pub harness: String,
    pub actor: String,
    pub on_behalf_of: Option<String>,
    pub terminal: String,
    pub cwd: String,
    pub model: Option<String>,
    pub worktree: Option<String>,
    pub session_dir: String,
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Absolute path → content.
    pub files: BTreeMap<String, String>,
    pub briefing: String,
    pub send_briefing: bool,
    pub instructions: String,
    pub mcp_servers: Value,
    pub shell_command: String,
}

pub struct LaunchInput<'a> {
    pub issue: &'a str,
    pub agent: &'a AgentDef,
    pub harness: &'a str,
    pub profile: &'a HarnessProfile,
    pub actor: &'a str,
    pub on_behalf_of: Option<&'a str>,
    pub terminal: &'a str,
    pub cwd: &'a str,
    pub worktree: Option<&'a str>,
    /// One-run model override; otherwise use the agent or profile model.
    pub model: Option<&'a str>,
    pub session_dir: &'a str,
    /// Absolute path of the CLI binary, also placed on the launch PATH.
    pub trk_bin: &'a str,
    /// Project environment, including TRK_DIR and any explicit user config layer.
    pub trk_env: BTreeMap<String, String>,
    pub briefing: String,
    pub instructions: String,
}

pub fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// `${env:NAME}` in agent MCP server env values comes from trk's environment.
fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("${env:") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 6..];
        match after.find('}') {
            Some(j) => {
                out.push_str(&std::env::var(&after[..j]).unwrap_or_default());
                rest = &after[j + 1..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Expand placeholders in the template only; inserted values remain literal.
pub fn subst(s: &str, vars: &BTreeMap<&str, String>) -> String {
    let mut out = String::with_capacity(s.len());
    for part in s.split_inclusive('}') {
        let substitution = part
            .strip_suffix('}')
            .and_then(|part| part.rsplit_once('{'))
            .and_then(|(literal, key)| vars.get(key).map(|value| (literal, value.as_str())));
        let (literal, value) = substitution.unwrap_or(("", part));
        out.push_str(literal);
        out.push_str(value);
    }
    out
}

#[derive(Serialize)]
struct SessionServer<'a> {
    name: &'a str,
    command: &'a str,
    args: &'a [String],
    env: BTreeMap<String, String>,
}

pub fn build(input: LaunchInput) -> Result<LaunchSpec> {
    let builtin_args = input
        .profile
        .builtin_args(&input.agent.harness.builtin_tools, input.harness)?;
    let model = input
        .profile
        .resolve_model(input.agent, input.harness, input.model);
    let mut session_servers = Vec::with_capacity(input.agent.mcp.len());
    for server in &input.agent.mcp {
        let env: BTreeMap<_, _> = server
            .env
            .iter()
            .map(|(key, value)| (key.clone(), expand_env(value)))
            .collect();
        session_servers.push(SessionServer {
            name: &server.name,
            command: &server.command,
            args: &server.args,
            env,
        });
    }

    // The launch spec and default MCP file retain their existing generic shape.
    let mut servers = serde_json::Map::new();
    for server in &session_servers {
        servers.insert(
            server.name.to_string(),
            json!({
                "command": server.command, "args": server.args, "env": server.env,
            }),
        );
    }
    let mcp_servers = json!({"mcpServers": servers});
    let session_dir = input.session_dir.to_string();
    let context = minijinja::context! {
        name => input.terminal,
        issue => input.issue,
        model => model.unwrap_or_default(),
        actor => input.actor,
        agent => input.agent.name.as_str(),
        harness => input.harness,
        cwd => input.cwd,
        worktree => input.worktree.unwrap_or(input.cwd),
        session_dir => input.session_dir,
        briefing => input.briefing.as_str(),
        briefing_file => format!("{session_dir}/briefing.md"),
        instructions => input.instructions.as_str(),
        instructions_file => format!("{session_dir}/instructions.md"),
        mcp_json_file => format!("{session_dir}/mcp.json"),
        trk_command => input.trk_bin,
        trk_env => &input.trk_env,
        mcp_servers => minijinja::value::Serde(&session_servers),
    };
    let renderer = Renderer::new();
    let render = |source: &str| renderer.render(source, &context);
    let agent_args = input.agent.harness.args.get(input.harness);
    let model_args = model.map(|_| &input.profile.model_args);
    let arg_groups = [
        ("{builtin_tools_args}", builtin_args),
        ("{model_args}", model_args),
        ("{agent_args}", agent_args),
    ];
    let fallback_groups = arg_groups.map(|(marker, args)| {
        if input.profile.args.iter().any(|source| source == marker) {
            None
        } else {
            args
        }
    });
    let prefix_args: Vec<String> = input
        .profile
        .args_json
        .as_deref()
        .map(|source| {
            serde_json::from_str(&render(source)?).map_err(|e| {
                Error::new(
                    Code::ConfigInvalid,
                    format!("harness args_json must render a JSON array of strings: {e}"),
                )
            })
        })
        .transpose()?
        .unwrap_or_default();
    let mut argv = Vec::with_capacity(
        1 + prefix_args.len()
            + input.profile.args.len()
            + builtin_args.map_or(0, Vec::len)
            + model_args.map_or(0, Vec::len)
            + agent_args.map_or(0, Vec::len),
    );
    argv.push(render(&input.profile.command)?);
    argv.extend(prefix_args);
    let pos = input
        .profile
        .args
        .iter()
        .position(|source| uses_briefing(source))
        .unwrap_or(input.profile.args.len());
    for index in 0..=input.profile.args.len() {
        // Each unmarked group retains its default position and ordering.
        if index == pos {
            for source in fallback_groups.into_iter().flatten().flatten() {
                argv.push(render(source)?);
            }
        }
        if let Some(source) = input.profile.args.get(index) {
            let sources = match arg_groups
                .iter()
                .find(|(marker, _)| source.as_str() == *marker)
            {
                Some((_, args)) => args.map(Vec::as_slice).unwrap_or_default(),
                None => std::slice::from_ref(source),
            };
            for source in sources {
                argv.push(render(source)?);
            }
        }
    }

    let mut env = BTreeMap::new();
    for (key, source) in &input.profile.env {
        env.insert(key.clone(), render(source)?);
    }
    env.extend(input.trk_env);
    env.insert("TRK_ACTOR".into(), input.actor.to_string());
    env.insert("TRK_ISSUE".into(), input.issue.to_string());
    env.insert("TRK_AGENT".into(), input.agent.name.clone());
    let cli_dir = Path::new(input.trk_bin)
        .parent()
        .ok_or_else(|| Error::new(Code::ConfigInvalid, "trk_bin must have a parent directory"))?;
    let inherited_path = env
        .get("PATH")
        .cloned()
        .unwrap_or_else(|| std::env::var("PATH").unwrap_or_default());
    let paths =
        std::iter::once(cli_dir.to_path_buf()).chain(std::env::split_paths(&inherited_path));
    let path = std::env::join_paths(paths).map_err(|error| {
        Error::new(Code::ConfigInvalid, format!("cannot set CLI PATH: {error}"))
    })?;
    env.insert("PATH".into(), path.to_string_lossy().into_owned());
    let mut files = BTreeMap::new();
    files.insert(format!("{session_dir}/briefing.md"), input.briefing.clone());
    files.insert(
        format!("{session_dir}/instructions.md"),
        input.instructions.clone(),
    );
    files.insert(
        format!("{session_dir}/mcp.json"),
        serde_json::to_string_pretty(&mcp_servers)?,
    );
    for (path, content) in &input.profile.files {
        let path = render(path)?;
        let abs = if Path::new(&path).is_absolute() {
            path
        } else {
            format!("{}/{}", input.cwd, path)
        };
        files.insert(abs, render(content)?);
    }

    let mut sh = format!(
        "cd {} && exec env -u TRK_RUN_ID -u TRK_AUTHORITY_GENERATION",
        sh_quote(input.cwd)
    );
    for (k, v) in &env {
        sh.push_str(&format!(" {}={}", k, sh_quote(v)));
    }
    for a in [
        input.trk_bin,
        "session",
        "supervise",
        "--issue",
        input.issue,
        "--actor",
        input.actor,
        "--",
    ]
    .into_iter()
    .chain(argv.iter().map(String::as_str))
    {
        sh.push(' ');
        sh.push_str(&sh_quote(a));
    }

    Ok(LaunchSpec {
        issue: input.issue.to_string(),
        agent: input.agent.name.clone(),
        harness: input.harness.to_string(),
        model: model.map(String::from),
        actor: input.actor.to_string(),
        on_behalf_of: input.on_behalf_of.map(String::from),
        terminal: input.terminal.to_string(),
        cwd: input.cwd.to_string(),
        worktree: input.worktree.map(String::from),
        session_dir,
        argv,
        env,
        files,
        briefing: input.briefing,
        send_briefing: input.profile.sends_briefing(),
        instructions: input.instructions,
        mcp_servers,
        shell_command: sh,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(sh_quote("abc"), "abc");
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
        assert_eq!(sh_quote(""), "''");
    }

    #[test]
    fn substitution() {
        let mut v = BTreeMap::new();
        v.insert("name", "trk-x".to_string());
        assert_eq!(subst("--name={name} {other}", &v), "--name=trk-x {other}");
    }

    #[test]
    fn substitution_does_not_expand_inserted_values() {
        let keys = ["cwd", "name", "shell_command", "text", "title"];
        let value = "{name} {text} {title} {cwd} {shell_command} '\"; $(echo literal)\n雪";
        for key in keys {
            let mut vars = BTreeMap::from(keys.map(|key| (key, format!("expanded-{key}"))));
            vars.insert(key, value.to_owned());
            assert_eq!(
                subst(&format!("before {{{key}}} after"), &vars),
                format!("before {value} after")
            );
        }
    }

    #[test]
    fn substitution_preserves_literal_braces_and_unknown_placeholders() {
        let vars = BTreeMap::from([("name", "雪".to_owned()), ("empty", String::new())]);
        assert_eq!(
            subst(
                "é {other} {name}{empty}{name} {{name}} { unfinished {name",
                &vars
            ),
            "é {other} 雪雪 {雪} { unfinished {name"
        );
    }
}
