use trk_core::error::{Result, bad_args};

use crate::Cmd;
use crate::env::Env;
use crate::render::Out;

use serde_json::json;
use trk_core::view::With;

pub(super) fn run(env: &Env, cmd: Cmd) -> Result<Out> {
    match cmd {
        Cmd::Show {
            ids,
            with,
            verbose,
            mentions,
        } => {
            if let Some(qualified) = ids.iter().find(|id| id.contains(':')) {
                return Err(bad_args("project-qualified issue references are no longer supported")
                    .with_detail("reference", qualified.as_str())
                    .with_hint("use a canonical ID, or `trk import lookup OLD_ID --source TOKEN` for imported history"));
            }
            let store = env.store()?;
            let w = With::parse(&with);
            let mut items = ids
                .iter()
                .map(|id| show_issue(env, &store, id, w, verbose, mentions))
                .collect::<Result<Vec<_>>>()?;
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
    mentions: bool,
) -> Result<serde_json::Value> {
    let mut issue = store.read(env.actor.as_deref(), |c| {
        let mut issue = serde_json::to_value(trk_app::detail(c, id, with)?)?;
        if mentions {
            let description =
                c.issue_references(id, issue["description"].as_str().unwrap_or_default())?;
            let mut answers = serde_json::Map::new();
            if let Some(fields) = issue["content"]["answers"].as_object() {
                for (field, text) in fields {
                    let found = c.issue_references(id, text.as_str().unwrap_or_default())?;
                    if !found.is_empty() {
                        answers.insert(field.clone(), json!(found));
                    }
                }
            }
            let mut notes = Vec::new();
            if let Some(rows) = issue["notes"].as_array() {
                for note in rows {
                    let found =
                        c.issue_references(id, note["body"].as_str().unwrap_or_default())?;
                    if !found.is_empty() {
                        notes.push(json!({"seq": note["seq"], "mentions": found}));
                    }
                }
            }
            issue["mentions"] =
                json!({"description": description, "answers": answers, "notes": notes});
        }
        Ok(issue)
    })?;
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
