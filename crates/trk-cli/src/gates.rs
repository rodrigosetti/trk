//! Read-only gate discovery shared by inspection and session briefings.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;
use trk_core::config_v2::gate_discovery::{self, GateDiscovery, GateWorkspace};
use trk_core::error::{Code, Error, Result};
use trk_core::view::With;

use crate::env::Env;
use crate::render::Out;

fn invalid(error: impl std::fmt::Display) -> Error {
    Error::new(Code::ConfigInvalid, error.to_string())
}

pub(crate) fn run(env: &Env, id: &str) -> Result<Out> {
    let discovery = for_issue(env, id)?;
    Ok(Out::Text(
        discovery.briefing(),
        serde_json::to_value(discovery)?,
    ))
}

/// A new launch explicitly selects current policy; a live session does not.
pub(crate) fn current(env: &Env, issue: &Value, worktree: Option<&Path>) -> Result<GateDiscovery> {
    let id = issue["id"].as_str().unwrap_or_default();
    let Some(schema) = &env.schema2 else {
        return Ok(GateDiscovery::manual_only(
            id,
            "Named gates require schema-2 configuration",
        ));
    };
    let (active, _) = schema
        .catalog
        .select_type(issue["type"].as_str())
        .map_err(invalid)?;
    let workflow = &active.route.value.workflow;
    let landing = schema
        .catalog
        .bindings
        .get(&workflow.identity)
        .map(|binding| &binding.value.landing);
    let default_worktree = env.worktrees_dir().join(id);
    let workspace = workspace(
        worktree.or(Some(&default_worktree)),
        env.user.run.base.clone(),
        id,
    );
    gate_discovery::discover(&schema.catalog, id, workflow, landing, &workspace).map_err(invalid)
}

pub(crate) fn for_issue(env: &Env, id: &str) -> Result<GateDiscovery> {
    // Snapshotting avoids creating SQLite sidecars or changing the source tracker.
    let (_snapshot, store) = env.snapshot_store()?;
    let (issue, claim, runs, events) = store.read(env.actor.as_deref(), |c| {
        let issue = c.show(id, With::default())?;
        let id = issue["id"].as_str().expect("shown issue identity");
        let claim = c.active_claim(id)?;
        let runs = c.run_history(id)?;
        let events = c.log(id)?;
        Ok((issue, claim, runs, events))
    })?;
    let id = issue["id"].as_str().expect("shown issue identity");
    let waiting_run = (issue["state"] == "waiting")
        .then(|| runs.iter().rev().find(|run| run.phase == "waiting"))
        .flatten();
    let run_id = claim
        .as_ref()
        .and_then(|claim| claim.run_id.as_deref())
        .or_else(|| waiting_run.map(|run| run.id.as_str()));
    let plan = events.iter().rev().find_map(|event| {
        let plan = event.payload.get("launch_plan")?;
        let matches = if let Some(run_id) = run_id {
            plan["run_id"]
                .as_str()
                .or_else(|| plan["identity"]["run_id"].as_str())
                == Some(run_id)
        } else {
            claim
                .as_ref()
                .is_some_and(|claim| event.payload["claim"].as_i64() == Some(claim.id))
        };
        matches.then_some(plan)
    });
    let worktree = claim
        .as_ref()
        .and_then(|claim| claim.worktree.as_deref())
        .or_else(|| waiting_run.and_then(|run| run.worktree.as_deref()));
    let Some(plan) = plan else {
        if run_id.is_some() {
            return Ok(GateDiscovery::manual_only(
                id,
                "The live session has no recorded workflow/landing plan; select current policy in a new session",
            ));
        }
        return current(env, &issue, worktree.map(Path::new));
    };
    let Some(schema) = &env.schema2 else {
        return Ok(GateDiscovery::manual_only(
            id,
            "The selected session plan is unavailable in current configuration",
        ));
    };
    let selected = &plan["workflow"]["reference"]["identity"];
    let workflow = schema
        .catalog
        .resources
        .workflows
        .iter()
        .find(|(identity, _)| serde_json::to_value(identity).ok().as_ref() == Some(selected))
        .and_then(|(_, workflow)| workflow.lineage.last());
    let Some(workflow) = workflow else {
        return Ok(GateDiscovery::manual_only(
            id,
            "The recorded selected workflow is no longer active; select changed policy in a new session",
        ));
    };
    let landing = schema
        .catalog
        .bindings
        .get(&workflow.identity)
        .map(|binding| &binding.value.landing);
    let selected_landing = &plan["landing"]["reference"]["identity"];
    let current_landing = landing
        .map(|reference| serde_json::to_value(&reference.identity))
        .transpose()?
        .unwrap_or(Value::Null);
    if &current_landing != selected_landing {
        return Ok(GateDiscovery::manual_only(
            id,
            "The recorded selected landing differs from current trusted policy; select changed policy in a new session",
        ));
    }
    let definition = &schema.catalog.resources.workflows[&workflow.identity];
    let workspace_kind =
        serde_json::to_value(definition.workspace.as_ref().map(|field| field.value))?;
    let deliverable =
        serde_json::to_value(definition.deliverable.as_ref().map(|field| field.value))?;
    let landing_kind = serde_json::to_value(
        landing
            .and_then(|reference| schema.catalog.resources.landings.get(&reference.identity))
            .and_then(|definition| definition.kind.as_ref().map(|field| field.value)),
    )?;
    if plan["workspace"]["kind"] != workspace_kind
        || plan["workspace"]["deliverable"] != deliverable
        || plan["landing_kind"] != landing_kind
    {
        return Ok(GateDiscovery::manual_only(
            id,
            "The recorded workflow or landing contract changed; select changed policy in a new session",
        ));
    }
    let base = plan["base"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| env.user.run.base.clone());
    let branch = run_id
        .and_then(|id| runs.iter().find(|run| run.id == id))
        .and_then(|run| run.branch.as_deref())
        .unwrap_or(id);
    let workspace = workspace(worktree.map(Path::new), base, branch);
    let discovery = gate_discovery::discover(&schema.catalog, id, workflow, landing, &workspace)
        .map_err(invalid)?;
    let current = serde_json::to_value(&discovery)?;
    let recorded_policy = policy(&plan["gates"]["gates"]);
    if recorded_policy.is_none() || recorded_policy != policy(&current["gates"]) {
        return Ok(GateDiscovery::manual_only(
            id,
            "The selected session's gate policy changed or was not recorded; select changed policy in a new session",
        ));
    }
    Ok(discovery)
}

