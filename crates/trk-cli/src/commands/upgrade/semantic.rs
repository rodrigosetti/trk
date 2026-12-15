//! Review-only semantic migration inside `upgrade`; never opens a Store or runs probes.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use trk_agent::plan::{CompileInput, Compiler, Overrides, SessionContext};
use trk_core::config::ConfigDir;
use trk_core::config_v2::catalog::Catalog;
use trk_core::config_v2::graph::ImportGraph;

use crate::env::{GitInfo, Location};
use crate::install_source::{Source, Status};
use crate::schema2::Schema2;

type ReviewResult<T> = std::result::Result<T, String>;

pub(super) fn digest(bytes: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(bytes))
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
    let (repository, join) = if columns.contains("repository_id") {
        (
            "issue.repository_id, r.primary_root, r.git_common_dir, r.git_identity",
            "LEFT JOIN repository r ON r.id = issue.repository_id",
        )
    } else {
        ("NULL, NULL, NULL, NULL", "")
    };
    let mut statement = conn
        .prepare(&format!(
        "SELECT issue.id,title,description,type,state,priority,{content},{difficulty},{repository}
         FROM issue {join} ORDER BY issue.id"
    ))
        .map_err(|e| e.to_string())?;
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
            let repository = match r.get::<_, Option<String>>(8)? {
                Some(id) => json!({
                    "id": id, "primary_root": r.get::<_, String>(9)?,
                    "git_common_dir": r.get::<_, String>(10)?, "git_identity": r.get::<_, String>(11)?
                }),
                None => Value::Null,
            };
            Ok(
                json!({"id":r.get::<_,String>(0)?, "title":r.get::<_,String>(1)?,
            "description":description, "type":r.get::<_,String>(3)?,
            "state":r.get::<_,String>(4)?, "priority":r.get::<_,String>(5)?,
            "content":content, "difficulty":r.get::<_,Option<String>>(7)?,
            "repository":repository,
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

fn compile(
    schema: &Schema2,
    loc: &Location,
    issue: &Value,
    overlay: Option<&ImportGraph<'static>>,
) -> ReviewResult<Value> {
    let merged;
    let (catalog, compiler) = if let Some(graph) = overlay {
        merged = Catalog::for_repository(&schema.project, graph).map_err(|e| e.to_string())?;
        (
            &merged,
            Compiler::new(&merged, Some(&schema.project), graph),
        )
    } else {
        (&schema.catalog, schema.compiler())
    };
    let (_, definition) = catalog
        .select_type(issue["type"].as_str())
        .map_err(|e| e.to_string())?;
    // Only a synthetic sample may stand in for Git work without a saved checkout.
    let sample = issue.get("repository").is_none() && !definition.repository_policy().allows(false);
    let primary = if sample {
        Some(Path::new("/<sample-checkout>"))
    } else {
        issue["repository"]["primary_root"].as_str().map(Path::new)
    };
    let context = Location {
        root: primary.unwrap_or(&loc.home.dir).to_owned(),
        home: loc.home.clone(),
        git: None,
        project_git: primary.map(|root| GitInfo {
            primary: root.to_owned(),
            toplevel: root.to_owned(),
        }),
    };
    let paths = context.run_paths(
        schema,
        "migration-preview",
        issue["repository"]["id"].as_str(),
        "migration-preview",
    );
    let binary = std::env::current_exe().map_err(|e| e.to_string())?;
    let env = BTreeMap::from([(
        "TRK_HOME".into(),
        loc.home.dir.to_string_lossy().into_owned(),
    )]);
    let base = match primary {
        None => String::new(),
        Some(root) => catalog.settings.run.base.clone().unwrap_or_else(|| {
            if sample {
                "<detected-base>".into()
            } else {
                crate::env::detect_base(root)
            }
        }),
    };
    let plan = compiler
        .compile(CompileInput {
            issue,
            epics: &[],
            note: None,
            overrides: Overrides::default(),
            session: SessionContext {
                paths: &paths,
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
    let config = ConfigDir::new(&loc.home.dir);
    let text = std::fs::read_to_string(config.path.join("config.toml"));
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
        Ok(schema) => schema.catalog.default_for(true).map(|f| f.value.clone()),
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
    for file in ["config.toml", crate::install_source::FILE] {
        let path = config.path.join(file);
        identities.insert(path.to_string_lossy().into_owned(), identity(&path));
    }
    let proposed = candidate
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|(text, _)| {
            let schema = Schema2::from_text(&config, text).map_err(|e| e.to_string())?;
            graph_identities(&schema.project, &mut identities);
            Ok(schema)
        });
    if let Err(error) = &proposed {
        diagnostics.push(error.clone());
    }
    if let Ok(schema) = &existing {
        graph_identities(&schema.project, &mut identities);
    }
    if let Ok(schema) = &proposed {
        names.extend(schema.catalog.types.keys().cloned());
    }
    let new_default = proposed
        .as_ref()
        .ok()
        .and_then(|s| s.catalog.default_for(true));
    let independent_default = |schema: &ReviewResult<Schema2>| {
        schema
            .as_ref()
            .ok()?
            .catalog
            .default_for(false)
            .map(|f| f.value.clone())
    };
    let mut types = Vec::new();
    for name in names {
        let matching: Vec<_> = persisted.iter().filter(|i| i["type"] == name).collect();
        let fallback = sample(&name);
        let issue = matching.first().copied().unwrap_or(&fallback);
        let overlay = if issue["repository"].is_object() {
            let checkout: serde_json::Result<trk_core::repository::Checkout> =
                serde::Deserialize::deserialize(&issue["repository"]);
            checkout.map_err(|e| e.to_string()).and_then(|checkout| {
                checkout.check_metadata().map_err(|e| e.to_string())?;
                Schema2::overlay(&config, Path::new(&checkout.primary_root))
                    .map_err(|e| e.to_string())
            })
        } else {
            Ok(None)
        };
        if let Ok(Some(graph)) = &overlay {
            graph_identities(graph, &mut identities);
        }
        let review = |schema: &ReviewResult<Schema2>| {
            inspect(schema.as_ref().map_err(Clone::clone).and_then(|schema| {
                let overlay = overlay.as_ref().map_err(Clone::clone)?;
                compile(schema, loc, issue, overlay.as_ref())
            }))
        };
        let old = review(&existing);
        let new = review(&proposed);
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
            "repository",
            "base",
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
        "comparison_scope":"one stored issue per type with its saved association, otherwise an independent sample or /<sample-checkout> for required types; no launcher probes or retroactive filing validation",
        "candidate":{"input":candidate_input,"config_toml":candidate.as_ref().ok().map(|c| &c.0),"mappings":candidate.as_ref().ok().map(|c| &c.1),"diagnostics":diagnostics},
        "default_type":{"old":old_default,"new":new_default.map(|f| &f.value),"origin":new_default.map(|f| &f.origins),"scope":"new issues with a repository"},
        "default_type_without_repository":{"old":independent_default(&existing),"new":independent_default(&proposed)},
        "types":types,"identities":{"files":identities,"issues_sha256":digest(&serde_json::to_vec(&persisted).expect("issue JSON")),"database_snapshot":conn.path().map(|path| {
            ["", "-wal", "-journal"].into_iter().map(|suffix| {
                let file = std::fs::read(format!("{path}{suffix}"));
                json!({"part":format!("database{suffix}"),"sha256":file.ok().map(|bytes| digest(&bytes))})
            }).collect::<Vec<_>>()
        }),"binary":std::env::current_exe().ok().map(|p| identity(&p))},
        "creation":{"old":{"interface":"named text answers (--field name=text)"},"new":{"interface":"trk fields [--repo PATH] --type TYPE --json; trk create TITLE [--repo PATH] [--type TYPE] --field name=text (repeat per required field); editor: one required text input per name","validation":"resolve explicit or effective default type first; exactly one nonblank text answer per listed field; reject missing, empty, whitespace-only, duplicate and unknown names before writes; -d is not an answer","answers_invented":false}},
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
