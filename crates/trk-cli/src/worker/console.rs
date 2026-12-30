//! Browser worker selection never probes a launcher or infers an invoking pane.
use std::collections::BTreeSet;

use serde::Serialize;
use sha2::{Digest, Sha256};
use trk_core::Ctx;
use trk_core::model::State;
use trk_core::queue::QueueFailure;
use trk_core::rex::WorkerDestination;

use super::{
    Code, Env, Error, Health, Result, Scope, WorkerRexRouting, WorkerSelection, selection, split,
    states, workers,
};
use crate::{launcher, rex};

#[derive(Serialize)]
pub(crate) struct Worker {
    #[serde(rename = "worker")]
    name: String,
    repository: Option<String>,
    query: Option<String>,
    slots: Option<usize>,
    occupied: usize,
    owned: usize,
    available: usize,
    resumptions: Vec<String>,
    owners: Vec<Owner>,
    intent: &'static str,
    status: &'static str,
    enabled: bool,
    set_by: Option<String>,
    set_at: Option<String>,
    last_failure: Option<QueueFailure>,
    last_dispatch: Option<String>,
    selection: WorkerSelection,
    rex_routing: Option<WorkerRexRouting>,
    rex_profiles: Vec<String>,
    destination: Option<Destination>,
    revision: String,
}

#[derive(Serialize)]
struct Owner {
    issue: String,
    run_id: String,
    actor: String,
    phase: String,
    state: State,
    occupies_slot: bool,
}

#[derive(Serialize)]
struct Destination {
    profile: Option<String>,
    session_id: String,
}

pub(crate) fn revision(env: Option<&Env>, data: &impl Serialize) -> Result<String> {
    let mut hash = Sha256::new();
    if let Some(env) = env {
        let config = &env.schema2;
        for graph in config.user.iter().chain([&config.project]) {
            for (id, _) in graph.bundles() {
                hash.update(serde_json::to_vec(id)?);
                hash.update(Sha256::digest(graph.source(id).as_bytes()));
            }
        }
    }
    hash.update(serde_json::to_vec(data)?);
    Ok(data_encoding::HEXLOWER.encode(&hash.finalize()))
}

// set_at is rounded to seconds. Include the event sequence so a pause/start
// cycle or a destination changed back within the same second still expires review.
pub(crate) fn change(c: &Ctx, worker: Option<&str>) -> Result<i64> {
    Ok(c.conn.query_row(
        "SELECT coalesce(max(seq),0) FROM event WHERE issue_id IS NULL AND op='set' AND
         ((?1 IS NULL AND json_type(payload,'$.queue') IS NOT NULL)
         OR json_extract(payload,'$.worker.name')=?1
         OR json_extract(payload,'$.worker_rex_destination.worker')=?1)",
        [worker],
        |r| r.get(0),
    )?)
}

