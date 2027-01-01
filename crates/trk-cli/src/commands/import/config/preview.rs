//! Use the real, pure run compiler. Retain only structural decisions, file
//! identities and digests, not rendered instructions, queries, env or argv.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Serialize;
use serde_json::{Value, json};
use trk_agent::plan::{CompileInput, Overrides, RunPlan, SessionContext};
use trk_core::config_v2::catalog::Catalog;
use trk_core::config_v2::effective::{EffectiveIssueType, Field};
use trk_core::config_v2::effective_settings::EffectiveSettings;
use trk_core::config_v2::graph::ResolvedReference;
use trk_core::context::TrackerHome;

use super::inventory::{Graph, asset_path, digest, owner, problem};
use crate::env::{GitInfo, Location};
use crate::schema2::Schema2;

fn fingerprint(value: &impl Serialize) -> serde_json::Result<String> {
    Ok(digest(&serde_json::to_vec(value)?))
}

fn reference(value: &ResolvedReference) -> Value {
    json!({"source":owner(&value.identity.bundle),"name":value.identity.name})
}

fn selection(value: Option<&Field<ResolvedReference>>) -> Option<Value> {
    value.map(|field| reference(&field.value))
}

fn settings(
    s: &EffectiveSettings,
    root: &Path,
    blockers: &mut Vec<String>,
) -> serde_json::Result<Value> {
    let mut profiles = BTreeMap::new();
    for (name, profile) in &s.launcher.profiles {
        profiles.insert(
            name,
            json!({"driver":profile.driver, "sha256":fingerprint(profile)?}),
        );
    }
    for name in s.launcher.use_profiles.iter().flatten() {
        if let Some(profile) = s.launcher.profiles.get(name) {
            if profile.driver.is_none() && profile.start.as_ref().is_none_or(Vec::is_empty) {
                blockers.push(format!(
                    "{}: restore a nonempty start argv for launcher profile {}",
                    root.display(),
                    name.as_str()
                ));
            }
        } else {
            blockers.push(format!(
                "{}: restore missing launcher profile {} selected by launcher.use",
                root.display(),
                name.as_str()
            ));
        }
    }
    let mut views = BTreeMap::new();
    for (name, view) in &s.views {
        views.insert(
            name.as_str(),
            json!({"sha256":fingerprint(view)?,"limit":view.limit}),
        );
    }
    let workers: BTreeMap<_, _> = s.workers.iter().map(|(name, worker)| {
        let view = worker.query.trim().strip_prefix('@').and_then(|q| q.split(' ').next());
        let selected = view.and_then(|name| views.get(name));
        if view.is_some() && selected.is_none() {
            blockers.push(format!("{}: restore missing saved view selected by worker {}", root.display(), name.as_str()));
        }
        (name, json!({"slots":worker.slots,"rex_routing":worker.rex_routing,"query_sha256":digest(worker.query.as_bytes()),
            "view":view.filter(|_| selected.is_some()), "view_sha256":selected.map(|value| &value["sha256"])}))
    }).collect();
    Ok(json!({
        "user":{"email_sha256":s.user.email.as_ref().map(|email| digest(email.as_bytes()))},
        "claims":s.claims, "queue":s.queue, "capacity":s.capacity, "wait":s.wait, "skill":s.skill,
        "run":{"base":s.run.base, "worktrees":s.run.worktrees, "verify":{
            "configured":s.run.verify.as_ref().is_some_and(|v| !v.is_empty()),
            "sha256":s.run.verify.as_ref().map(|v| digest(v.as_bytes()))}},
        "launcher":{"use":s.launcher.use_profiles, "profiles":profiles,
            "send_delay":s.launcher.send_delay,"send_retries":s.launcher.send_retries,"send_retry_delay":s.launcher.send_retry_delay},
        "workers":workers,"views":views,"tags_sha256":fingerprint(&s.tags)?
    }))
}

fn sample(name: &str, definition: &EffectiveIssueType) -> trk_core::Result<Value> {
    let fields = &definition
        .fields
        .as_ref()
        .ok_or_else(|| super::super::invalid(format!("missing fields for active type '{name}'")))?
        .value;
    let answers: BTreeMap<_, _> = fields.iter().map(|name| (name, "Sample answer")).collect();
    Ok(json!({
        "id":"0a2cd", "title":"Import preview", "description":"", "type":name,
        "content":{"kind":"fields", "fields":fields, "answers":answers},
        "state":"open", "priority":"P2", "difficulty":null, "epic":null,
        "close_reason":null,"waiting":null,"claim":null,"notes":[],"tags":[],
        "deps":{"blocked_by":[],"blocks":[]},
        "derived":{"ready":true,"blocked_by":[],"due":false,"unblocks_higher_priority":[]}
    }))
}

