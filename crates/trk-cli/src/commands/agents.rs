use std::collections::BTreeMap;

use serde_json::{Value, json};
use trk_app::tracking::{Catalog, Read};
use trk_core::Store;
use trk_core::error::{Code, Error, Result};
use trk_core::repository::Checkout;
use trk_core::view::With;

use crate::AgentCmd;
use crate::env::Env;
use crate::render::Out;

fn schema2_plan(
    env: &Env,
    store: &Store,
    issue: &Value,
    epics: &[trk_core::model::Epic],
    overrides: trk_agent::plan::Overrides,
) -> Result<Value> {
    use trk_agent::plan::{CompileInput, SessionContext};

    let id = issue["id"]
        .as_str()
        .ok_or_else(|| Error::new(Code::InvalidState, "agent preview requires an issue ID"))?;
    // Prospective paths and identities only: diagnostics never prepare a session.
    let binding = issue
        .get("work_binding")
        .map(serde::Deserialize::deserialize)
        .transpose()?;
    let (paths, base) = crate::run::launch_workspace(
        env,
        id,
        issue["repository"]["id"].as_str(),
        "preview",
        binding.as_ref(),
    )?;
    let worktree = paths
        .repository
        .as_ref()
        .map(|repo| repo.worktree.as_path());
    let terminal = format!("trk-{id}-preview");
    let trk_bin = std::env::current_exe()?;
    let trk_env = env.launch_env("preview");
    let plan = env.schema2.compiler().compile(CompileInput {
        issue,
        epics,
        note: None,
        overrides,
        session: SessionContext {
            paths: &paths,
            base: &base,
            actor: "agent:<harness>:<preview>",
            terminal: &terminal,
            trk_bin: &trk_bin,
            trk_env: &trk_env,
            gate_discovery: Some(
                if issue["claim"].is_object() || issue["state"] == "waiting" {
                    crate::gates::for_issue_from_store(env, id, store)?
                } else {
                    let branch = binding.map_or_else(|| crate::run::issue_branch(id), |b| b.branch);
                    crate::gates::current(env, issue, worktree, Some(&branch))?
                },
            ),
        },
    })?;
    Ok(plan.inspection())
}

fn schema2_sample(env: &Env, issue_type: &str) -> Value {
    let catalog = &env.schema2.catalog;
    let selected = &catalog.types[issue_type].selection.value.identity;
    let fields: Vec<_> = catalog.resources.types[selected]
        .fields
        .as_ref()
        .into_iter()
        .flat_map(|field| field.value.iter().map(trk_core::config_v2::Name::as_str))
        .collect();
    let answers: BTreeMap<_, _> = fields.iter().map(|name| (*name, "Sample answer")).collect();
    json!({
        "id": "0a2cd", "title": "Sample", "description": "",
        "content": {"kind": "fields", "fields": fields, "answers": answers},
        "state": "open", "priority": "P2", "difficulty": null,
        "type": issue_type, "epic": null, "close_reason": null,
        "waiting": null, "claim": null,
        "deps": {"blocked_by": [], "blocks": []},
        "derived": {"ready": true, "blocked_by": [], "due": false, "unblocks_higher_priority": []},
        "notes": [],
    })
}

fn schema2_exports(schema2: &crate::schema2::Schema2, diagnostics: &mut Vec<Value>) -> Vec<Value> {
    let mut exports = Vec::new();
    for graph in schema2.user.iter().chain(std::iter::once(&schema2.project)) {
        for result in graph.inspect_exports() {
            match result {
                Ok(resource) => exports.push(json!({
                    "name": resource.name,
                    "kind": resource.reference.identity.kind.namespace(),
                    "reference": resource.reference,
                    "lineage": resource.lineage,
                })),
                Err(error) => diagnostics.push(json!({
                    "level": "error", "message": error.to_string(),
                    "origin": error.origin, "import_chain": error.import_chain,
                })),
            }
        }
    }
    exports
}

pub(super) fn agent_cmd(env: &Env, cmd: AgentCmd, checkout: Option<Checkout>) -> Result<Out> {
    let action = match cmd {
        AgentCmd::List => Catalog::List {},
        AgentCmd::Check => Catalog::Check {},
        AgentCmd::Preview { agent, issue } => Catalog::Preview { agent, issue },
    };
    let heading = if matches!(&action, Catalog::List {}) {
        "Prospective schema-2 plans per active issue type"
    } else {
        "Prospective schema-2 plans"
    };
    let data: Value = crate::server::read(env, Read::Catalog { checkout, action })?;
    let text = format!(
        "{heading} (availability unresolved; no probes run)\n{}",
        serde_json::to_string_pretty(&data)?
    );
    Ok(Out::Text(text, data))
}

pub(super) fn inspect(env: &Env, store: &Store, cmd: Catalog) -> Result<Value> {
    use trk_agent::plan::{Difficulty, Overrides};
    let schema2 = &env.schema2;
    let has_repository = env.loc.project_git.is_some();
    let compatible_types = || {
        schema2.catalog.types.iter().filter_map(|(name, active)| {
            schema2.catalog.resources.types[&active.selection.value.identity]
                .repository_policy()
                .allows(has_repository)
                .then_some(name)
        })
    };
    let data = match cmd {
        Catalog::Preview { agent, issue } => {
            let (issue, epics) = if let Some(id) = issue {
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
            } else {
                let name = &schema2
                    .catalog
                    .default_for(has_repository)
                    .ok_or_else(|| {
                        Error::new(
                            Code::ConfigInvalid,
                            "no default type for this context; preview an explicit issue",
                        )
                    })?
                    .value;
                (schema2_sample(env, name), vec![])
            };
            let selected = env.for_issue(&issue)?;
            schema2_plan(
                selected.as_ref().unwrap_or(env),
                store,
                &issue,
                &epics,
                Overrides {
                    agent: Some(agent),
                    ..Default::default()
                },
            )?
        }
        Catalog::List {} => {
            let plans = compatible_types()
                .map(|name| {
                    schema2_plan(
                        env,
                        store,
                        &schema2_sample(env, name),
                        &[],
                        Overrides::default(),
                    )
                })
                .collect::<Result<Vec<_>>>()?;
            json!(plans)
        }
        Catalog::Check {} => {
            let mut diagnostics = Vec::new();
            let exports = schema2_exports(schema2, &mut diagnostics);
            let mut plans = Vec::new();
            for name in compatible_types() {
                let mut issue = schema2_sample(env, name);
                for difficulty in [
                    None,
                    Some(Difficulty::Small),
                    Some(Difficulty::Standard),
                    Some(Difficulty::Hard),
                ] {
                    issue["difficulty"] = json!(difficulty);
                    match schema2_plan(env, store, &issue, &[], Overrides::default()) {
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
                .with_detail(
                    "context",
                    env.catalog_context(&env.user.issues.default_type),
                )
                .with_detail("resources", json!({"exports": exports}))
                .with_detail("plans", json!(plans)));
            }
            json!({"ok": true, "diagnostics": diagnostics, "context": env.catalog_context(&env.user.issues.default_type), "resources": {"exports": exports}, "plans": plans})
        }
    };
    Ok(data)
}
