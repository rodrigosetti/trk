//! Offline configuration conversion review. Never consult the invoking checkout
//! or an ambient legacy user directory. Only a reviewed overlay may follow work
//! to a primary checkout; unassociated issues use the installation alone.
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use serde_json::{Value, json};
use toml_edit::DocumentMut;
use trk_core::config_v2::resources::BuiltinResources;
use trk_core::error::bad_args;

mod destination;
mod inventory;
mod preview;
mod queries;
#[cfg(test)]
mod tests;

use inventory::{Graph, digest, inspect, load, problem};
use preview::effective;

pub(super) fn destination(
    home: &Path,
    db: &rusqlite::Connection,
    blockers: &mut Vec<String>,
) -> Value {
    destination::review(home, db, blockers).unwrap_or_else(|error| {
        blockers.push(format!("cannot verify destination catalogs: {error}"));
        Value::Null
    })
}

const INSTALLATION_ONLY: [&str; 6] = ["user", "claims", "wait", "queue", "capacity", "skill"];

// Validate the entire legacy graph before this step. Removing a machine section
// must never turn an unknown setting or malformed declaration into valid TOML.
fn overlay(
    path: &Path,
    graph: &Graph,
    target: &mut Value,
    blockers: &mut Vec<String>,
) -> Option<(Graph, Option<String>)> {
    let source = graph.source(&graph.root);
    let mut doc = source
        .parse::<DocumentMut>()
        .map_err(|error| {
            blockers.push(format!("{}: invalid overlay TOML: {error}", path.display()));
        })
        .ok()?;
    let mut remove = Vec::new();
    for section in INSTALLATION_ONLY {
        if doc.remove(section).is_some() {
            remove.push(section);
        }
    }
    if let Some(run) = doc.get_mut("run").and_then(|item| item.as_table_like_mut())
        && run.remove("worktrees").is_some()
    {
        remove.push("run.worktrees");
    }
    // Do not reserialize an unchanged overlay (in particular, preserve CRLF).
    let converted = (!remove.is_empty()).then(|| doc.to_string());
    let text = converted.as_deref().unwrap_or(source);
    *target = json!({"path":path, "sha256":digest(text.as_bytes()), "installation_only":remove,
        "resources":[], "status":"proposed"});
    Graph::from_text(path, text, &BuiltinResources)
        .map(|graph| (graph, converted))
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
            if group == "settings" && key == "run" {
                for setting in ["base", "verify", "worktrees"] {
                    if before[group][key][setting] != after[group][key][setting] {
                        changes.push(format!("settings.run.{setting}"));
                    }
                }
            } else if before[group][key] != after[group][key] {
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
        } else if !associated && old["workspace"] == "tracker_configuration" {
            Some(
                "project configuration work would target the user installation; reconcile its authority explicitly before import",
            )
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
        } else if old != new {
            Some(
                "the project-specific type, route, landing or launch behavior changed; reconcile it explicitly rather than substituting another catalog",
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
    proposal(home, project, checkout, active_types, blockers).0
}

// Derive the bytes and the reviewed report together. Neither a staged file nor
// a path/patch supplied by the plan is an input to configuration resolution.
fn proposal(
    home: &Path,
    project: &Path,
    checkout: Option<&Path>,
    active_types: &BTreeSet<String>,
    blockers: &mut Vec<String>,
) -> (Value, Option<String>) {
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
        if checkout.is_some() || !active_types.is_empty() {
            source["selectors"] = queries::inspect(graph, &path, checkout.is_some(), blockers);
        }
        if source["remove"].is_array() {
            actions.push("Remove issues.prefix from the proposed manifest; retain old identifiers only in import history.");
        }
    } else if source["status"] == "absent" {
        actions.push(
            "No project manifest: inspect archival data without inferring the historical catalog.",
        );
    }
    let mut target = json!({"status":"inherit", "path":home.join("config.toml"), "resources":[]});
    let mut converted = None;
    let repository = match checkout {
        Some(primary) if primary == project => {
            if old.is_some() {
                actions.push("Keep explicit repository overrides and relative imports in place. Remove installation-only sections in a review copy; stage tracked changes for review, never auto-commit.");
            }
            old.as_ref().and_then(|graph| {
                let (overlay, text) = overlay(&path, graph, &mut target, blockers)?;
                if target["sha256"] != source["sha256"] {
                    if Path::new(&inventory::owner(&graph.root)) != path
                        || !path.symlink_metadata().is_ok_and(|m| m.nlink() == 1)
                    {
                        blockers.push(format!(
                            "{}: reconcile the linked or shared manifest before staging a conversion",
                            path.display()
                        ));
                    }
                    // Prefix removal happens during strict legacy parsing.
                    converted = Some(text.unwrap_or_else(|| graph.source(&graph.root).to_owned()));
                }
                Some(overlay)
            })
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
    let mut installation = Value::Null;
    let user = load(
        &home.join("config.toml"),
        false,
        &mut installation,
        blockers,
    );
    if let Some(user) = &user {
        inspect(user, &mut installation, blockers);
    } else if installation["status"] == "absent" {
        blockers.push(format!(
            "{}: restore the installation manifest before import",
            home.join("config.toml").display()
        ));
    }
    let after = match (user, repository) {
        (Some(user), Some(graph)) => effective(
            Some(user),
            graph,
            home,
            checkout,
            None,
            &mut target,
            blockers,
        ),
        (Some(user), None)
            if target["status"] != "invalid"
                && !(checkout == Some(project) && source["status"] == "invalid")
                && target["status"] != "proposed" =>
        {
            effective(None, user, home, checkout, None, &mut target, blockers)
        }
        _ => Value::Null,
    };
    let before = old.map_or(Value::Null, |graph| {
        effective(
            None,
            graph,
            home,
            checkout.map(|_| project),
            after["settings"]["run"]["worktrees"].as_str(),
            &mut source,
            blockers,
        )
    });
    if converted.is_some()
        && (installation["graph"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(
                [&installation, &target, &source]
                    .into_iter()
                    .flat_map(inventory::resources),
            ))
        .any(|asset| asset["source"].as_str().map(Path::new) == Some(path.as_path()))
    {
        blockers.push(format!(
            "{}: this manifest is also an import, prompt or executable resource; separate it before conversion",
            path.display()
        ));
    }
    let active = active_decisions(active_types, &before, &after, checkout.is_some(), blockers);
    let mut common = Vec::new();
    let mut conflicts = Vec::new();
    if before.is_object() && after.is_object() {
        for key in INSTALLATION_ONLY {
            if before["settings"][key] == after["settings"][key] {
                common.push(key);
            } else {
                conflicts.push(key);
            }
        }
    }
    let changes = differences(&before, &after);
    // A closed-only non-Git archive has no operational catalog to convert.
    if before.is_object() && after.is_object() && (checkout.is_some() || !active_types.is_empty()) {
        if !conflicts.is_empty() {
            blockers.push(format!("{}: conflicting installation-only settings ({}); reconcile them explicitly without promoting a project's settings globally", path.display(), conflicts.join(", ")));
        }
        let drift: Vec<_> = changes
            .iter()
            .filter(|key| {
                *key != "settings.run.worktrees"
                    && !key
                        .strip_prefix("settings.")
                        .is_some_and(|s| INSTALLATION_ONLY.contains(&s))
            })
            .map(String::as_str)
            .collect();
        if !drift.is_empty() {
            blockers.push(format!(
                "{}: effective configuration or dry-run behavior would change ({}); reconcile explicit overrides and refresh the plan",
                path.display(), drift.join(", ")
            ));
        }
    }
    let files = inventory::files([&source, &installation, &target], blockers);
    let report = json!({
        "source":source, "target":target, "before":before, "after":after,
        "files":files, "differences":changes, "active_types":active,
        "consolidation_candidates":common, "installation_conflicts":conflicts, "actions":actions,
        "scope":"Explicit legacy project only; compare separately archived legacy user settings before accepting inherited defaults."
    });
    (report, converted)
}

/// Recompile from the original declaring paths. A new prompt, include, profile
/// or executable can invalidate a conversion even if the root bytes still match.
pub(super) fn conversion(
    home: &Path,
    root: &Path,
    configuration: &Value,
) -> trk_core::Result<Option<String>> {
    if configuration == &json!({"status":"detached database; no project catalog"}) {
        return Ok(None);
    }
    let checkout = configuration["after"]["checkout"].as_str().map(Path::new);
    if checkout.is_some_and(|primary| primary != root) {
        return Err(bad_args(
            "reconcile the nested project with its primary checkout before conversion",
        ));
    }
    let active = configuration["active_types"]
        .as_object()
        .ok_or_else(|| bad_args("missing configuration review; refresh the import plan"))?
        .keys()
        .cloned()
        .collect();
    let mut blockers = Vec::new();
    let (reviewed, converted) = proposal(home, root, checkout, &active, &mut blockers);
    if let Some(reason) = blockers.first() {
        return Err(bad_args(reason.to_owned()));
    }
    if &reviewed != configuration {
        return Err(bad_args(format!(
            "{}: configuration or dry-run changed; refresh the import plan",
            root.display()
        )));
    }
    Ok(converted)
}

/// Epic renames are known only after the whole batch has reserved its keys.
pub(super) fn check_epics(configuration: &Value, mapping: &Value, blockers: &mut Vec<String>) {
    let selectors = &configuration["source"]["selectors"];
    let Some(epics) = selectors["epic_sha256"].as_array() else {
        return;
    };
    let pattern = selectors["epic_pattern"] == true;
    if epics.is_empty() && !pattern {
        return;
    }
    let selected = |key: &str| {
        let hash = digest(key.as_bytes());
        epics
            .iter()
            .any(|entry| entry.as_str() == Some(hash.as_str()))
    };
    for (old, value) in mapping.as_object().into_iter().flatten() {
        let Some(new) = value.as_str() else {
            blockers.push(format!("invalid import translation for epic '{old}'"));
            continue;
        };
        if old != new && (pattern || selected(old) || selected(new)) {
            blockers.push(format!(
                "{}: a saved view or worker may select a renamed epic; reconcile its query with the reviewed mapping",
                configuration["source"]["path"]
            ));
            break;
        }
    }
}
