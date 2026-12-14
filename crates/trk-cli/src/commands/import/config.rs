//! Offline configuration conversion review. Never consult the invoking checkout
//! or an ambient legacy user directory. Only a reviewed overlay may follow work
//! to a primary checkout; unassociated issues use the installation alone.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Value, json};
use toml_edit::DocumentMut;
use trk_core::config_v2::resources::BuiltinResources;

mod inventory;
mod preview;

use inventory::{Graph, digest, inspect, load, problem};
use preview::effective;

pub(super) fn destination(home: &Path, blockers: &mut Vec<String>) -> Value {
    let path = home.join("config.toml");
    let mut report = Value::Null;
    if let Some(graph) = load(&path, false, &mut report, blockers) {
        inspect(&graph, &mut report, blockers);
        let catalog = effective(None, graph, home, None, false, &mut report, blockers);
        report["effective"] = catalog;
    } else if report["status"] == "absent" {
        blockers.push(format!(
            "{}: restore the installation manifest before import",
            path.display()
        ));
    }
    report
}

// Validate the entire legacy graph before this step. Removing a machine section
// must never turn an unknown setting or malformed declaration into valid TOML.
fn overlay(
    path: &Path,
    graph: &Graph,
    target: &mut Value,
    blockers: &mut Vec<String>,
) -> Option<Graph> {
    let mut doc = graph
        .source(&graph.root)
        .parse::<DocumentMut>()
        .expect("validated TOML");
    let mut remove = Vec::new();
    for section in ["user", "claims", "wait", "queue", "capacity", "skill"] {
        if doc.remove(section).is_some() {
            remove.push(section);
        }
    }
    if let Some(run) = doc.get_mut("run").and_then(|item| item.as_table_like_mut())
        && run.remove("worktrees").is_some()
    {
        remove.push("run.worktrees");
    }
    let text = doc.to_string();
    *target = json!({"path":path, "sha256":digest(text.as_bytes()), "installation_only":remove,
        "resources":[], "status":"proposed"});
    Graph::from_text(path, &text, &BuiltinResources)
        .map_err(|error| problem(path, &error, blockers))
        .ok()
}

fn differences(before: &Value, after: &Value) -> Vec<String> {
    let mut changes = Vec::new();
    for key in [
        "composition",
        "default_type",
        "default_type_without_repository",
        "compute",
    ] {
        if before[key] != after[key] {
            changes.push(key.to_owned());
        }
    }
    for group in ["settings", "types"] {
        let keys: BTreeSet<_> = [before, after]
            .into_iter()
            .filter_map(|report| report[group].as_object())
            .flat_map(|object| object.keys())
            .collect();
        for key in keys {
            if before[group][key] != after[group][key] {
                changes.push(format!("{group}.{key}"));
            }
        }
    }
    changes
}

fn active_decisions(
    active_types: &BTreeSet<String>,
    before: &Value,
    after: &Value,
    associated: bool,
    blockers: &mut Vec<String>,
) -> Value {
    let mut decisions = BTreeMap::new();
    for name in active_types {
        let old = &before["types"][name];
        let new = &after["types"][name];
        let problem = if old.is_null() {
            Some(
                "source policy is unresolved; restore its original catalog or explicitly map the type",
            )
        } else if !associated && old["repository"] == "required" {
            Some("requires a repository; map to an actual checkout or review a type conversion")
        } else if new.is_null() {
            Some(
                "missing destination route; restore or explicitly convert the project-specific catalog",
            )
        } else if !associated && new["repository"] == "required" {
            Some(
                "destination policy requires a repository; map to an actual checkout or convert the type",
            )
        } else if associated
            && (old["repository"] == "forbidden" || new["repository"] == "forbidden")
        {
            Some("forbids a repository; review the association and policy before import")
        } else if old["preview"]["status"] != "available" || new["preview"]["status"] != "available"
        {
            Some("the representative dry-run failed; repair the catalog and refresh the plan")
        } else if [
            "definition",
            "fields",
            "repository",
            "agent",
            "workflow",
            "landing",
            "workspace",
            "deliverable",
        ]
        .iter()
        .any(|key| old[*key] != new[*key])
        {
            Some(
                "the project-specific type, route or landing changed; reconcile it explicitly rather than substituting another catalog",
            )
        } else {
            None
        };
        if let Some(problem) = problem {
            blockers.push(format!("active type {name}: {problem}"));
        }
        decisions.insert(name, json!({"before":old["repository"],"after":new["repository"],
            "decision":if problem.is_some() { "review_required" } else { "preserve" }, "reason":problem}));
    }
    json!(decisions)
}

