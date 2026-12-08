use std::collections::BTreeMap;

use serde_json::{Value, json};
use trk_core::config::Level;
use trk_core::error::{Code, Error, Result};
use trk_core::view::With;

use crate::AgentCmd;
use crate::env::Env;
use crate::render::Out;

fn diag_text(d: &[trk_core::config::Diagnostic]) -> String {
    d.iter()
        .map(|x| {
            format!(
                "{:<7} {}{}",
                match x.level {
                    Level::Error => "error",
                    Level::Warning => "warning",
                },
                x.file
                    .as_ref()
                    .map(|f| format!("{f}: "))
                    .unwrap_or_default(),
                x.message
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn agent_cmd(env: &Env, cmd: AgentCmd) -> Result<Out> {
    if let Some(schema2) = &env.schema2 {
        return schema2_agent_cmd(env, schema2, cmd);
    }
    let local_config = || trk_agent::routing::RoutingConfig::new(&env.config);
    match cmd {
        AgentCmd::List => {
            let cfg = local_config();
            let agents = cfg.agents()?;
            let types = cfg.types()?;
            let profiles = trk_agent::harness::profiles(&env.user)?;
            let mut items = vec![];
            let mut text = String::new();
            for resolved in agents.values() {
                let a = &resolved.agent;
                let source = resolved.config.resolve(format!("agents/{}.toml", a.name));
                let source_layer = resolved.config.source_layer(&source);
                let templates =
                    trk_agent::prompt::agent_template_sources(&resolved.config, a, &env.user)?;
                let agent_types: Vec<_> = types.values().filter(|r| r.agent == a.name).collect();
                let models: BTreeMap<_, _> = profiles
                    .iter()
                    .map(|(name, profile)| (name, profile.resolve_model(a, name, None)))
                    .collect();
                let model_text = models
                    .iter()
                    .map(|(name, model)| format!("{name}={}", model.unwrap_or("(harness default)")))
                    .collect::<Vec<_>>()
                    .join(", ");
                text.push_str(&format!(
                    "{:<12} {}\n             harness: {}  builtin_tools: {}\n             model: {}\n             source: {} ({})\n",
                    a.name,
                    a.description.clone().unwrap_or_default(),
                    a.harness.prefer.as_deref().unwrap_or_default().join(" > "),
                    a.harness.builtin_tools,
                    model_text,
                    source.display(),
                    source_layer,
                ));
                for route in &agent_types {
                    text.push_str(&format!(
                        "             type {}: {} ({})\n",
                        route.issue_type,
                        route.type_source.display(),
                        route.type_layer,
                    ));
                }
                for (name, template) in &templates {
                    text.push_str(&format!(
                        "             template {name}: {} ({})\n",
                        template.source.display(),
                        template.layer,
                    ));
                }
                items.push(json!({"name": a.name, "description": a.description,
                                  "model": a.harness.model, "models": models, "args": a.harness.args,
                                  "source": source, "source_layer": source_layer,
                                  "prompt_directory": resolved.config.path, "templates": templates,
                                  "types": agent_types,
                                  "harness": a.harness.prefer, "builtin_tools": a.harness.builtin_tools}));
            }
            if text.is_empty() {
                text = "no agents: run `trk install`".into();
            }
            Ok(Out::Text(text, Value::Array(items)))
        }
        AgentCmd::Check => {
            let cfg = local_config();
            let d = cfg.check(&env.user);
            let errors = d.iter().filter(|x| x.level == Level::Error).count();
            if errors > 0 {
                return Err(Error::new(
                    Code::ConfigInvalid,
                    format!("{errors} problem(s) in the agent configuration"),
                )
                .with_detail(
                    "problems",
                    json!(
                        d.iter()
                            .map(|x| format!(
                                "{}{}",
                                x.file
                                    .as_ref()
                                    .map(|f| format!("{f}: "))
                                    .unwrap_or_default(),
                                x.message
                            ))
                            .collect::<Vec<_>>()
                    ),
                ));
            }
            let mut resources = json!({"agents": [], "types": [], "templates": {}});
            let mut resource_text = String::new();
            let mut templates = BTreeMap::new();
            for resolved in cfg.agents()?.values() {
                let source = resolved
                    .config
                    .resolve(format!("agents/{}.toml", resolved.agent.name));
                let layer = resolved.config.source_layer(&source);
                resources["agents"].as_array_mut().unwrap().push(json!({
                    "name": resolved.agent.name, "source": source, "source_layer": layer,
                }));
                resource_text.push_str(&format!(
                    "\nagent {}: {} ({layer})",
                    resolved.agent.name,
                    source.display(),
                ));
                templates.extend(trk_agent::prompt::agent_template_sources(
                    &resolved.config,
                    &resolved.agent,
                    &env.user,
                )?);
            }
            for route in cfg.types()?.values() {
                let resolved = cfg.load(route)?;
                let prompts = trk_agent::prompt::type_prompts(
                    &resolved.config,
                    &resolved.agent,
                    &env.user,
                    route,
                )?;
                templates.extend(prompts.sources);
                resources["types"].as_array_mut().unwrap().push(json!({
                    "name": route.issue_type, "source": route.type_source,
                    "source_layer": route.type_layer,
                    "agent": route.agent, "guidance": prompts.guidance,
                }));
                resource_text.push_str(&format!(
                    "\ntype {}: {} ({})",
                    route.issue_type,
                    route.type_source.display(),
                    route.type_layer,
                ));
                if let Some(guidance) = &prompts.guidance {
                    resource_text.push_str(&format!("\n  guidance:\n{guidance}"));
                }
            }
            for (name, template) in &templates {
                resource_text.push_str(&format!(
                    "\ntemplate {name}: {} ({})",
                    template.source.display(),
                    template.layer,
                ));
            }
            resources["templates"] = serde_json::to_value(templates)?;
            let data = json!({"ok": errors == 0, "diagnostics": d, "resources": resources});
            let mut text = if d.is_empty() {
                "agents, templates and harness profiles are fine".to_string()
            } else {
                diag_text(&d)
            };
            text.push_str(&resource_text);
            Ok(Out::Text(text, data))
        }
        AgentCmd::Preview { agent, issue } => {
            let store = trk_core::Store::open_read_only(&env.db, env.store_opts()?)?;
            let epics = store.read(env.actor.as_deref(), |c| c.epics(false))?;
            let issue_json = match &issue {
                Some(id) => store.read(env.actor.as_deref(), |c| {
                    c.show(
                        id,
                        With {
                            deps: true,
                            notes: true,
                            ..Default::default()
                        },
                    )
                })?,
                None => trk_agent::check::sample_issue(&env.user),
            };
            let cfg = trk_agent::routing::RoutingConfig::new(&env.config);
            let routing = cfg.resolve(
                issue_json["type"].as_str().unwrap_or_default(),
                Some(&agent),
            )?;
            let resolved = cfg.load(&routing)?;
            let a = resolved.agent;
            let input = trk_agent::prompt::PromptInput {
                issue: &issue_json,
                epics: &epics,
                project_root: &env.root,
                config: &env.user,
                issue_type: &routing.issue_type,
                type_description: &routing.description,
                type_guidance: routing.guidance.as_deref(),
                agent: &a,
                worktree: issue_json["claim"]["worktree"].as_str(),
                actor: "agent:<harness>:<session>",
                harness: None,
                base: &env.base(),
                verify: &env.user.run.verify,
            };
            let prompts = trk_agent::prompt::render_prompts(&resolved.config, &input, true)?;
            let instructions = prompts.instructions;
            let briefing = prompts.briefing;
            let others: Vec<Value> = a
                .mcp
                .iter()
                .map(|m| json!({"name": m.name, "command": m.command, "args": m.args}))
                .collect();
            let mut text = format!(
                "== routing ==\ntype: {} · agent: {}\ntype source: {} ({})\nagent source: {} ({})\nprompts: {}\n\n== instructions ==\n{instructions}\n\n== briefing (initial prompt) ==\n{briefing}\n",
                routing.issue_type,
                routing.agent,
                routing.type_source.display(),
                routing.type_layer,
                routing.agent_source.display(),
                routing.agent_layer,
                routing.prompt_directory.display(),
            );
            for (name, template) in &prompts.sources {
                text.push_str(&format!(
                    "\ntemplate {name}: {} ({})\n",
                    template.source.display(),
                    template.layer,
                ));
            }
            if !others.is_empty() {
                text.push_str("\n== configured MCP servers ==\n");
                for m in &a.mcp {
                    text.push_str(&format!(
                        "  {}: {} {}\n",
                        m.name,
                        m.command,
                        m.args.join(" ")
                    ));
                }
            }
            Ok(Out::Text(
                text,
                json!({"agent": a.name, "type": routing.issue_type, "routing": routing, "instructions": instructions, "briefing": briefing, "guidance": prompts.guidance, "templates": prompts.sources, "mcp": others}),
            ))
        }
    }
}

fn schema2_plan(
    env: &Env,
    schema2: &crate::schema2::Schema2,
    issue: &Value,
    epics: &[trk_core::model::Epic],
    overrides: trk_agent::plan::Overrides,
) -> Result<Value> {
    use trk_agent::plan::{CompileInput, SessionContext};

    let id = issue["id"].as_str().unwrap_or("sample");
    // Prospective paths and identities only: diagnostics never prepare a session.
    let session_dir = env.sessions_dir().join("preview");
    let worktree = env.worktrees_dir().join(id);
    let base = env.base();
    let terminal = format!("trk-{id}-preview");
    let trk_bin = std::env::current_exe()?;
    let mut trk_env = BTreeMap::from([("TRK_DIR".into(), env.dir_env())]);
    if let Some(user_dir) = std::env::var_os("TRK_USER_DIR") {
        trk_env.insert(
            "TRK_USER_DIR".into(),
            user_dir.to_string_lossy().into_owned(),
        );
    }
    let plan = schema2.compiler().compile(CompileInput {
        issue,
        epics,
        note: None,
        overrides,
        session: SessionContext {
            project_root: &env.root,
            checkout_root: env.project_git.as_ref().map(|git| git.toplevel.as_path()),
            issue_worktree: Some(&worktree),
            session_dir: &session_dir,
            is_git: env.checkout().is_some(),
            base: &base,
            actor: "agent:<harness>:<preview>",
            terminal: &terminal,
            trk_bin: &trk_bin,
            trk_env: &trk_env,
            gate_discovery: Some(
                if issue["claim"].is_object() || issue["state"] == "waiting" {
                    crate::gates::for_issue(env, id)?
                } else {
                    crate::gates::current(env, issue, Some(&worktree))?
                },
            ),
        },
    })?;
    Ok(plan.inspection())
}

fn schema2_sample(env: &Env, issue_type: &str) -> Value {
    let mut issue = trk_agent::check::sample_issue(&env.user);
    issue["type"] = json!(issue_type);
    issue["content"] = json!({"kind": "legacy_description", "text": "Sample description"});
    issue
}

fn schema2_exports(schema2: &crate::schema2::Schema2, diagnostics: &mut Vec<Value>) -> Vec<Value> {
    use trk_core::config_v2::effective::Resolver;
    use trk_core::config_v2::graph::ResourceKind;

    let mut exports = Vec::new();
    for graph in schema2.user.iter().chain(std::iter::once(&schema2.project)) {
        let resolver = Resolver::new(graph);
        for (bundle, manifest) in graph.bundles() {
            // Resolve inheritance as well as public-name existence, including
            // exports that are deliberately not activated in the catalog.
            macro_rules! resolve_exports {
                ($map:ident, $kind:ident, $method:ident) => {
                    for (name, target) in &manifest.exports.$map {
                        let result = graph
                            .resolve(
                                bundle,
                                ResourceKind::$kind,
                                target.as_str(),
                                &["exports", stringify!($map), name.as_str()],
                            )
                            .and_then(|reference| {
                                let resource = resolver.$method(&reference)?;
                                Ok(json!({
                                    "name": name.as_str(), "kind": stringify!($map),
                                    "reference": reference, "lineage": resource.lineage,
                                }))
                            });
                        match result {
                            Ok(resource) => exports.push(resource),
                            Err(error) => diagnostics.push(json!({
                                "level": "error", "message": error.to_string(),
                                "origin": error.origin, "import_chain": error.import_chain,
                            })),
                        }
                    }
                };
            }
            resolve_exports!(compositions, Composition, composition);
            resolve_exports!(types, Type, issue_type);
            resolve_exports!(agents, Agent, agent);
            resolve_exports!(compute, Compute, compute);
            resolve_exports!(harnesses, Harness, harness);
            resolve_exports!(workflows, Workflow, workflow);
            resolve_exports!(landings, Landing, landing);
            resolve_exports!(prompts, Prompt, prompt);
        }
    }
    exports
}

fn schema2_agent_cmd(env: &Env, schema2: &crate::schema2::Schema2, cmd: AgentCmd) -> Result<Out> {
    use trk_agent::plan::{Difficulty, Overrides};

    let data = match cmd {
        AgentCmd::Preview { agent, issue } => {
            let (issue, epics) = match issue {
                Some(id) => {
                    let (_snapshot, store) = env.snapshot_store()?;
                    store.read(env.actor.as_deref(), |c| {
                        Ok((
                            c.show(
                                &id,
                                With {
                                    deps: true,
                                    notes: true,
                                    ..Default::default()
                                },
                            )?,
                            c.epics(false)?,
                        ))
                    })?
                }
                None => {
                    schema2
                        .catalog
                        .select_type(None)
                        .map_err(|error| Error::new(Code::ConfigInvalid, error.to_string()))?;
                    let name = &schema2
                        .catalog
                        .default_type
                        .as_ref()
                        .expect("validated default type selection")
                        .value;
                    (schema2_sample(env, name), vec![])
                }
            };
            schema2_plan(
                env,
                schema2,
                &issue,
                &epics,
                Overrides {
                    agent: Some(agent),
                    ..Default::default()
                },
            )?
        }
        AgentCmd::List => {
            let plans = schema2
                .catalog
                .types
                .keys()
                .map(|name| {
                    schema2_plan(
                        env,
                        schema2,
                        &schema2_sample(env, name),
                        &[],
                        Overrides::default(),
                    )
                })
                .collect::<Result<Vec<_>>>()?;
            json!(plans)
        }
        AgentCmd::Check => {
            let mut diagnostics = Vec::new();
            let exports = schema2_exports(schema2, &mut diagnostics);
            let mut plans = Vec::new();
            for name in schema2.catalog.types.keys() {
                let mut issue = schema2_sample(env, name);
                for difficulty in [
                    None,
                    Some(Difficulty::Small),
                    Some(Difficulty::Standard),
                    Some(Difficulty::Hard),
                ] {
                    issue["difficulty"] = json!(difficulty);
                    match schema2_plan(env, schema2, &issue, &[], Overrides::default()) {
                        Ok(plan) => plans.push(plan),
                        Err(error) => {
                            let mut diagnostic = error.to_json();
                            diagnostic["level"] = json!("error");
                            diagnostic["type"] = json!(name);
                            diagnostic["difficulty"] = json!(difficulty);
                            diagnostics.push(diagnostic);
                        }
                    }
                }
            }
            if !diagnostics.is_empty() {
                return Err(Error::new(
                    Code::ConfigInvalid,
                    format!(
                        "{} problem(s) in the agent configuration",
                        diagnostics.len()
                    ),
                )
                .with_detail("problems", json!(diagnostics))
                .with_detail("resources", json!({"exports": exports}))
                .with_detail("plans", json!(plans)));
            }
            json!({"ok": true, "diagnostics": diagnostics, "resources": {"exports": exports}, "plans": plans})
        }
    };
    // Human and machine output share the exact same redacted inspection view.
    let text = format!(
        "Prospective schema-2 plans (availability unresolved; no probes run)\n{}",
        serde_json::to_string_pretty(&data)?
    );
    Ok(Out::Text(text, data))
}
