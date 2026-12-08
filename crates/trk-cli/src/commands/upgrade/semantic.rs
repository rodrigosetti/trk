//! Review-only semantic migration inside `upgrade`; never opens a Store or runs probes.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use trk_agent::harness::{self, LaunchInput};
use trk_agent::plan::{CompileInput, Compiler, Overrides, SessionContext};
use trk_agent::prompt::{self, PromptInput};
use trk_agent::routing::RoutingConfig;
use trk_core::config::{ConfigDir, UserConfig};
use trk_core::config_v2::catalog::Catalog;
use trk_core::config_v2::graph::ImportGraph;
use trk_core::config_v2::resources::BuiltinResources;

use crate::env::Location;
use crate::install_source::{Source, Status};
use crate::schema2::Schema2;

type ReviewResult<T> = std::result::Result<T, String>;
static PROVIDER: BuiltinResources = BuiltinResources;

pub(super) fn digest(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        text.push(char::from(HEX[(byte >> 4) as usize]));
        text.push(char::from(HEX[(byte & 15) as usize]));
    }
    text
}

fn identity(path: &Path) -> Value {
    match std::fs::read(path) {
        Ok(bytes) => json!({"path": path, "sha256": digest(&bytes)}),
        Err(error) => json!({"path": path, "sha256": null, "diagnostic": error.to_string()}),
    }
}

fn unavailable(error: impl std::fmt::Display) -> Value {
    json!({"status": "unavailable", "diagnostic": error.to_string()})
}

fn inspect(result: ReviewResult<Value>) -> Value {
    match result {
        Ok(plan) => json!({"status": "available", "plan": plan}),
        Err(error) => unavailable(error),
    }
}