// Source locations can move when removing a prefix or a machine section. The
// gate definition fingerprint excludes those spans but pins the defining
// identities and policy. A script executor is a separate project authorization.
fn launch(plan: &RunPlan, templates: &[Value]) -> serde_json::Result<Value> {
    let gates: Vec<_> = plan
        .gates
        .gates
        .iter()
        .map(|gate| {
            let execution = gate
                .execution
                .as_ref()
                .map(|binding| {
                    fingerprint(&(
                        &binding.context,
                        &binding.workflow,
                        &binding.profile,
                        &binding.origin.bundle,
                    ))
                })
                .transpose()?;
            Ok(json!({
                "reference":gate.reference, "aliases":gate.aliases,
                "definition":gate.definition_fingerprint, "availability":gate.availability,
                "execution_sha256":execution,
            }))
        })
        .collect::<serde_json::Result<_>>()?;
    Ok(json!({
        "status":"available", "workspace":plan.workspace, "base":plan.base,
        "compute":reference(&plan.compute.reference), "harness":reference(&plan.harness.reference),
        "model_sha256":fingerprint(&(&plan.model, plan.reasoning))?, "templates":templates,
        "instructions_sha256":digest(plan.instructions.as_bytes()),
        "briefing_sha256":digest(plan.briefing.as_bytes()), "tools_sha256":fingerprint(&plan.tools)?,
        "integrations_sha256":fingerprint(&plan.integrations)?, "gates":gates,
        "execution_sha256":fingerprint(&plan.execution)?,
        "launchers":plan.launchers.iter().map(|launcher| &launcher.name).collect::<Vec<_>>()
    }))
}

pub(super) fn effective(
    user: Option<Graph>,
    project: Graph,
    home: &Path,
    checkout: Option<&Path>,
    prospective_worktrees: Option<&str>,
    inventory: &mut Value,
    blockers: &mut Vec<String>,
) -> Value {
    try_effective(
        user,
        project,
        home,
        checkout,
        prospective_worktrees,
        inventory,
        blockers,
    )
    .unwrap_or_else(|error| {
        blockers.push(format!(
            "cannot inspect effective import configuration: {error}"
        ));
        Value::Null
    })
}

