//! Review-only semantic migration inside `upgrade`; never opens a Store or runs probes.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use trk_agent::plan::{CompileInput, Compiler, Overrides, SessionContext};
use trk_core::config::ConfigDir;
use trk_core::config_v2::catalog::Catalog;
use trk_core::config_v2::graph::ImportGraph;
use trk_core::config_v2::resources::BuiltinResources;

use crate::env::Location;
use crate::install_source::{Source, Status};
use crate::schema2::Schema2;

type ReviewResult<T> = std::result::Result<T, String>;
static PROVIDER: BuiltinResources = BuiltinResources;

pub(super) fn digest(bytes: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::digest;

    #[test]
    fn digest_preserves_lowercase_width_and_leading_zeroes() {
        for (bytes, expected) in [
            (
                "",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                "abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                "286",
                "00328ce57bbc14b33bd6695bc8eb32cdf2fb5f3a7d89ec14a42825e15d39df60",
            ),
        ] {
            assert_eq!(digest(bytes.as_bytes()), expected);
        }
    }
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
    json!({
        "id": "migration-preview",
        "title": "Migration inspection (not a filing)",
        "type": name,
        "description": "",
        "content": {"kind": "legacy_description", "text": ""},
        "state": "open", "priority": "P2", "difficulty": null,
        "epic": null, "close_reason": null, "waiting": null, "claim": null,
        "deps": {"blocked_by": [], "blocks": []},
        "derived": {"ready": true, "blocked_by": [], "due": false, "unblocks_higher_priority": []},
        "notes": [], "tags": [],
    })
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
    let persisted = issues(conn);
    let mut diagnostics = Vec::new();
    if let Err(error) = &persisted {
        diagnostics.push(error.clone());
    }
    let persisted = persisted.unwrap_or_default();
    let mut names = BTreeSet::new();
    let configured: BTreeSet<String> = existing
        .as_ref()
        .map(|schema| schema.catalog.types.keys().cloned().collect())
        .unwrap_or_default();
    names.extend(configured.iter().cloned());
    names.extend(
        persisted
            .iter()
            .filter_map(|i| i["type"].as_str().map(String::from)),
    );
    let old_default = match &existing {
        Ok(schema) => schema
            .catalog
            .default_type
            .as_ref()
            .map(|f| f.value.clone()),
        Err(_) => None,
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
            .map(|text| (text.clone(), Vec::<Value>::new()))
    };
    let mut identities = BTreeMap::new();
    if let Some(Source::Manifest { path, .. }) = selected {
        identities.insert(path.to_string_lossy().into_owned(), identity(path));
    }
    for root in config.user_path.iter().chain(std::iter::once(&config.path)) {
        for file in ["config.toml", crate::install_source::FILE] {
            let path = root.join(file);
            identities.insert(path.to_string_lossy().into_owned(), identity(&path));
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
    if let Ok(schema) = &existing {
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
            Ok(schema) => compile(schema, loc, issue),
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
            risks.push("missing or invalid existing definition/plan; historical type is retained, mapping unresolved".to_owned());
        }
        if new["status"] != "available" {
            risks.push("missing or invalid proposed definition/route; map explicitly, never rename persisted types".to_owned());
        }
        if old["plan"]["tools"] != new["plan"]["tools"] {
            risks.push("tool authority equivalence is unproven; review policy and adapter enforcement, not only policy labels".into());
        }
        if old["plan"]["integration_identity"] != new["plan"]["integration_identity"] {
            risks.push("MCP/integration configuration changed; review commands, endpoints and secret identities".into());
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
        "comparison_scope":"one representative persisted issue per type, or an empty inspection context; no executable availability probes; issue content is never invented or validated against new filing fields",
        "candidate":{"input":candidate_input,"config_toml":candidate.as_ref().ok().map(|c| &c.0),"mappings":candidate.as_ref().ok().map(|c| &c.1),"diagnostics":diagnostics},
        "default_type":{"old":old_default,"new":new_default.map(|f| &f.value),"origin":new_default.map(|f| &f.origins),"scope":"new issues only; persisted type strings unchanged"},
        "types":types,"identities":{"files":identities,"issues_sha256":digest(&serde_json::to_vec(&persisted).expect("issue JSON")),"database_snapshot":conn.path().map(|path| {
            ["", "-wal", "-journal"].into_iter().map(|suffix| {
                let file = std::fs::read(format!("{path}{suffix}"));
                json!({"part":format!("database{suffix}"),"sha256":file.ok().map(|bytes| digest(&bytes))})
            }).collect::<Vec<_>>()
        }),"binary":std::env::current_exe().ok().map(|p| identity(&p))},
        "creation":{"old":{"interface":"named text answers (--field name=text)"},"new":{"interface":"trk fields --type TYPE --json; trk create TITLE [--type TYPE] --field name=text (repeat per required field); editor: one required text input per name","validation":"resolve explicit or effective default type first; exactly one nonblank text answer per listed field; reject missing, empty, whitespace-only, duplicate and unknown names before writes; -d is not an answer","answers_invented":false}},
        "content":{"legacy_descriptions":legacy_descriptions,"preserve":"verbatim descriptions and historical answers remain readable and runnable; no retroactive required-field validation; no issue type rewrite or active-session retuning",
            "reader_template_differences":"schema-2 readers retain filing-time labels/order/origin; templates use issue.content.kind, issue.content.answers and issue.content.fields for named content, or issue.content.text for legacy content; issue.description is absent for named content and remains original legacy text otherwise, never answers or template source",
            "conversion":{"automatic":false,"proposed":[],"requires":"explicit author-supplied valid complete named answers and acceptance; retain original description in history"}},
        "apply":{"supported":true,"review_required":true,"requirements":["review and accept candidate configuration and every type/workflow/authority change", "resolve all diagnostics and missing definitions", "recompute this artifact and reject any changed source, config, binary or database identity; hash is content identity, not authorization", "custom files and historical content are never removed or rewritten", "ordinary install apply above is NOT semantic migration"]}
    });
    artifact["identities"]["artifact_sha256"] = json!(digest(
        &serde_json::to_vec(&artifact).expect("review artifact JSON")
    ));
    artifact
}