fn policy(gates: &Value) -> Option<BTreeMap<String, String>> {
    gates
        .as_array()?
        .iter()
        .map(|gate| {
            let identity = gate["origins"].as_array()?.last()?.get("identity")?;
            Some((
                identity.to_string(),
                gate["definition_fingerprint"].as_str()?.to_owned(),
            ))
        })
        .collect()
}

/// Inspect only the actual issue worktree's metadata. Never run Git, handlers,
/// credential probes, or substitute the primary checkout for a missing worktree.
fn workspace(
    worktree: Option<&Path>,
    base: Option<String>,
    expected_branch: &str,
) -> GateWorkspace {
    let Some(worktree) = worktree else {
        return GateWorkspace::default();
    };
    let marker = worktree.join(".git");
    let gitdir = if marker.is_dir() {
        marker
    } else {
        let Ok(contents) = std::fs::read_to_string(&marker) else {
            return GateWorkspace::default();
        };
        let Some(path) = contents.trim().strip_prefix("gitdir: ") else {
            return GateWorkspace::default();
        };
        worktree.join(path)
    };
    let Ok(head) = std::fs::read_to_string(gitdir.join("HEAD")) else {
        return GateWorkspace::default();
    };
    let branch = head
        .trim()
        .strip_prefix("ref: refs/heads/")
        .map(str::to_owned);
    let common = std::fs::read_to_string(gitdir.join("commondir"))
        .map(|path| gitdir.join(path.trim()))
        .unwrap_or(gitdir);
    let base = base.or_else(|| {
        std::fs::read_to_string(common.join("refs/remotes/origin/HEAD"))
            .ok()
            .and_then(|head| {
                head.trim()
                    .strip_prefix("ref: refs/remotes/origin/")
                    .map(str::to_owned)
            })
            .or_else(|| {
                std::fs::read_to_string(common.join("HEAD"))
                    .ok()
                    .and_then(|head| {
                        head.trim()
                            .strip_prefix("ref: refs/heads/")
                            .map(str::to_owned)
                    })
            })
    });
    let repository = std::fs::canonicalize(common)
        .ok()
        .map(|path| path.to_string_lossy().into_owned());
    let issue_worktree = branch.as_deref() == Some(expected_branch);
    GateWorkspace {
        issue_worktree,
        branch,
        base,
        repository,
    }
}