fn try_effective(
    user: Option<Graph>,
    project: Graph,
    home: &Path,
    checkout: Option<&Path>,
    prospective_worktrees: Option<&str>,
    inventory: &mut Value,
    blockers: &mut Vec<String>,
) -> trk_core::Result<Value> {
    let root = owner(&project.root);
    let catalog = match &user {
        Some(user) => Catalog::for_repository(user, &project),
        None => Catalog::resolve(None, &project),
    };
    let mut catalog = match catalog {
        Ok(catalog) => catalog,
        Err(error) => {
            problem(Path::new(&root), &error, blockers);
            return Ok(Value::Null);
        }
    };
    let settings = settings(&catalog.settings, Path::new(&root), blockers)?;
    // Both sides run with the same prospective installation/session paths.
    // Capture the original worktree setting above before projecting this one
    // intentional relocation. Never replace path substrings in rendered data.
    if let Some(worktrees) = prospective_worktrees {
        catalog.settings.run.worktrees = Some(worktrees.to_owned());
    }
    let schema = Schema2 {
        user,
        project,
        catalog,
        user_manifest: Some(home.join("config.toml")),
    };
    let loc = Location {
        root: checkout.unwrap_or(home).to_owned(),
        home: TrackerHome::new(home.to_owned()),
        git: None,
        project_git: checkout.map(|primary| GitInfo {
            primary: primary.to_owned(),
            toplevel: primary.to_owned(),
        }),
    };
    let paths = loc.run_paths(&schema, "0a2cd", Some("<repo-id>"), "import-preview")?;
    let catalog = &schema.catalog;
    let compiler = schema.compiler();
    let trk_env = BTreeMap::from([("TRK_HOME".into(), home.to_string_lossy().into_owned())]);
    let binary = std::env::current_exe();
    let mut types = BTreeMap::new();
    let mut includes = BTreeSet::new();
    let mut sample_compute = true;
    for (name, active) in &catalog.types {
        let route = &active.route.value;
        let definition = &catalog.resources.types[&active.selection.value.identity];
        let policy = definition.repository_policy();
        let workflow = &catalog.resources.workflows[&route.workflow.identity];
        let landing = catalog
            .bindings
            .get(&route.workflow.identity)
            .map(|binding| &binding.value.landing);
        let mut info = json!({
            "definition":reference(&active.selection.value),
            "repository":policy, "repository_origin":definition.repository.as_ref().and_then(|field| field.origins.last()).map(|origin| owner(&origin.bundle)),
            "fields":definition.fields.as_ref().map(|field| &field.value),
            "agent":reference(&route.agent), "workflow":reference(&route.workflow),
            "workspace":workflow.workspace.as_ref().map(|field| field.value),
            "deliverable":workflow.deliverable.as_ref().map(|field| field.value),
            "landing":landing.map(reference),
            "landing_kind":landing.and_then(|r| catalog.resources.landings[&r.identity].kind.as_ref()).map(|field| &field.value),
            "preview":{"status":"incompatible_context"}
        });
        if policy.allows(checkout.is_some()) {
            let mut issue = sample(name, definition)?;
            // Every type and route gets a full plan. Also exercise each
            // explicitly selected difficulty binding on a representative type.
            let variants = [
                (None, true),
                (
                    Some("small"),
                    sample_compute && catalog.compute.small.is_some(),
                ),
                (
                    Some("standard"),
                    sample_compute && catalog.compute.standard.is_some(),
                ),
                (
                    Some("hard"),
                    sample_compute && catalog.compute.hard.is_some(),
                ),
            ];
            sample_compute = false;
            for (difficulty, selected) in variants {
                if !selected {
                    continue;
                }
                issue["difficulty"] = json!(difficulty);
                let plan = binary.as_ref().ok().and_then(|binary| {
                    compiler
                        .compile(CompileInput {
                            issue: &issue,
                            epics: &[],
                            note: None,
                            overrides: Overrides::default(),
                            session: SessionContext {
                                paths: &paths,
                                base: catalog.settings.run.base.as_deref().unwrap_or("main"),
                                actor: "agent:preview:import",
                                terminal: "import-preview",
                                trk_bin: binary,
                                trk_env: &trk_env,
                                gate_discovery: None,
                            },
                        })
                        .ok()
                });
                let Some(plan) = plan else {
                    info["preview"] = json!({"status":"unavailable"});
                    blockers.push(format!("{root}: cannot compile a dry-run for type {name} ({} compute); check prompt includes, templates, launcher profiles and agent bindings before conversion", difficulty.unwrap_or("default")));
                    break;
                };
                let mut templates = Vec::new();
                for fragment in &plan.fragments {
                    for (i, source) in fragment.sources.iter().enumerate() {
                        let Some(id) = &source.identity else { continue };
                        let Some(path) = asset_path(id) else {
                            blockers.push(format!(
                                "{root}: prompt include paths must be UTF-8 for archival"
                            ));
                            continue;
                        };
                        templates.push(json!({"source":path,"name":source.name}));
                        // The first entry is the already inventoried prompt or an
                        // inline manifest. Later entries are private includes.
                        if i == 0 || !includes.insert(path.clone()) {
                            continue;
                        }
                        let graph = schema
                            .user
                            .as_ref()
                            .filter(|_| {
                                !schema.project.bundles().any(|(id, _)| id == &source.bundle)
                            })
                            .unwrap_or(&schema.project);
                        match graph.read_asset(&source.bundle, &source.name, &[]) {
                            Ok(asset) if &asset.identity == id => inventory["resources"].as_array_mut().ok_or_else(|| super::super::invalid("missing resource inventory"))?.push(json!({
                                "kind":"include", "owner":owner(&source.bundle), "source":path,"sha256":digest(asset.text.as_bytes())
                            })),
                            _ => blockers.push(format!("{root}: prompt include changed during review for type {name}; restore it and refresh the plan")),
                        }
                    }
                }
                let preview = launch(&plan, &templates)?;
                match difficulty {
                    None => info["preview"] = preview,
                    Some(level) => info["by_difficulty"][level] = preview,
                }
            }
        }
        types.insert(name, info);
    }
    let compute = &catalog.compute;
    Ok(json!({
        "root":root, "checkout":checkout, "composition":selection(catalog.composition.as_ref()),
        "default_type":catalog.default_for(true).map(|f| &f.value),
        "default_type_without_repository":catalog.default_for(false).map(|f| &f.value),
        "compute":{"default":selection(compute.default.as_ref()),"small":selection(compute.small.as_ref()),
            "standard":selection(compute.standard.as_ref()),"hard":selection(compute.hard.as_ref())},
        "types":types,"settings":settings,
        "preview_scope":"Synthetic named answers for every compatible type plus representative difficulty bindings, using prospective installation paths and main if base is not configured; no Git lookup, handlers or availability probes"
    }))
}