// Read the private, unmigrated database snapshot. Introspection supports old and
// empty databases without relying on today's Store schema or altering history.
fn issues(conn: &rusqlite::Connection) -> ReviewResult<Vec<Value>> {
    let mut statement = conn
        .prepare("PRAGMA table_info(issue)")
        .map_err(|e| e.to_string())?;
    let columns: BTreeSet<String> = statement
        .query_map([], |r| r.get(1))
        .map_err(|e| e.to_string())?
        .collect::<std::result::Result<_, _>>()
        .map_err(|e| e.to_string())?;
    if columns.is_empty() {
        return Ok(vec![]);
    }
    let content = if columns.contains("content") {
        "content"
    } else {
        "NULL"
    };
    let difficulty = if columns.contains("difficulty") {
        "difficulty"
    } else {
        "NULL"
    };
    let mut statement = conn.prepare(&format!(
        "SELECT id,title,description,type,state,priority,{content},{difficulty} FROM issue ORDER BY id"
    )).map_err(|e| e.to_string())?;
    statement
        .query_map([], |r| {
            let description: String = r.get(2)?;
            let saved: Option<String> = r.get(6)?;
            let content = match saved {
                Some(text) => serde_json::from_str::<Value>(&text).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        6,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?,
                None => json!({"kind":"legacy_description", "text":description}),
            };
            Ok(
                json!({"id":r.get::<_,String>(0)?, "title":r.get::<_,String>(1)?,
            "description":description, "type":r.get::<_,String>(3)?,
            "state":r.get::<_,String>(4)?, "priority":r.get::<_,String>(5)?,
            "content":content, "difficulty":r.get::<_,Option<String>>(7)?,
            "claim":null, "epic":null, "notes":[], "deps":{"blocked_by":[],"blocks":[]},
            "derived":{"ready":false,"blocked_by":[],"due":false,"unblocks_higher_priority":[]}}),
            )
        })
        .map_err(|e| e.to_string())?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

fn sample(name: &str) -> Value {
    let mut issue = trk_agent::check::sample_issue(&UserConfig::default());
    issue["id"] = json!("migration-preview");
    issue["title"] = json!("Migration inspection (not a filing)");
    issue["type"] = json!(name);
    issue["description"] = json!("");
    issue["content"] = json!({"kind":"legacy_description", "text":""});
    issue
}

fn prospective_worktree(loc: &Location, setting: &str) -> std::path::PathBuf {
    let path = crate::env::expand_tilde(setting);
    let root = if path.is_absolute() {
        path
    } else {
        loc.root.join(path)
    };
    root.join("migration-preview")
}

fn compile(schema: &Schema2, loc: &Location, issue: &Value) -> ReviewResult<Value> {
    let worktree = prospective_worktree(
        loc,
        schema
            .catalog
            .settings
            .run
            .worktrees
            .as_deref()
            .unwrap_or(".trk/worktrees"),
    );
    let session_dir = loc.dir.join("sessions/migration-preview");
    let binary = std::env::current_exe().map_err(|e| e.to_string())?;
    let env = BTreeMap::new();
    let base = schema.catalog.settings.run.base.clone().unwrap_or_else(|| {
        loc.git
            .as_ref()
            .map(|g| crate::env::detect_base(&g.primary))
            .unwrap_or_else(|| "main".into())
    });
    let plan = Compiler::new(&schema.catalog, schema.user.as_ref(), &schema.project)
        .compile(CompileInput {
            issue,
            epics: &[],
            note: None,
            overrides: Overrides::default(),
            session: SessionContext {
                project_root: &loc.root,
                checkout_root: loc.git.as_ref().map(|g| g.toplevel.as_path()),
                issue_worktree: Some(&worktree),
                session_dir: &session_dir,
                is_git: loc.git.is_some(),
                base: &base,
                actor: "agent:preview:migration",
                terminal: "migration-preview",
                trk_bin: &binary,
                trk_env: &env,
                gate_discovery: None,
            },
        })
        .map_err(|e| e.to_string())?;
    let mut value = plan.inspection();
    let (_, definition) = schema
        .catalog
        .select_type(issue["type"].as_str())
        .map_err(|e| e.to_string())?;
    value["meaning"] = json!(definition.description);
    value["fields"] = json!(definition.fields);
    // Inspection intentionally redacts integration secrets; pin full definitions
    // separately so a review cannot miss a command/URL or secret-only change.
    value["integration_identity"] = json!(digest(
        &serde_json::to_vec(&plan.integrations).map_err(|e| e.to_string())?
    ));
    value["integration_configuration"] = json!(plan.integrations.iter().map(|(name, integration)| {
        use trk_core::config_v2::Integration;
        match integration {
            Integration::Stdio { command, args, env } => json!({"name":name,"transport":"stdio","command":command,"args":args,"environment_keys":env.keys().collect::<Vec<_>>()}),
            Integration::Http { url, headers } => json!({"name":name,"transport":"http","url":url,"header_names":headers.keys().collect::<Vec<_>>()}),
        }
    }).collect::<Vec<_>>());
    Ok(value)
}

fn legacy(
    config: &ConfigDir,
    user: &UserConfig,
    loc: &Location,
    issue: &Value,
) -> ReviewResult<Value> {
    let routing = RoutingConfig::new(config);
    let route = routing
        .resolve(issue["type"].as_str().unwrap_or_default(), None)
        .map_err(|e| e.to_string())?;
    let agent = routing.load(&route).map_err(|e| e.to_string())?.agent;
    let profiles = harness::profiles(user).map_err(|e| e.to_string())?;
    // No installed()/choose(): enumerate static alternatives instead of guessing
    // which preference an executable probe would select on this machine.
    let preferences = agent.harness.prefer.clone().unwrap_or_default();
    let mut names = preferences.clone();
    names.extend(
        profiles
            .keys()
            .filter(|name| !preferences.contains(name))
            .cloned(),
    );
    let worktree = prospective_worktree(loc, &user.run.worktrees);
    let worktree =
        (route.worktree && loc.git.is_some()).then(|| worktree.to_string_lossy().into_owned());
    let cwd = worktree
        .as_deref()
        .unwrap_or_else(|| loc.root.to_str().unwrap_or("/"));
    let session_dir = loc.dir.join("sessions/migration-preview");
    let binary = std::env::current_exe().map_err(|e| e.to_string())?;
    let base = user.run.base.clone().unwrap_or_else(|| {
        loc.git
            .as_ref()
            .map(|g| crate::env::detect_base(&g.primary))
            .unwrap_or_else(|| "main".into())
    });
    let mut alternatives = Vec::new();
    let mut templates = BTreeMap::new();
    let mut rendered = None;
    for name in names {
        let Some(profile) = profiles.get(&name) else {
            alternatives.push(json!({"harness":name,"status":"unavailable","diagnostic":"missing harness profile"}));
            continue;
        };
        let prompts = prompt::render_prompts(
            config,
            &PromptInput {
                issue,
                epics: &[],
                project_root: &loc.root,
                config: user,
                issue_type: &route.issue_type,
                type_description: &route.description,
                type_guidance: route.guidance.as_deref(),
                agent: &agent,
                worktree: worktree.as_deref(),
                base: &base,
                verify: &user.run.verify,
                actor: "agent:preview:migration",
                harness: Some(&name),
            },
            !profile.sends_briefing(),
        )
        .map_err(|e| e.to_string())?;
        templates.extend(prompts.sources.clone());
        if rendered.is_none() {
            rendered = Some(
                json!({"instructions":prompts.instructions,"briefing":prompts.briefing,"guidance":prompts.guidance}),
            );
        }
        let result = harness::build(LaunchInput {
            issue: issue["id"].as_str().unwrap_or("migration-preview"),
            agent: &agent,
            harness: &name,
            profile,
            actor: "agent:preview:migration",
            on_behalf_of: None,
            terminal: "migration-preview",
            cwd,
            worktree: worktree.as_deref(),
            model: None,
            session_dir: &session_dir.to_string_lossy(),
            trk_bin: &binary.to_string_lossy(),
            trk_env: BTreeMap::new(),
            briefing: prompts.briefing,
            instructions: prompts.instructions,
        });
        alternatives.push(match result {
            Ok(spec) => {
                let mut secrets: Vec<String> = spec.env.values().filter(|s| !s.is_empty()).cloned().collect();
                if let Some(servers) = spec.mcp_servers["mcpServers"].as_object() {
                    for server in servers.values() {
                        if let Some(env) = server["env"].as_object() {
                            secrets.extend(env.values().filter_map(Value::as_str).filter(|s| !s.is_empty()).map(String::from));
                        }
                    }
                }
                secrets.sort_unstable_by_key(|s| std::cmp::Reverse(s.len()));
                let mut argv = spec.argv;
                for arg in &mut argv { for secret in &secrets { *arg = arg.replace(secret, "[redacted]"); } }
                json!({"harness":name,"status":"available","argv":argv,"model":spec.model,
                    "environment_keys":spec.env.keys().collect::<Vec<_>>(),"availability":"unresolved",
                    "instructions":spec.instructions,"briefing":spec.briefing})
            },
            Err(error) => json!({"harness":name,"status":"unavailable","diagnostic":error.to_string()}),
        });
    }
    if rendered.is_none() {
        let prompts = prompt::render_prompts(
            config,
            &PromptInput {
                issue,
                epics: &[],
                project_root: &loc.root,
                config: user,
                issue_type: &route.issue_type,
                type_description: &route.description,
                type_guidance: route.guidance.as_deref(),
                agent: &agent,
                worktree: worktree.as_deref(),
                base: &base,
                verify: &user.run.verify,
                actor: "agent:preview:migration",
                harness: None,
            },
            true,
        )
        .map_err(|e| e.to_string())?;
        templates.extend(prompts.sources);
        rendered = Some(
            json!({"instructions":prompts.instructions,"briefing":prompts.briefing,"guidance":prompts.guidance}),
        );
    }
    let rendered = rendered.unwrap();
    let integration_config: BTreeMap<_, _> = agent
        .mcp
        .iter()
        .map(|m| {
            (
                &m.name,
                trk_core::config_v2::Integration::Stdio {
                    command: m.command.clone(),
                    args: m.args.clone(),
                    env: m.env.clone(),
                },
            )
        })
        .collect();
    Ok(
        json!({"routing":route,"meaning":route.description,"instructions":rendered["instructions"],
        "briefing":rendered["briefing"],"guidance":rendered["guidance"],"templates":templates,
        "tools":{"legacy_level":agent.harness.builtin_tools},
        "integrations":agent.mcp.iter().map(|m| json!({"name":m.name,"command":m.command,"args":m.args,"environment_keys":m.env.keys().collect::<Vec<_>>()})).collect::<Vec<_>>(),
        "integration_identity":digest(&serde_json::to_vec(&integration_config).map_err(|e| e.to_string())?),
        "execution":{"selection":"first installed preference, otherwise installed profile; not probed", "preferences":preferences,"alternatives":alternatives},
        "workspace":{"worktree_requested":route.worktree,"worktree":worktree,"cwd":cwd},
        "deliverable":{"status":"unknown","reason":"legacy behavior is authored in templates, not typed workflow metadata"},
        "landing":{"configured":user.run.landing,"status":"review rendered templates; configuration alone does not establish a landing obligation"},
        "fields":null,"reasoning":{"status":"unknown","reason":"legacy harness argv may encode reasoning"}}),
    )
}

fn candidate(
    config: &ConfigDir,
    source: Option<&Source>,
    text: &str,
    names: &BTreeSet<String>,
    default_type: Option<&str>,
) -> ReviewResult<(String, Vec<Value>)> {
    let mut table: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
    if table.get("schema").and_then(toml::Value::as_integer) == Some(2) {
        return Ok((text.into(), vec![]));
    }
    let (alias, import, composition) = match source {
        Some(Source::Bundle { name, composition }) => ("std", name.clone(), composition.clone()),
        Some(Source::Preset { name }) => ("std", "builtin:standard@1".into(), name.clone()),
        Some(Source::Manifest { path, composition }) => ("custom", path.to_string_lossy().into_owned(), composition.clone()),
        Some(Source::Shared) => {
            let user = config.user_path.as_ref().ok_or("shared configuration is absent; no standard composition is inferred")?.join("config.toml");
            let text = std::fs::read_to_string(&user).map_err(|e| format!("{}: {e}", user.display()))?;
            let user: toml::Table = toml::from_str(&text).map_err(|e| e.to_string())?;
            if user.get("schema").and_then(toml::Value::as_integer) != Some(2) {
                return Err("shared configuration needs an explicit schema-2 mapping; minimal never activates standard implicitly".into());
            }
            ("", String::new(), String::new())
        },
        Some(Source::Custom { .. }) => return Err("directory seed has no schema-2 composition; select an explicit manifest with --from".into()),
        None => return Err("unknown install source; select --bundle, --from or --minimal explicitly; no source guessed".into()),
    };
    table.insert("schema".into(), 2.into());
    if !alias.is_empty() {
        table.insert(
            "use".into(),
            format!("{alias}.compositions.{composition}").into(),
        );
        table.insert(
            "imports".into(),
            toml::Value::Table(toml::Table::from_iter([(alias.into(), import.into())])),
        );
    }
    // These are incompatible legacy grammars, not a shallow-copy conversion.
    table.remove("harness");
    if let Some(default_type) = default_type {
        table
            .entry("issues")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
            .ok_or("issues is not a table")?
            .insert("default_type".into(), default_type.into());
    }
    if let Some(launcher) = table
        .get_mut("launcher")
        .and_then(toml::Value::as_table_mut)
    {
        let names: Vec<_> = launcher
            .iter()
            .filter(|(_, v)| v.is_table())
            .map(|(k, _)| k.clone())
            .collect();
        let mut profiles = toml::Table::new();
        for name in names {
            profiles.insert(name.clone(), launcher.remove(&name).unwrap());
        }
        if !profiles.is_empty() {
            launcher.insert("profiles".into(), profiles.into());
        }
    }
    let mut mappings = Vec::new();
    if let Some(run) = table.get_mut("run").and_then(toml::Value::as_table_mut) {
        // Landing is now a workflow binding, not an ordinary setting. The
        // selected composition proposes it; the old value remains in the diff.
        run.remove("landing");
    }
    if alias == "std" && names.contains("review") {
        let route: toml::Value = toml::from_str("type = 'std.types.review'\nagent = 'std.agents.reviewer'\nworkflow = 'std.workflows.notes'\n").map_err(|e| e.to_string())?;
        table
            .entry("routes")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
            .ok_or("routes is not a table")?
            .insert("review".into(), route);
    }
    for name in names {
        mappings.push(json!({"type":name,"reference":if alias.is_empty() { None } else {Some(format!("{alias}.types.{name}"))},
            "status":"proposed; requires semantic review, never a historical type rename"}));
    }
    Ok((
        toml::to_string_pretty(&table).map_err(|e| e.to_string())?,
        mappings,
    ))
}

fn graph_identities(graph: &ImportGraph<'_>, identities: &mut BTreeMap<String, Value>) {
    for (id, _) in graph.bundles() {
        identities.insert(
            format!("{id:?}"),
            json!({"source":id,"sha256":digest(graph.source(id).as_bytes())}),
        );
    }
}

fn template_identities(plan: &Value, identities: &mut BTreeMap<String, Value>) {
    if let Some(templates) = plan["templates"].as_object() {
        for template in templates.values() {
            if let Some(path) = template["source"].as_str() {
                identities.insert(path.into(), identity(Path::new(path)));
            }
        }
    }
    if let Some(fragments) = plan["fragments"].as_array() {
        for fragment in fragments {
            if let Some(sources) = fragment["sources"].as_array() {
                for source in sources {
                    if let Some(path) = source["identity"]["File"].as_str() {
                        identities.insert(path.into(), identity(Path::new(path)));
                    }
                }
            }
        }
    }
}

pub(super) fn preview(
    loc: &Location,
    conn: &rusqlite::Connection,
    selected: Option<&Source>,
    provenance: &Status,
    candidate_path: Option<&Path>,
) -> Value {
    let config = ConfigDir::new(&loc.dir);
    let text = std::fs::read_to_string(loc.dir.join("config.toml"));
    let existing = Schema2::load(&config).map_err(|e| e.to_string());
    let user = config.user_config().map_err(|e| e.to_string());
    let persisted = issues(conn);
    let mut diagnostics = Vec::new();
    if let Err(error) = &persisted {
        diagnostics.push(error.clone());
    }
    let persisted = persisted.unwrap_or_default();
    let mut names = BTreeSet::new();
    let configured: BTreeSet<String> = match &existing {
        Ok(Some(schema)) => schema.catalog.types.keys().cloned().collect(),
        _ => config
            .files_in("types", "toml")
            .iter()
            .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .collect(),
    };
    names.extend(configured.iter().cloned());
    names.extend(
        persisted
            .iter()
            .filter_map(|i| i["type"].as_str().map(String::from)),
    );
    let old_default = match &existing {
        Ok(Some(schema)) => schema
            .catalog
            .default_type
            .as_ref()
            .map(|f| f.value.clone()),
        _ => user.as_ref().ok().map(|u| u.issues.default_type.clone()),
    };
    if let Some(name) = &old_default {
        names.insert(name.clone());
    }
    let candidate_input = candidate_path.map(|path| {
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir().unwrap_or_default().join(path)
        };
        identity(&path)
    });
    let candidate = if let Some(path) = candidate_path {
        std::fs::read_to_string(path)
            .map(|text| (text, vec![]))
            .map_err(|e| e.to_string())
    } else {
        text.as_ref()
            .map_err(|e| e.to_string())
            .and_then(|text| candidate(&config, selected, text, &names, old_default.as_deref()))
    };
    let mut identities = BTreeMap::new();
    if let Some(Source::Manifest { path, .. } | Source::Custom { path }) = selected {
        identities.insert(path.to_string_lossy().into_owned(), identity(path));
    }
    let mut cleanup = Vec::new();
    for (layer, root) in config
        .user_path
        .iter()
        .map(|p| ("user", p))
        .chain(std::iter::once(("project", &config.path)))
    {
        for file in ["config.toml", crate::install_source::FILE] {
            let path = root.join(file);
            identities.insert(path.to_string_lossy().into_owned(), identity(&path));
        }
        let mut paths = BTreeSet::new();
        for prefix in ["agents", "types", "prompts", "harnesses"] {
            if let Err(error) = super::local_resources(root, Path::new(prefix), &mut paths) {
                diagnostics.push(error.to_string());
            }
        }
        for relative in paths {
            let path = root.join(&relative);
            let file = identity(&path);
            identities.insert(path.to_string_lossy().into_owned(), file.clone());
            cleanup.push(json!({"path":path,"relative":relative,"layer":layer,"eligible":false,"identity":file,
                "reason":"preserve: install source metadata has no original per-file seed digest; matching today's seed is not unchanged provenance"}));
        }
    }
    let proposed = candidate.as_ref().map_err(Clone::clone).and_then(|(text,_)| {
        let project = ImportGraph::from_text(&config.path.join("config.toml"), text, &PROVIDER).map_err(|e| e.to_string())?;
        graph_identities(&project, &mut identities);
        let user = if let Some(root) = &config.user_path {
            let path = root.join("config.toml");
            match std::fs::read_to_string(&path) {
                Ok(text) if !text.trim().is_empty() => {
                    let parsed: toml::Table = toml::from_str(&text).map_err(|e| e.to_string())?;
                    if parsed.is_empty() { None }
                    else if parsed.get("schema").and_then(toml::Value::as_integer) == Some(2) {
                        Some(ImportGraph::load(&path, &PROVIDER).map_err(|e| e.to_string())?)
                    } else {
                        diagnostics.push(format!("{}: legacy user configuration requires explicit migration before this candidate can apply; proposed plans below do not inherit it",path.display()));
                        None
                    }
                },
                Ok(_) => None,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.to_string()),
            }
        } else { None };
        if let Some(user) = &user { graph_identities(user, &mut identities); }
        let catalog = Catalog::resolve(user.as_ref(), &project).map_err(|e| e.to_string())?;
        Ok(Schema2 {user,project,catalog})
    });
    if let Err(error) = &proposed {
        diagnostics.push(error.clone());
    }
    if let Ok(Some(schema)) = &existing {
        graph_identities(&schema.project, &mut identities);
        if let Some(user) = &schema.user {
            graph_identities(user, &mut identities);
        }
    }
    if let Ok(schema) = &proposed {
        names.extend(schema.catalog.types.keys().cloned());
    }
    let new_default = proposed
        .as_ref()
        .ok()
        .and_then(|s| s.catalog.default_type.as_ref());
    let mut types = Vec::new();
    for name in names {
        let matching: Vec<_> = persisted.iter().filter(|i| i["type"] == name).collect();
        let fallback = sample(&name);
        let issue = matching.first().copied().unwrap_or(&fallback);
        let old = inspect(match &existing {
            Ok(Some(schema)) => compile(schema, loc, issue),
            Ok(None) => user
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|u| legacy(&config, u, loc, issue)),
            Err(error) => Err(error.clone()),
        });
        let new = inspect(
            proposed
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|schema| compile(schema, loc, issue)),
        );
        template_identities(&old["plan"], &mut identities);
        template_identities(&new["plan"], &mut identities);
        let mut changes = Vec::new();
        for field in [
            "meaning",
            "fields",
            "instructions",
            "briefing",
            "guidance",
            "fragments",
            "templates",
            "tools",
            "integrations",
            "integration_identity",
            "integration_configuration",
            "execution",
            "model",
            "reasoning",
            "workspace",
            "deliverable",
            "landing",
            "landing_kind",
            "provenance",
            "routing",
            "agent",
            "workflow",
            "compute",
            "harness",
            "type",
        ] {
            if old["plan"][field] != new["plan"][field] {
                changes
                    .push(json!({"field":field,"old":old["plan"][field],"new":new["plan"][field]}));
            }
        }
        let mut risks = Vec::new();
        if old["status"] != "available" {
            risks.push("missing or invalid legacy definition/plan; historical type is retained, mapping unresolved".to_owned());
        }
        if old["plan"]["execution"]["alternatives"]
            .as_array()
            .is_some_and(|alternatives| alternatives.iter().any(|a| a["status"] != "available"))
        {
            risks.push("one or more legacy harness alternatives cannot compile; review their diagnostics before migration".into());
        }
        if new["status"] != "available" {
            risks.push("missing or invalid proposed definition/route; map explicitly, never rename persisted types".to_owned());
        }
        if old["plan"]["tools"]["legacy_level"]
            .as_str()
            .is_some_and(|level| level != "default")
        {
            risks.push("potential policy broadening: custom legacy tool level cannot be equated with a schema-2 policy; review enforcement argv and MCP".into());
        } else if old["plan"]["tools"] != new["plan"]["tools"] {
            risks.push("tool authority equivalence is unproven; review policy and adapter enforcement, not only policy labels".into());
        }
        if old["plan"]["integration_identity"] != new["plan"]["integration_identity"] {
            risks.push("MCP/integration configuration changed; review commands, endpoints and secret identities".into());
        }
        if existing.as_ref().is_ok_and(Option::is_none) {
            risks.push("legacy project-first template includes become bundle-local; retained project files do not override imported templates".into());
            risks.push("legacy workspace/deliverable/landing intent is untyped; explicitly accept the proposed workflow, especially review".into());
        }
        types.push(json!({"type":name,"configured":configured.contains(&name),"persisted_count":matching.len(),
            "representative_issue":issue["id"],"old":old,"new":new,"changes":changes,"risks":risks}));
    }
    let legacy_descriptions: Vec<_> = persisted
        .iter()
        .filter(|i| i["content"]["kind"] == "legacy_description")
        .map(|i| json!({"id":i["id"],"type":i["type"],"text":i["content"]["text"]}))
        .collect();
    let mut artifact = json!({
        "artifact_version":1,"status":if proposed.is_ok() {"review_required"} else {"unavailable"},
        "read_only":true,"install_source":provenance,"selected_source":selected,
        "comparison_scope":"one representative persisted issue per type, or an empty legacy inspection context; static alternatives only, no executable availability probes; issue content is never invented or validated against new filing fields",
        "candidate":{"input":candidate_input,"config_toml":candidate.as_ref().ok().map(|c| &c.0),"mappings":candidate.as_ref().ok().map(|c| &c.1),"diagnostics":diagnostics},
        "default_type":{"old":old_default,"new":new_default.map(|f| &f.value),"origin":new_default.map(|f| &f.origins),"scope":"new issues only; persisted type strings unchanged"},
        "types":types,"cleanup":cleanup,"identities":{"files":identities,"issues_sha256":digest(&serde_json::to_vec(&persisted).expect("issue JSON")),"database_snapshot":conn.path().map(|path| {
            ["", "-wal", "-journal"].into_iter().map(|suffix| {
                let file = std::fs::read(format!("{path}{suffix}"));
                json!({"part":format!("database{suffix}"),"sha256":file.ok().map(|bytes| digest(&bytes))})
            }).collect::<Vec<_>>()
        }),"binary":std::env::current_exe().ok().map(|p| identity(&p))},
        "creation":{"old":{"interface":if existing.as_ref().is_ok_and(|s| s.is_some()) {"named text answers (--field name=text)"} else {"title plus optional -d/--description in legacy mode"}},"new":{"interface":"trk fields --type TYPE --json; trk create TITLE [--type TYPE] --field name=text (repeat per required field); editor: one required text input per name","validation":"resolve explicit or effective default type first; exactly one nonblank text answer per listed field; reject missing, empty, whitespace-only, duplicate and unknown names before writes; -d is not an answer","answers_invented":false}},
        "content":{"legacy_descriptions":legacy_descriptions,"preserve":"verbatim descriptions and historical answers remain readable and runnable; no retroactive required-field validation; no issue type rewrite or active-session retuning",
            "reader_template_differences":"schema-2 readers retain filing-time labels/order/origin; templates use issue.content.kind, issue.answers and issue.fields; issue.description remains original legacy text, not answers or template source",
            "conversion":{"automatic":false,"proposed":[],"requires":"explicit author-supplied valid complete named answers and acceptance; retain original description in history"}},
        "apply":{"supported":true,"review_required":true,"requirements":["review and accept candidate configuration and every type/workflow/authority change", "resolve all diagnostics, missing definitions and retained-resource collisions; migrate legacy user settings explicitly", "recompute this artifact and reject any changed source, config, binary or database identity; hash is content identity, not authorization", "remove only files with original unchanged seed receipts; current metadata supplies none", "ordinary install apply above is NOT semantic migration"]}
    });
    artifact["identities"]["artifact_sha256"] = json!(digest(
        &serde_json::to_vec(&artifact).expect("review artifact JSON")
    ));
    artifact
}
