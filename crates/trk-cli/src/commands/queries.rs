//! Host integration for tracking queries. Saved views and catalog policy are
//! resolved against the server's current installation, never the caller's cwd.
use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{Value, json, to_value};
use trk_app::tracking::queries::{self, Listing, Observation, Read};
use trk_core::error::bad_args;
use trk_core::view::With;
use trk_core::{Result, Store};

use super::{SHOWN, fields, project};
use crate::env::Env;
use crate::render::{Out, Renderer};

pub(super) fn read(env: &Env, store: &Store, request: Read) -> Result<Value> {
    let actor = env.actor.as_deref();
    match request {
        Read::List {
            checkout,
            query,
            fields,
            sort,
            limit,
            ready,
        } => {
            if let Some(checkout) = &checkout {
                checkout.check_metadata()?;
            }
            let query = crate::query::resolve(env, &query, fields, sort, limit, ready)?;
            let items = store.read(actor, |c| {
                c.list_in_repository(
                    &query.query,
                    query.sort.as_deref(),
                    query.limit,
                    checkout.as_ref(),
                )
            })?;
            Ok(to_value(Listing {
                items,
                fields: query.fields,
            })?)
        }
        Read::Show {
            ids,
            with,
            verbose,
            mentions,
        } => {
            queries::show_ids(&ids)?;
            let with = With::parse(&with);
            let mut items = store.read(actor, |c| {
                ids.iter()
                    .map(|id| queries::show(c, id, with, verbose, mentions))
                    .collect::<Result<Vec<_>>>()
            })?;
            for issue in &mut items {
                routing(env, issue, verbose);
            }
            Ok(Value::Array(items))
        }
        Read::Observe { target, observer } => {
            // Each request owns its connection. Never extend an observation with a busy wait.
            store.conn().busy_timeout(Duration::ZERO)?;
            let observation = store.read(actor, |c| {
                Observation::read(c, &target, observer.as_deref())
            })?;
            Ok(to_value(observation)?)
        }
        Read::Log { id } => Ok(to_value(
            store.read(None, |c| trk_app::activity(c, id.as_deref()))?,
        )?),
        Read::Runs { id } => {
            let runs = store.read(None, |c| {
                let records = c.run_history(&id)?;
                let Some(first) = records.first() else {
                    return Ok(Vec::new());
                };
                let issue = c.issue(&first.issue_id)?;
                let claim = c.session_claim(&first.issue_id)?;
                crate::run_status::inspect_history(
                    env,
                    c,
                    records,
                    issue.state,
                    claim.as_ref(),
                    true,
                )
            })?;
            Ok(to_value(runs)?)
        }
        Read::Whoami { checkout, compact } => {
            let selected = checkout
                .as_ref()
                .map(|checkout| env.for_stored_checkout(checkout))
                .transpose()?
                .flatten();
            project::identity(
                selected.as_ref().unwrap_or(env),
                store,
                checkout.as_ref(),
                compact,
            )
        }
        Read::Fields {
            checkout,
            issue_type,
            verbose,
        } => {
            let selected = if let Some(checkout) = &checkout {
                let selected = env.for_stored_checkout(checkout)?;
                store.read(None, |c| c.repository_id(checkout))?;
                selected
            } else {
                None
            };
            fields::discover(
                selected.as_ref().unwrap_or(env),
                issue_type.as_deref(),
                verbose,
            )
        }
        Read::Tags {} => Ok(to_value(&env.user.tags)?),
        Read::Complete { prefix } => Ok(to_value(
            store.read(None, |c| c.complete_issue_ids(&prefix))?,
        )?),
        Read::Graph {
            id,
            query,
            depth,
            dependents,
        } => {
            let depth = depth.unwrap_or(usize::from(id.is_some()));
            let nodes = store.read(actor, |c| {
                let seeds = match (id, query) {
                    (Some(id), None) => vec![trk_app::detail(c, &id, SHOWN)?],
                    (None, Some(query)) => {
                        let q = crate::query::resolve(env, &query, None, None, None, false)?;
                        c.list(&q.query, q.sort.as_deref(), q.limit)?
                    }
                    _ => return Err(bad_args("graph requires exactly one of ID or --query")),
                };
                queries::graph(c, seeds, depth, dependents, SHOWN)
            })?;
            Ok(to_value(nodes)?)
        }
    }
}

// Historical content stays readable when today's checkout or catalog is
// unavailable. Never present the user's route as the repository's route.
fn routing(env: &Env, issue: &mut Value, verbose: bool) {
    if let Ok(selected) = env.for_issue(issue)
        && let Some(name) = issue["type"].as_str()
        && let Some(active) = selected
            .as_ref()
            .unwrap_or(env)
            .schema2
            .catalog
            .types
            .get(name)
    {
        let route = &active.route.value;
        issue["routing"] = if verbose {
            json!({"type": name, "selection": active.selection,
                "route": {"agent": route.agent, "workflow": route.workflow, "origins": active.route.origins}})
        } else {
            json!({"type": name, "route": {"agent": route.agent.identity.name, "workflow": route.workflow.identity.name}})
        };
    }
}

pub(super) fn tags(env: &Env, r: &Renderer) -> Result<Out> {
    let tags: BTreeMap<String, String> = crate::server::read(env, Read::Tags {})?;
    let data = tags
        .iter()
        .map(|(name, description)| json!({"name": name, "description": description}))
        .collect();
    Ok(Out::Text(r.tags(&tags), Value::Array(data)))
}
