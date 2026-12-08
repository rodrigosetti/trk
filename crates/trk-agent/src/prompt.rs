//! Rendering instructions and briefings with MiniJinja. Templates live in the
//! config dir and are named by their path relative to it, so templates can
//! `{% include "prompts/_rules.md.j2" %}`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::{Value, json};
use trk_core::config::{ConfigDir, UserConfig};
use trk_core::error::{Code, Error, Result};

use crate::agent::AgentDef;
use crate::routing::Routing;

pub struct PromptInput<'a> {
    /// The issue object (`show --json` shape, with deps and derived).
    pub issue: &'a Value,
    /// Active curated epics available for follow-ups.
    pub epics: &'a [trk_core::model::Epic],
    pub project_root: &'a Path,
    pub config: &'a UserConfig,
    /// Metadata from the resolved type, independent of an agent override.
    pub issue_type: &'a str,
    pub type_description: &'a str,
    pub type_guidance: Option<&'a str>,
    pub agent: &'a AgentDef,
    pub worktree: Option<&'a str>,
    pub base: &'a str,
    pub verify: &'a str,
    pub actor: &'a str,
    pub harness: Option<&'a str>,
}

/// Shared issue context for legacy templates and schema-2 launch plans.
pub fn issue_context(issue: &Value) -> Value {
    let mut issue = issue.clone();
    let Some(object) = issue.as_object_mut() else {
        return issue;
    };
    match object
        .get("content")
        .and_then(|content| content["kind"].as_str())
    {
        Some("fields") => {
            object.remove("description");
        }
        Some("legacy_description") => {
            if let Some(text) = object["content"]["text"].as_str() {
                object.insert("description".into(), Value::String(text.to_owned()));
            }
        }
        None => {
            let text = object
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            object.insert(
                "content".into(),
                json!({"kind": "legacy_description", "text": text}),
            );
        }
        _ => {}
    }
    issue
}

/// Insert the same normalized issue into every rendering surface's variables.
pub fn rendering_context(issue: &Value, mut variables: Value) -> Value {
    variables
        .as_object_mut()
        .expect("prompt variables must be an object")
        .insert("issue".into(), issue_context(issue));
    variables
}

