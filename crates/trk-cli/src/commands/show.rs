use trk_core::error::{Code, Error, Result, bad_args};

use crate::env::Env;
use crate::render::Out;
use crate::{Cmd, Global};

use serde_json::json;
use trk_core::view::With;

pub(super) fn run(env: &Env, g: &Global, cmd: Cmd) -> Result<Out> {
    match cmd {
        Cmd::Show { ids, with } => {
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
                    super::show_snapshot::copy(&target.db, &database)?;
                    let store = trk_core::Store::open_read_only(&database, target.store_opts()?)
                        .map_err(|error| {
                            Error::new(
                                error.code(),
                                format!(
                                    "cannot read tracker in {}: {error}",
                                    target.root.display()
                                ),
                            )
                            .with_hint(
                                error
                                    .hint()
                                    .unwrap_or("check that the target tracker is readable"),
                            )
                        })?;
                    show_issue(&target, &store, id_part, w).map_err(|error| {
                        if error.code() == Code::NotFound {
                            Error::new(
                                Code::NotFound,
                                format!("issue '{id_part}' not found in {}", target.root.display()),
                            )
                            .with_issue(id)
                            .with_hint(format!(
                                "check the issue ID with `trk list` in {}",
                                target.root.display()
                            ))
                        } else {
                            error
                        }
                    })?
                } else {
                    if local.is_none() {
                        local = Some(env.store()?);
                    }
                    show_issue(env, local.as_ref().unwrap(), id, w)?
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
) -> Result<serde_json::Value> {
    let mut issue = store.read(env.actor.as_deref(), |c| c.show(id, with))?;
    if let Some(config) = &env.schema2 {
        if let Some(name) = issue["type"].as_str()
            && let Some(active) = config.catalog.types.get(name)
        {
            issue["routing"] = json!({
                "type": name, "selection": active.selection,
                "route": {"agent": active.route.value.agent, "workflow": active.route.value.workflow,
                    "origins": active.route.origins},
            });
        }
    } else if store
        .opts
        .known_types
        .iter()
        .any(|name| Some(name.as_str()) == issue["type"].as_str())
    {
        let cfg = trk_agent::routing::RoutingConfig::new(&env.config);
        issue["routing"] = json!(cfg.resolve(issue["type"].as_str().unwrap_or_default(), None)?);
    }
    let launches = store.read(env.actor.as_deref(), |c| {
        Ok(c.log(issue["id"].as_str().unwrap_or(id))?
            .into_iter()
            .filter(|event| event.payload.get("launch_plan").is_some())
            .map(|event| {
                json!({"claim": event.payload["claim"], "at": event.at,
                "actor": event.actor, "plan": event.payload["launch_plan"]})
            })
            .collect::<Vec<_>>())
    })?;
    if !launches.is_empty() {
        issue["launches"] = json!(launches);
    }
    Ok(issue)
}