pub(super) fn review(
    home: &Path,
    project: &Path,
    checkout: Option<&Path>,
    active_types: &BTreeSet<String>,
    blockers: &mut Vec<String>,
) -> Value {
    let dir = project.join(crate::env::DIR_NAME);
    let path = dir.join("config.toml");
    let mut source = Value::Null;
    let old = load(&path, true, &mut source, blockers);
    let mut actions = vec![
        "Retain declaring manifests, prompts, private includes and executable resources at their original paths; archive runtime files separately.",
        "Use the installation database and worktree root for new work; do not import enabled automation or project machine settings.",
    ];
    if let Some(graph) = &old {
        inspect(graph, &mut source, blockers);
        if source["remove"].is_array() {
            actions.push("Remove issues.prefix from the proposed manifest; retain old identifiers only in import history.");
        }
    } else if source["status"] == "absent" {
        actions.push(
            "No project manifest: inspect archival data without inferring the historical catalog.",
        );
    }
    let mut target = json!({"status":"inherit", "path":home.join("config.toml"), "resources":[]});
    let repository = match checkout {
        Some(primary) if primary == project => {
            if old.is_some() {
                actions.push("Keep explicit repository overrides and relative imports in place. Remove installation-only sections in a review copy; stage tracked changes for review, never auto-commit.");
            }
            old.as_ref()
                .and_then(|graph| overlay(&path, graph, &mut target, blockers))
        }
        Some(primary) => {
            actions.push("Compare the project catalog with the primary checkout; reconcile overrides and working subdirectory before moving any configuration.");
            let root = primary.join(crate::env::DIR_NAME).join("config.toml");
            let graph = load(&root, false, &mut target, blockers);
            if let Some(graph) = &graph {
                inspect(graph, &mut target, blockers);
            }
            graph
        }
        None => {
            actions.push("Keep this project catalog for archival review. Unassociated work will not inherit its overrides; review any required mapping or conversion.");
            None
        }
    };
    let before = old.map_or(Value::Null, |graph| {
        effective(
            None,
            graph,
            &dir,
            checkout.map(|_| project),
            true,
            &mut source,
            blockers,
        )
    });
    let mut installation = Value::Null;
    let user = load(
        &home.join("config.toml"),
        false,
        &mut installation,
        blockers,
    );
    let after = match (user, repository) {
        (Some(user), Some(graph)) => effective(
            Some(user),
            graph,
            home,
            checkout,
            false,
            &mut target,
            blockers,
        ),
        (Some(user), None)
            if target["status"] != "invalid"
                && !(checkout == Some(project) && source["status"] == "invalid")
                && target["status"] != "proposed" =>
        {
            effective(None, user, home, checkout, false, &mut target, blockers)
        }
        _ => Value::Null,
    };
    let active = active_decisions(active_types, &before, &after, checkout.is_some(), blockers);
    let mut common = Vec::new();
    let mut conflicts = Vec::new();
    if before.is_object() && after.is_object() {
        for key in ["user", "claims", "wait", "queue", "capacity", "skill"] {
            if before["settings"][key] == after["settings"][key] {
                common.push(key);
            } else {
                conflicts.push(key);
            }
        }
    }
    if !conflicts.is_empty() {
        blockers.push(format!("{}: conflicting installation-only settings ({}); reconcile them explicitly without promoting a project's settings globally", path.display(), conflicts.join(", ")));
    }
    json!({
        "source":source, "target":target, "before":before, "after":after,
        "differences":differences(&before,&after), "active_types":active,
        "consolidation_candidates":common, "installation_conflicts":conflicts, "actions":actions,
        "scope":"Explicit legacy project only; compare separately archived legacy user settings before accepting inherited defaults."
    })
}