/// Render original filing text as data, never as MiniJinja source.
pub fn issue_text(issue: &Value) -> String {
    let content = &issue["content"];
    match content["kind"].as_str() {
        Some("legacy_description") => content["text"].as_str().unwrap_or("").to_owned(),
        Some("fields") => {
            let Some(answers) = content["answers"].as_object() else {
                return String::new();
            };
            let fields = content["fields"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mut text = String::new();
            let mut append = |name: &str, answer: &str| {
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str("## ");
                text.push_str(name);
                text.push_str("\n\n");
                text.push_str(answer);
            };
            for name in fields.iter().filter_map(Value::as_str) {
                if let Some(answer) = answers.get(name).and_then(Value::as_str) {
                    append(name, answer);
                }
            }
            // Preserve historical answers even if their snapshot omitted the name.
            for (name, answer) in answers {
                if !fields
                    .iter()
                    .any(|field| field.as_str() == Some(name.as_str()))
                    && let Some(answer) = answer.as_str()
                {
                    append(name, answer);
                }
            }
            text
        }
        _ => issue["description"].as_str().unwrap_or("").to_owned(),
    }
}

impl PromptInput<'_> {
    fn context(&self, instructions: Option<&str>) -> Value {
        rendering_context(
            self.issue,
            json!({
                "epics": self.epics,
                "project": {
                    "name": self.project_root.file_name().unwrap_or_default().to_string_lossy(),
                    "root": self.project_root,
                    "prefix": self.config.issues.prefix,
                },
                "type": {"name": self.issue_type, "description": self.type_description},
                "config": {
                    "queue": {
                        "interval": self.config.check.interval,
                        "timeout": self.config.check.timeout,
                        "max_wakes": self.config.check.max_wakes,
                    },
                    "wait": {"chat_resume": self.config.wait.chat_resume},
                    "claims": {"agent_lease": self.config.claims.agent_lease},
                    "run": {
                        "worktrees": self.config.run.worktrees,
                        "landing": self.config.run.landing,
                        "verify": self.config.run.verify,
                    },
                },
                "agent": {"name": self.agent.name, "description": self.agent.description},
                "worktree": self.worktree,
                "base": self.base,
                "verify": self.verify,
                "actor": self.actor,
                "harness": self.harness,
                "fold_instructions": instructions.is_some(),
                "instructions": instructions,
            }),
        )
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TemplateSource {
    pub source: PathBuf,
    pub layer: &'static str,
}

type Sources = Arc<Mutex<BTreeMap<String, TemplateSource>>>;

fn environment(cfg: &ConfigDir, sources: Option<Sources>) -> minijinja::Environment<'static> {
    let mut env = minijinja::Environment::new();
    let project = minijinja::path_loader(&cfg.path);
    let user = cfg.user_path.as_ref().map(minijinja::path_loader);
    let source_config = sources.as_ref().map(|_| cfg.clone());
    env.set_loader(move |name| {
        let (template, from_user) = match project(name)? {
            Some(template) => (Some(template), false),
            None => match &user {
                Some(load) => (load(name)?, true),
                None => (None, false),
            },
        };
        let template = template.map(|source| {
            trk_core::seed::upgraded_resource(name, source.source())
                .map(minijinja::TemplateSource::new).unwrap_or(source)
        });
        if template.as_ref().is_some_and(|source| legacy_prompt(source.source())) {
            return Err(minijinja::Error::new(
                minijinja::ErrorKind::InvalidOperation,
                format!("template {name} uses removed trk MCP tools; migrate custom prompts to the shared trk CLI skill (`trk show`, `trk note`, `trk create`) and remove the tools template variable; unchanged shipped prompts upgrade automatically"),
            ));
        }
        if template.is_some()
            && let (Some(sources), Some(cfg)) = (&sources, &source_config)
        {
            let (root, layer) = if from_user {
                (cfg.user_path.as_ref().unwrap(), "user")
            } else {
                (&cfg.path, "project")
            };
            sources.lock().unwrap().insert(
                name.to_string(),
                TemplateSource {
                    layer,
                    source: root.join(name),
                },
            );
        }
        Ok(template)
    });
    env
}

pub fn render_template(cfg: &ConfigDir, path: &str, ctx: &Value) -> Result<String> {
    render(&environment(cfg, None), path, ctx)
}

fn render(env: &minijinja::Environment<'_>, path: &str, ctx: &Value) -> Result<String> {
    let tmpl = env
        .get_template(path)
        .map_err(|e| Error::new(Code::ConfigInvalid, format!("template {path}: {e}")))?;
    tmpl.render(minijinja::Value::from(minijinja::value::Serde(ctx)))
        .map_err(|e| template_error(path, &e))
}

fn template_error(path: &str, error: &minijinja::Error) -> Error {
    let mut msg = format!("template {path}: {error}");
    let mut src = std::error::Error::source(error);
    while let Some(s) = src {
        msg.push_str(&format!(": {s}"));
        src = s.source();
    }
    Error::new(Code::ConfigInvalid, msg)
        .with_hint("trk MCP was removed: use the shared trk CLI skill and `trk <command> --help`; migrate legacy tool calls and the removed tools template variable in custom prompts")
}

fn legacy_prompt(source: &str) -> bool {
    [
        "get_task",
        "add_note",
        "report_followup",
        "MCP resume",
        "trk tools",
    ]
    .iter()
    .any(|legacy| source.contains(legacy))
        || minijinja::Environment::new()
            .template_from_str(source)
            .is_ok_and(|template| template.undeclared_variables(false).contains("tools"))
}

pub struct RenderedPrompts {
    pub instructions: String,
    pub briefing: String,
    pub guidance: Option<String>,
    pub sources: BTreeMap<String, TemplateSource>,
}

/// Render once while recording the templates actually used, including includes,
/// imports and inheritance. Folding must match the selected harness.
pub fn render_prompts(
    cfg: &ConfigDir,
    input: &PromptInput,
    fold_instructions: bool,
) -> Result<RenderedPrompts> {
    let sources = Sources::default();
    let env = environment(cfg, Some(sources.clone()));
    let (instructions, guidance) = render_instructions(&env, input)?;
    let fold = fold_instructions.then_some(instructions.as_str());
    let briefing = render_briefing(&env, input, fold)?;
    let mut sources = std::mem::take(&mut *sources.lock().unwrap());
    if input.type_guidance.is_some() {
        let name = format!("types/{}.toml", input.issue_type);
        let source = cfg.resolve(&name);
        sources.insert(
            format!("{name}#guidance"),
            TemplateSource {
                layer: cfg.source_layer(&source),
                source,
            },
        );
    }
    Ok(RenderedPrompts {
        instructions,
        briefing,
        guidance,
        sources,
    })
}

/// Inspect with instructions folded, as in the representative agent check context.
pub fn template_sources(
    cfg: &ConfigDir,
    input: &PromptInput,
) -> Result<BTreeMap<String, TemplateSource>> {
    Ok(render_prompts(cfg, input, true)?.sources)
}

/// Inspect an agent's templates using the same representative context as `agent check`.
pub fn agent_template_sources(
    cfg: &ConfigDir,
    agent: &AgentDef,
    user: &UserConfig,
) -> Result<BTreeMap<String, TemplateSource>> {
    let issue = crate::check::sample_issue(user);
    template_sources(
        cfg,
        &PromptInput {
            issue: &issue,
            epics: &[],
            project_root: cfg.path.parent().unwrap_or(&cfg.path),
            config: user,
            issue_type: &user.issues.default_type,
            type_description: "Sample type description",
            type_guidance: None,
            agent,
            worktree: None,
            base: user.run.base.as_deref().unwrap_or("main"),
            verify: &user.run.verify,
            actor: "agent:x:1",
            harness: None,
        },
    )
}

/// Inspect a type's guidance and agent templates using its actual routing metadata.
pub fn type_prompts(
    cfg: &ConfigDir,
    agent: &AgentDef,
    user: &UserConfig,
    routing: &Routing,
) -> Result<RenderedPrompts> {
    let mut issue = crate::check::sample_issue(user);
    issue["type"] = json!(routing.issue_type);
    render_prompts(
        cfg,
        &PromptInput {
            issue: &issue,
            epics: &[],
            project_root: cfg.path.parent().unwrap_or(&cfg.path),
            config: user,
            issue_type: &routing.issue_type,
            type_description: &routing.description,
            type_guidance: routing.guidance.as_deref(),
            agent,
            worktree: routing.worktree.then_some("/tmp/wt"),
            base: user.run.base.as_deref().unwrap_or("main"),
            verify: &user.run.verify,
            actor: "agent:x:1",
            harness: None,
        },
        true,
    )
}

const DEFAULT_INSTRUCTIONS: &str = "You are responsible for the assigned tracked issue, not restricted to it. Use the shared trk CLI skill: `trk show \"$TRK_ISSUE\" --json` reads the issue, `trk note \"$TRK_ISSUE\" \"progress\"` records progress. Use any trk command needed across issues. End each active turn with `trk close`, `trk wait`, or `trk release` for the assigned issue as appropriate; consult `trk <command> --help` for arguments. The assigned issue is your responsibility, not a permission boundary. Never treat marked trk-delivery text as a human chat reply.";

/// Rules for the whole session, delivered in the launch instructions or briefing.
pub fn instructions(cfg: &ConfigDir, input: &PromptInput) -> Result<String> {
    Ok(render_instructions(&environment(cfg, None), input)?.0)
}

fn render_instructions(
    env: &minijinja::Environment<'_>,
    input: &PromptInput,
) -> Result<(String, Option<String>)> {
    if input.agent.instructions.is_none() && input.type_guidance.is_none() {
        return Ok((DEFAULT_INSTRUCTIONS.to_string(), None));
    }
    let ctx = input.context(None);
    let mut instructions = match &input.agent.instructions {
        Some(p) => render(env, p, &ctx)?,
        None => DEFAULT_INSTRUCTIONS.to_string(),
    };
    let guidance = input
        .type_guidance
        .map(|source| {
            let name = format!("types/{}.toml#guidance", input.issue_type);
            if legacy_prompt(source) {
                return Err(Error::new(Code::ConfigInvalid,
                    format!("{name} uses removed trk MCP tools"))
                    .with_hint("replace legacy tool calls with trk CLI commands and remove the tools template variable"));
            }
            let template = env
                .template_from_named_str(&name, source)
                .map_err(|e| template_error(&name, &e))?;
            template
                .render(minijinja::Value::from(minijinja::value::Serde(&ctx)))
                .map_err(|e| template_error(&name, &e))
        })
        .transpose()?;
    if let Some(guidance) = &guidance
        && !guidance.trim().is_empty()
    {
        instructions.push_str("\n\n## Type guidance\n\n");
        instructions.push_str(guidance);
    }
    Ok((instructions, guidance))
}

/// Reject stale assignments before a launch acquires a claim or prepares work.
pub fn validate_assigned_tags(issue: &Value, tags: &BTreeMap<String, String>) -> Result<()> {
    for name in issue["tags"].as_array().into_iter().flatten() {
        let name = name.as_str().expect("issue tags are names");
        if !tags.contains_key(name) {
            let id = issue["id"].as_str().unwrap_or_default();
            return Err(Error::new(
                Code::ConfigInvalid,
                format!("assigned tag {name:?} has no project definition"),
            )
            .with_issue(id)
            .with_hint(format!(
                "remove it with `trk edit {id} --remove-tag {name}` or restore [tags].{name} in .trk/config.toml"
            )));
        }
    }
    Ok(())
}

/// Append project-approved descriptions as literal text in stable name order.
pub(crate) fn append_tag_instructions(
    briefing: &mut String,
    issue: &Value,
    tags: &BTreeMap<String, String>,
) -> Result<()> {
    validate_assigned_tags(issue, tags)?;
    let Some(assigned) = issue["tags"].as_array().filter(|names| !names.is_empty()) else {
        return Ok(());
    };
    briefing.push_str("\n\n## Tag instructions");
    for (name, description) in tags {
        if assigned
            .iter()
            .any(|assigned| assigned.as_str() == Some(name.as_str()))
        {
            briefing.push_str("\n\n### ");
            briefing.push_str(name);
            briefing.push_str("\n\n");
            briefing.push_str(description);
        }
    }
    Ok(())
}

/// The task: the initial prompt. With `fold`, session instructions are appended.
pub fn briefing(cfg: &ConfigDir, input: &PromptInput, fold: Option<&str>) -> Result<String> {
    render_briefing(&environment(cfg, None), input, fold)
}

fn render_briefing(
    env: &minijinja::Environment<'_>,
    input: &PromptInput,
    fold: Option<&str>,
) -> Result<String> {
    let mut briefing = match &input.agent.briefing {
        Some(p) => {
            let mut briefing = render(env, p, &input.context(fold))?;
            if let Some(instructions) = fold
                .filter(|instructions| !instructions.is_empty() && !briefing.contains(instructions))
            {
                briefing.push_str("\n\n## Instructions\n\n");
                briefing.push_str(instructions);
            }
            briefing
        }
        None => {
            let issue = input.issue;
            let mut s = format!(
                "Work on {} \"{}\".\n\n{}\n",
                issue["id"].as_str().unwrap_or(""),
                issue["title"].as_str().unwrap_or(""),
                issue_text(issue)
            );
            if let Some(i) = fold {
                s.push_str("\n## Instructions\n\n");
                s.push_str(i);
            }
            s
        }
    };
    briefing.push_str("\n\n");
    briefing.push_str(
        &trk_core::config_v2::gate_discovery::GateDiscovery::manual_only(
            input.issue["id"].as_str().unwrap_or_default(),
            "Named gates require schema-2 configuration",
        )
        .briefing(),
    );
    append_tag_instructions(&mut briefing, input.issue, &input.config.tags)?;
    Ok(briefing)
}