fn inspect(
    c: &Ctx,
    coordinator: &Health,
    scope: &Scope,
    env: Option<&Env>,
    local: &str,
) -> Result<Worker> {
    let name = scope.key(local);
    let setting = c.worker_setting(&name)?;
    let definition = env.and_then(|env| env.user.workers.get(local));
    let slots = definition.map(|d| d.slots.get());
    let owners = c
        .worker_attempts(&name)?
        .into_iter()
        .map(|a| {
            Ok(Owner {
                state: c.issue(&a.issue)?.state,
                issue: a.issue,
                run_id: a.run_id,
                actor: a.actor,
                phase: a.phase,
                occupies_slot: a.occupies_slot,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let occupied = c.worker_occupied(&name)?;
    let available = c.worker_available(&name, slots.unwrap_or(0))?;
    let resumptions = c.worker_resumptions(&name)?;
    let selection = match env {
        Some(env) => selection(env, c, scope, local, available),
        None => WorkerSelection {
            decision: "unavailable".into(),
            issues: vec![],
            error: None,
            release_backoff: None,
        },
    };
    let (intent, status) = states(definition.is_some(), &setting, coordinator);
    let rex_routing = definition.map(|d| d.rex_routing);
    let destination = c
        .worker_rex_destination(&name)?
        .filter(|_| rex_routing != Some(WorkerRexRouting::Repository));
    let supervisor = coordinator
        .identity()
        .map(|s| (s.pid, &s.host, &s.started_at));
    let revision = revision(
        env,
        &(
            change(c, Some(&name))?,
            &name,
            &scope.checkout,
            setting.enabled,
            &setting.set_at,
            rex_routing,
            &destination,
            supervisor,
            &owners,
            &selection,
            occupied,
            available,
            &resumptions,
        ),
    )?;
    let mut rex_profiles = Vec::new();
    if let Some(env) = env.filter(|_| definition.is_some()) {
        let profiles = &env.schema2.catalog.settings.launcher;
        for key in profiles.use_profiles.iter().flatten() {
            if let Some(profile) = profiles.profiles.get(key)
                && launcher::from_schema2(key.as_str(), profile, profiles).is_rex()
            {
                rex_profiles.push(key.as_str().to_owned());
            }
        }
    }
    Ok(Worker {
        name,
        repository: scope.checkout.as_ref().map(|r| r.primary_root.clone()),
        query: definition.map(|d| d.query.clone()),
        slots,
        occupied,
        owned: owners.len(),
        available,
        resumptions,
        owners,
        intent,
        status,
        enabled: setting.enabled,
        set_by: setting.set_by,
        set_at: setting.set_at,
        last_failure: setting.last_failure,
        last_dispatch: setting
            .last_dispatch
            .and_then(|d| d["decision"].as_str().map(str::to_owned)),
        selection,
        rex_routing,
        rex_profiles,
        revision,
        destination: destination.map(|d| Destination {
            profile: d.launcher,
            session_id: d.target.session_id,
        }),
    })
}

/// Include never-started definitions from known repositories as well as retained
/// owners from unavailable checkouts. A broken overlay must not prevent pause.
pub(crate) fn inventory(env: &Env, c: &Ctx) -> Result<Vec<Worker>> {
    let coordinator = workers::health(&env.loc.home.dir)?;
    let retained = c.worker_names()?;
    let mut rows = Vec::new();
    let mut append = |scope: Scope, selected: Option<&Env>| -> Result<()> {
        let mut names = BTreeSet::new();
        for name in &retained {
            let (id, local) = split(name)?;
            if id == scope.id.as_deref() {
                names.insert(local);
            }
        }
        if let Some(selected) = selected {
            names.extend(selected.user.workers.keys().map(String::as_str));
        }
        for name in names {
            rows.push(inspect(c, &coordinator, &scope, selected, name)?);
        }
        Ok(())
    };
    append(Scope::default(), Some(env))?;
    for repo in c.repositories()? {
        let scope = Scope {
            id: Some(repo.id),
            checkout: Some(repo.checkout),
        };
        let selected = scope.load(env).ok();
        append(scope, selected.as_ref())?;
    }
    Ok(rows)
}

pub(crate) fn reviewed(env: &Env, c: &Ctx, name: &str, revision: &str) -> Result<()> {
    let (id, local) = split(name)?;
    let scope = id
        .map(|id| Scope::stored(c, id))
        .transpose()?
        .unwrap_or_default();
    let selected = scope.load(env).ok();
    let row = inspect(
        c,
        &workers::health(&env.loc.home.dir)?,
        &scope,
        selected.as_ref(),
        local,
    )?;
    if row.revision != revision || row.name != name {
        return Err(Error::new(Code::StaleIssue, "review worker again"));
    }
    if row.slots.is_none() && !row.enabled {
        return Err(Error::new(Code::NotFound, "unknown worker"));
    }
    Ok(())
}

/// Only confirmed start and bind may contact a launcher. The profile is always
/// selected by the worker's own manifest, never an endpoint supplied by HTTP.
pub(crate) fn prepare(
    env: &Env,
    store: &trk_core::Store,
    name: &str,
    bind: Option<(&str, &str)>,
) -> Result<Option<WorkerDestination>> {
    let (id, local) = split(name)?;
    let scope = store.read(None, |c| {
        Ok(id
            .map(|id| Scope::stored(c, id))
            .transpose()?
            .unwrap_or_default())
    })?;
    let current = scope.load(env)?;
    let worker = current
        .user
        .workers
        .get(local)
        .ok_or_else(|| Error::new(Code::NotFound, "missing worker definition"))?;
    let query = crate::query::resolve(&current, &worker.query, None, None, None, true)?;
    store.read(None, |c| {
        c.list_in_repository(
            &query.query,
            query.sort.as_deref(),
            Some(0),
            scope.checkout.as_ref(),
        )
    })?;
    if worker.rex_routing == WorkerRexRouting::Repository {
        return if bind.is_some() {
            Err(Error::new(
                Code::InvalidState,
                "only fixed Rex routing can be bound",
            ))
        } else {
            Ok(None)
        };
    }
    let Some(launcher) =
        launcher::selected(&current.schema2, scope.cwd(env))?.filter(launcher::Launcher::is_rex)
    else {
        return if bind.is_some() {
            Err(Error::new(Code::InvalidState, "Rex is not selected"))
        } else {
            Ok(None)
        };
    };
    let server = launcher
        .profile
        .server
        .as_deref()
        .ok_or_else(|| Error::new(Code::ConfigInvalid, "missing Rex endpoint"))?;
    let profile = rex::profile_key(&current, id, &launcher)?;
    if let Some((chosen, session)) = bind {
        if launcher.name.as_deref() != Some(chosen) {
            return Err(Error::new(Code::InvalidState, "selected profile changed"));
        }
        return Ok(Some(WorkerDestination {
            launcher: Some(profile),
            target: rex::explicit_destination(server, Some(session))?,
        }));
    }
    let saved = store
        .read(None, |c| c.worker_rex_destination(name))?
        .filter(|d| d.launcher.as_ref() == Some(&profile))
        .ok_or_else(|| Error::new(Code::InvalidState, "bind the selected Rex profile first"))?;
    rex::validate_worker_destination(server, &saved.target)?;
    Ok(None)
}
