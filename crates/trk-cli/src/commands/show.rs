use trk_core::error::{Code, Error, Result, bad_args};

use crate::env::Env;
use crate::render::Out;
use crate::{Cmd, Global};

use serde_json::json;
use trk_core::view::With;

pub(super) fn run(env: &Env, g: &Global, cmd: Cmd) -> Result<Out> {
    match cmd {
        Cmd::Show { ids, with, verbose } => {
            let mut local = None;
            let w = With::parse(&with);
            let mut items = vec![];
            for id in &ids {
                let issue = if let Some((path, id_part)) = id.rsplit_once(':') {
                    if path.is_empty() || id_part.trim().is_empty() {
                        return Err(bad_args("expected path:issue-id")
                            .with_hint("use e.g. `trk show ../api:api-4kq` or `trk show .:ID`"));
                    }
                    // Closing any source descriptor releases this process's
                    // POSIX locks, so never retain a local SQLite connection
                    // while taking a qualified snapshot (which may be `.`).
                    drop(local.take());
                    let target = Env::at(env.reference_location(path)?, g)?;
                    let snapshot = tempfile::tempdir()?;
                    let database = snapshot.path().join(crate::env::DB_NAME);
                    super::show_snapshot::copy(&target.loc.home.db, &database)?;
                    let store = trk_core::Store::open_read_only(&database, target.store_opts()?)
                        .map_err(|error| {
                            Error::new(
                                error.code(),
                                format!(
                                    "cannot read tracker in {}: {error}",
                                    target.loc.root.display()
                                ),
                            )
                            .with_hint(
                                error
                                    .hint()
                                    .unwrap_or("check that the target tracker is readable"),
                            )
                        })?;
                    show_issue(&target, &store, id_part, w, verbose).map_err(|error| {
                        if error.code() == Code::NotFound {
                            Error::new(
                                Code::NotFound,
                                format!(
                                    "issue '{id_part}' not found in {}",
                                    target.loc.root.display()
                                ),
                            )
                            .with_issue(id)
                            .with_hint(format!(
                                "check the issue ID with `trk list` in {}",
                                target.loc.root.display()
                            ))
                        } else {
                            error
                        }
                    })?
                } else {
                    if local.is_none() {
                        local = Some(env.store()?);
                    }
                    show_issue(env, local.as_ref().unwrap(), id, w, verbose)?
                };
                items.push(issue);
            }
            if items.len() == 1 {
                Ok(Out::Issue(items.pop().unwrap()))
            } else {
                Ok(Out::IssueList(items))
            }
        }
        _ => unreachable!(),
    }
}

fn show_issue(
    env: &Env,
    store: &trk_core::Store,
    id: &str,
    with: With,
    verbose: bool,
) -> Result<serde_json::Value> {
    let mut issue = store.read(env.actor.as_deref(), |c| c.show(id, with))?;
    // Historical content stays readable when today's checkout or catalog is
    // unavailable. Never present the user's route as the repository's route.
    let selected = env.for_issue(&issue);
    if let Ok(selected) = &selected
        && let Some(name) = issue["type"].as_str()
        && let Some(active) = selected
            .as_ref()
            .unwrap_or(env)
            .schema2
            .catalog
            .types
            .get(name)
    {
        issue["routing"] = json!({
            "type": name, "selection": active.selection,
            "route": {"agent": active.route.value.agent, "workflow": active.route.value.workflow,
                "origins": active.route.origins},
        });
    }
    let launches = store.read(env.actor.as_deref(), |c| {
        let id = issue["id"].as_str().unwrap_or(id);
        let events = c.log(id)?;
        let started_claims: std::collections::BTreeMap<_, _> = events
            .iter()
            .filter(|event| event.payload["changes"].get("claim.terminal").is_some())
            .filter_map(|event| {
                event.payload["claim"]
                    .as_i64()
                    .map(|claim| (claim, event.seq))
            })
            .collect();
        let started_runs: std::collections::BTreeSet<_> = if verbose {
            Default::default()
        } else {
            c.run_history(id)?
                .into_iter()
                .filter(|run| {
                    matches!(run.phase.as_str(), "started" | "waiting")
                        || run.outcome.as_deref() == Some("session_ended")
                })
                .map(|run| run.id)
                .collect()
        };
        Ok(events
            .iter()
            .filter(|event| event.payload.get("launch_plan").is_some())
            .map(|event| {
                let plan = &event.payload["launch_plan"];
                let mut launch = json!({"claim": event.payload["claim"], "at": event.at,
                    "actor": event.actor});
                if verbose {
                    launch["plan"] = plan.clone();
                } else {
                    let run_id = plan["run_id"]
                        .as_str()
                        .or_else(|| plan["identity"]["run_id"].as_str());
                    // A saved plan is preparation, not proof that the launcher ran.
                    let started = event.payload["claim"]
                        .as_i64()
                        .and_then(|claim| started_claims.get(&claim))
                        .is_some_and(|seq| *seq > event.seq)
                        || run_id.is_some_and(|id| started_runs.contains(id));
                    launch["status"] = json!(if started { "started" } else { "prepared" });
                    launch["agent"] = plan["agent"]["reference"]["identity"]["name"].clone();
                    launch["model"] = plan["model"].clone();
                    if let Some(run_id) = run_id {
                        launch["run_id"] = json!(run_id);
                    }
                }
                launch
            })
            .collect::<Vec<_>>())
    })?;
    if !launches.is_empty() {
        issue["launches"] = json!(launches);
    }
    if !verbose {
        if let Some(content) = issue["content"].as_object_mut() {
            content.remove("origin");
        }
        if let Some(routing) = issue["routing"].as_object_mut() {
            routing.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "type" | "description" | "agent" | "override_agent" | "worktree" | "route"
                )
            });
            if let Some(route) = routing
                .get_mut("route")
                .and_then(|route| route.as_object_mut())
            {
                route.remove("origins");
                for key in ["agent", "workflow"] {
                    if let Some(reference) = route.get_mut(key) {
                        *reference = reference["identity"]["name"].take();
                    }
                }
            }
        }
    }
    Ok(issue)
}
