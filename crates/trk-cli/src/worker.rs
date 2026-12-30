//! Explicit ticks and independently opted-in supervised admissions.

use std::fmt::Write as _;

use serde_json::{Value, json};
use trk_core::config_v2::settings::{LauncherDriver, WorkerRexRouting};
use trk_core::dashboard::CheckSchedule;
use trk_core::error::{Code, Error, Result};
use trk_core::system::{hostname, process_started_before};
use trk_core::view::IssueView;
use trk_core::worker::{ReleaseBackoff, WorkerAttempt, WorkerSelection, WorkerStatus};

use crate::env::Env;
use crate::render::Out;
use crate::run::{self, RunArgs};
use crate::server::workers::{self, Health};

pub(crate) mod console;
mod scope;
use scope::Scope;
pub(crate) use scope::{Limits, original_slots};
use trk_core::worker_scope::split;

#[derive(Clone, Copy)]
pub(crate) struct Launch<'a> {
    pub name: &'a str,
    pub slots: usize,
    pub supervised: bool,
    pub rex_routing: WorkerRexRouting,
    pub rex_profile: Option<&'a (String, Option<String>)>,
}

fn uses_rex(env: &Env) -> bool {
    let launcher = &env.schema2.catalog.settings.launcher;
    launcher.use_profiles.iter().flatten().any(|name| {
        matches!(
            launcher.profiles.get(name).and_then(|p| p.driver),
            Some(LauncherDriver::Rex)
        )
    })
}

/// Explicit operations only. Supervised admission always uses its stored
/// identity and cannot be requested through the runtime API.
pub(crate) enum Operation {
    List,
    Tick {
        name: String,
        dry_run: bool,
    },
    Start {
        names: Vec<String>,
        query: Option<String>,
        slots: Option<std::num::NonZeroUsize>,
    },
    Stop {
        names: Vec<String>,
        all: bool,
    },
    Status {
        name: String,
    },
    Destination {
        name: String,
        rebind: bool,
    },
    Forget {
        name: String,
    },
}

pub(crate) fn command(
    env: &Env,
    repo: Option<&std::path::Path>,
    mut cmd: Operation,
) -> Result<Out> {
    use Operation::{Destination, Forget, List, Start, Status, Stop, Tick};
    let names = match &mut cmd {
        Start { names, .. } if names.is_empty() => {
            return Err(trk_core::error::bad_args(
                "name at least one worker to start",
            ));
        }
        Stop { names, all } if *all != names.is_empty() => {
            return Err(trk_core::error::bad_args(
                "specify either worker names or --all to stop workers",
            ));
        }
        List => &mut [][..],
        Start { names, .. } | Stop { names, .. } => names.as_mut_slice(),
        Tick { name, .. } | Status { name } | Destination { name, .. } | Forget { name } => {
            std::slice::from_mut(name)
        }
    };
    let mut scope = Scope::select(env, repo, names)?;
    match cmd {
        List => list(env, &scope),
        Tick { name, dry_run } => tick_inner(env, &scope, &name, dry_run, false),
        Start {
            names,
            query,
            slots,
        } => start(env, &mut scope, &names, query.as_deref(), slots),
        Stop { names, all } => stop(env, &scope, names, all),
        Status { name } => status(env, &scope, &scope.key(&name)),
        Destination { name, rebind } => destination(env, &mut scope, &name, rebind),
        Forget { name } => forget(env, &scope, &name),
    }
}

fn describe(
    env: &Env,
    c: &trk_core::Ctx<'_>,
    attempt: WorkerAttempt,
    probe: bool,
    schedule: Option<&CheckSchedule>,
) -> Result<Value> {
    let diagnostic = match attempt.phase.as_str() {
        "reserved" => {
            format!(
                "launch preparation reservation; slot retained. A real tick recovers it only after confirming its local owner exited. For unknown or remote ownership, inspect the preparing process on the recorded host before releasing `trk release {} -m 'preparation inspected'` (as the claimant or an authorized human)",
                attempt.issue,
            )
        }
        "launching" => {
            let status = match attempt.host.as_deref().zip(hostname()) {
                Some((recorded, local)) if recorded == local => {
                    if process_started_before(attempt.pid, &attempt.created_at) {
                        "launch in progress or ownership unconfirmed"
                    } else {
                        "launch ownership uncertain after interruption"
                    }
                }
                _ => "launch ownership uncertain on an unverified host",
            };
            format!(
                "{status}; slot retained. Inspect `trk sessions` and the launcher for {}; only after confirming no session started, release its claim with `trk release {} -m 'launch inspected'` (as the claimant or an authorized human)",
                attempt.issue, attempt.issue,
            )
        }
        _ if attempt.occupies_slot => "owned session occupies a slot".to_string(),
        _ => "waiting session remains owned without occupying a slot".to_string(),
    };
    let state = c.issue(&attempt.issue)?.state;
    let status = crate::run_status::inspect_with_probes(
        env,
        c,
        c.run_record(&attempt.run_id)?,
        probe,
        schedule,
    )?;
    let mut diagnostic = format!(
        "{diagnostic}; claim {}; terminal {}; harness {}{}",
        status.claim_authority,
        match status.terminal_presence {
            Some(true) => "present",
            Some(false) => "gone",
            None => "unknown",
        },
        match status.harness_ready {
            Some(true) => "verified ready",
            Some(false) => "not ready",
            None => "unverified",
        },
        status
            .recovery
            .as_ref()
            .map_or_else(String::new, |action| format!("; {action}")),
    );
    let failure = if state == trk_core::State::Waiting {
        c.resumption(&attempt.issue)?.and_then(|r| r.last_failure)
    } else {
        None
    };
    let mut value = serde_json::to_value(attempt)?;
    if let Some(failure) = failure {
        let _ = write!(diagnostic, "; continuation: {}", failure.message);
        if let Some(retry) = &failure.next_retry_at {
            let _ = write!(diagnostic, "; retry at {retry}");
        }
        value["resumption_failure"] = serde_json::to_value(failure)?;
    }
    value["diagnostic"] = json!(diagnostic);
    value["state"] = json!(state);
    value["diagnostics"] = serde_json::to_value(status)?;
    Ok(value)
}

fn tick_inner(
    env: &Env,
    scope: &Scope,
    local: &str,
    dry_run: bool,
    supervised: bool,
) -> Result<Out> {
    // Concurrent admissions share this lock through their final diagnostics;
    // retirement excludes them. Reload after waiting for a retiring invocation.
    let _control = if dry_run {
        None
    } else {
        Some(crate::check::lifecycle::worker_records(env, true)?)
    };
    let current = scope.load(env)?;
    let key = scope.key(local);
    let name = key.as_str();
    let worker = current.user.workers.get(local).ok_or_else(|| {
        Error::new(Code::NotFound, format!("no worker '{name}' in this scope")).with_hint(
            "define [workers.NAME] with query and positive slots in the selected config.toml",
        )
    })?;
    let slots = worker.slots.get();
    let actor = env.actor()?;
    let query = crate::query::resolve(&current, &worker.query, None, None, None, true)?;
    let (_snapshot, mut store) = if dry_run {
        let (snapshot, store) = env.snapshot_store()?;
        (Some(snapshot), store)
    } else {
        (None, env.store()?)
    };
    if !dry_run && !scope.unused() {
        // Only the reserved phase proves that no external launch was invoked.
        // The core rechecks phase and process ownership in the same transaction.
        let outstanding = store.read(Some(actor), |c| c.worker_attempts(name))?;
        store.write(actor, false, |c| {
            for attempt in &outstanding {
                if attempt.phase == "reserved" {
                    c.worker_cancel_reserved(&attempt.id)?;
                }
            }
            Ok(())
        })?;
    }
    let (occupied, available, issues, release_backoff) = store.read(Some(actor), |c| {
        let occupied = c.worker_occupied(name)?;
        let available = c.worker_available(name, slots)?;
        let limit = if scope.unused() {
            0
        } else if supervised {
            available.min(1)
        } else {
            available
        };
        let (issues, release_backoff) = select_issues(c, scope, &query, limit, supervised)?;
        Ok((occupied, available, issues, release_backoff))
    })?;
    let args = RunArgs::default();
    // The worker's defining scope authorizes the Rex profile and endpoint.
    // An issue's checkout can still select its launcher, but cannot redirect a
    // repository-routed worker to a different Rex profile or out of Rex.
    let rex_profile = if !dry_run
        && !issues.is_empty()
        && worker.rex_routing == WorkerRexRouting::Repository
        && uses_rex(&current)
    {
        crate::launcher::selected(&current.schema2, scope.cwd(env))?
            .filter(crate::launcher::Launcher::is_rex)
            .map(|launcher| {
                Ok::<_, Error>((
                    crate::rex::profile_key(&current, scope.id.as_deref(), &launcher)?,
                    launcher.profile.server,
                ))
            })
            .transpose()?
    } else {
        None
    };
    let mut results = Vec::with_capacity(issues.len());
    let mut first_error = None;
    let mut failure_message = None;
    for issue in issues {
        let id = &issue.id;
        if dry_run {
            results.push(json!({"issue": id, "status": "preview"}));
            continue;
        }
        match run::run_one(
            env,
            &store,
            &args,
            &issue,
            Some(Launch {
                name,
                slots,
                supervised,
                rex_routing: worker.rex_routing,
                rex_profile: rex_profile.as_ref(),
            }),
            Some(&query.query),
        ) {
            Ok(Out::Data(data) | Out::Text(_, data)) => {
                results.push(json!({"issue": id, "status": "started", "data": data}));
            }
            Ok(_) => unreachable!("run returns a session outcome"),
            Err(error) => {
                // Capacity and readiness can change after the ordered snapshot.
                // Do not replace a lost candidate or undo another launch.
                let skipped = matches!(
                    error.code(),
                    Code::Busy | Code::ClaimedByOther | Code::Blocked | Code::InvalidState
                );
                if !skipped {
                    first_error.get_or_insert(error.code());
                    if supervised {
                        failure_message = Some(format!("{id}: {}", error.message()));
                    }
                }
                results.push(json!({"issue": id, "status": if skipped { "skipped" } else { "failed" }, "error": error.to_json()}));
            }
        }
    }
    let (occupied_after, resumptions, attempts) = store.read(Some(actor), |c| {
        let attempts = c
            .worker_attempts(name)?
            .into_iter()
            .map(|attempt| describe(env, c, attempt, !dry_run, None))
            .collect::<Result<Vec<_>>>()?;
        Ok((
            c.worker_occupied(name)?,
            c.worker_resumptions(name)?,
            attempts,
        ))
    })?;
    let owned = attempts.len();
    let decision = tick_decision(
        &results,
        available,
        query.limit,
        dry_run,
        release_backoff.is_some(),
    );
    if !dry_run && !scope.unused() {
        record_dispatch(&mut store, actor, name, decision, &results)?;
    }
    let data = json!({
        "worker": name, "slots": slots, "occupied": occupied,
        "available": available, "occupied_after": occupied_after,
        "owned": owned, "resumptions": resumptions,
        "dry_run": dry_run, "attempts": attempts, "results": results,
        "query": worker.query, "decision": decision,
        "rex_routing": worker.rex_routing, "release_backoff": release_backoff,
    });
    if let Some(code) = first_error {
        return Err(Error::new(
            code,
            failure_message.unwrap_or_else(|| {
                "some worker launches failed; inspect retained ownership before retrying".into()
            }),
        )
        .with_detail("worker", name)
        .with_detail("tick", data.clone())
        .with_detail("results", data["results"].clone())
        .with_detail("attempts", data["attempts"].clone())
        .with_hint("inspect `trk worker status NAME`, `trk sessions` and the launcher before retrying an uncertain launch"));
    }
    let mut text = format!(
        "Worker {name}: {occupied_after}/{slots} slots occupied; {owned} owned; {available} available for new launches at selection; {decision}; query: {}{}",
        worker.query,
        if dry_run { " (preview)" } else { "" }
    );
    describe_resumptions(&mut text, &resumptions);
    describe_release_backoff(&mut text, release_backoff.as_ref());
    for result in &results {
        let _ = write!(
            text,
            "\n  {} {}",
            result["issue"].as_str().unwrap_or_default(),
            result["status"].as_str().unwrap_or_default()
        );
    }
    for attempt in data["attempts"].as_array().into_iter().flatten() {
        let _ = write!(
            text,
            "\n  {} [{}; {}]: {}",
            attempt["issue"].as_str().unwrap_or_default(),
            attempt["phase"].as_str().unwrap_or_default(),
            attempt["state"].as_str().unwrap_or_default(),
            attempt["diagnostic"].as_str().unwrap_or_default()
        );
    }
    Ok(Out::Text(text, data))
}

fn tick_decision(
    results: &[Value],
    available: usize,
    limit: Option<usize>,
    dry_run: bool,
    release_backoff: bool,
) -> &'static str {
    if results.iter().any(|result| result["status"] == "failed") {
        "failed"
    } else if !results.is_empty() && results.iter().all(|result| result["status"] == "skipped") {
        "skipped"
    } else if !results.is_empty() {
        if dry_run { "preview" } else { "dispatched" }
    } else if available == 0 {
        "full"
    } else if limit == Some(0) {
        "view_limit"
    } else if release_backoff {
        "release_backoff"
    } else {
        "no_match"
    }
}

fn record_dispatch(
    store: &mut trk_core::Store,
    actor: &str,
    name: &str,
    decision: &str,
    results: &[Value],
) -> Result<()> {
    let dispatch_results: Vec<_> = results
        .iter()
        .map(|result| {
            json!({
                "issue": result["issue"], "status": result["status"], "error": result["error"],
                "run_id": result["data"]["run_id"],
            })
        })
        .collect();
    store.write(actor, false, |c| {
        c.record_worker_dispatch(
            name,
            &json!({
                "at": jiff::Timestamp::now().to_string(),
                "decision": decision,
                "results": dispatch_results,
            }),
        )
    })
}

fn start(
    env: &Env,
    scope: &mut Scope,
    names: &[String],
    query: Option<&str>,
    slots: Option<std::num::NonZeroUsize>,
) -> Result<Out> {
    use std::io::Write;

    let actor = crate::check::lifecycle::human(env)?;
    if names.iter().any(|name| name.trim().is_empty())
        || (query.is_some() && names.len() != 1)
        || query.is_some() != slots.is_some()
    {
        return Err(trk_core::error::bad_args(
            "inline workers require exactly one nonblank name and both --query and --slots",
        ));
    }
    if query.is_some_and(|query| query.trim().is_empty()) {
        return Err(trk_core::error::bad_args("worker query must not be blank"));
    }
    let slot_value = slots
        .map(|slots| i64::try_from(slots.get()))
        .transpose()
        .map_err(|_| trk_core::error::bad_args("worker slots exceed TOML's integer range"))?;
    let _control = crate::check::lifecycle::control(env)?;
    // Reload under the lifecycle lock: another start may have defined this name
    // after this invocation loaded its environment.
    let current = scope.load(env)?;
    let directory = scope.checkout.as_ref().map_or_else(
        || env.config.path.clone(),
        |checkout| std::path::Path::new(&checkout.primary_root).join(crate::env::DIR_NAME),
    );
    let path = directory.join("config.toml");
    if scope.checkout.is_some() && path == env.config.path.join("config.toml") {
        return Err(trk_core::error::bad_args(
            "this checkout has no distinct worker manifest",
        ));
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && scope.checkout.is_some() => {
            "schema = 2\n".into()
        }
        Err(error) => return Err(error.into()),
    };
    let config: toml::Value = toml::from_str(&text)
        .map_err(|error| Error::new(Code::ConfigInvalid, error.to_string()))?;
    let mut definitions: std::collections::BTreeMap<String, trk_core::config::Worker> = config
        .get("workers")
        .cloned()
        .unwrap_or_else(|| toml::Value::Table(toml::Table::new()))
        .try_into()
        .map_err(|error: toml::de::Error| Error::new(Code::ConfigInvalid, error.to_string()))?;
    let mut proposed = None;
    if let (Some(query), Some(slots), Some(slot_value)) = (query, slots, slot_value) {
        let name = &names[0];
        if let Some(existing) = definitions.get(name) {
            if existing.query != query || existing.slots != slots {
                return Err(trk_core::error::bad_args(format!(
                    "worker '{name}' already has a different definition; edit its configuration explicitly"
                )));
            }
        } else {
            definitions.insert(
                name.clone(),
                trk_core::config::Worker {
                    query: query.into(),
                    slots,
                    rex_routing: WorkerRexRouting::default(),
                },
            );
            let mut document = text
                .parse::<toml_edit::DocumentMut>()
                .map_err(|error| Error::new(Code::ConfigInvalid, error.to_string()))?;
            if document.get("workers").is_none() {
                document["workers"] = toml_edit::Item::Table(toml_edit::Table::new());
            }
            let mut definition = toml_edit::InlineTable::new();
            definition.insert("query", query.into());
            definition.insert("slots", slot_value.into());
            document["workers"][name] = toml_edit::value(definition);
            let rendered = document.to_string();
            trk_core::config_v2::Manifest::parse(&path, &rendered)
                .map_err(|error| Error::new(Code::ConfigInvalid, error.to_string()))?;
            proposed = Some(rendered);
        }
    }
    let validation = trk_core::Store::open_read_only(&env.loc.home.db, env.store_opts()?)?;
    // Validate the whole request before publishing definitions or changing intent.
    for name in names {
        let worker = definitions.get(name).ok_or_else(|| {
            Error::new(Code::NotFound, format!("no worker '{name}' in this scope"))
        })?;
        let query = crate::query::resolve(&current, &worker.query, None, None, None, true)?;
        validation.read(Some(actor), |c| {
            c.list_in_repository(
                &query.query,
                query.sort.as_deref(),
                Some(0),
                scope.checkout.as_ref(),
            )
        })?;
    }
    drop(validation);
    let launcher = crate::launcher::selected(&current.schema2, scope.cwd(env))?;
    let (supervisor, listener) = workers::ensure(env)?;
    let mut store = env.store()?;
    scope.register(&mut store, actor)?;
    if let Some(launcher) = launcher.filter(crate::launcher::Launcher::is_rex) {
        for name in names
            .iter()
            .filter(|name| definitions[*name].rex_routing == WorkerRexRouting::Fixed)
        {
            crate::rex::bind_worker(
                &current,
                &mut store,
                actor,
                &scope.key(name),
                &launcher,
                false,
            )?;
        }
    }
    let names: Vec<_> = names.iter().map(|name| scope.key(name)).collect();
    if let Some(proposed) = proposed {
        std::fs::create_dir_all(&directory)?;
        let mut file = tempfile::NamedTempFile::new_in(&directory)?;
        if path.exists() {
            file.as_file()
                .set_permissions(std::fs::metadata(&path)?.permissions())?;
        }
        file.write_all(proposed.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(&path).map_err(|error| error.error)?;
        std::fs::File::open(&directory)?.sync_all()?;
    }
    let workers = store.write(actor, false, |c| {
        names
            .iter()
            .map(|name| c.set_worker_enabled(name, true))
            .collect::<Result<Vec<_>>>()
    })?;
    let mut text = format!("workers enabled: {}", names.join(", "));
    let mut data = json!({"workers": workers, "supervisor_pid": supervisor.pid});
    if listener.state(env)? != workers::ListenerState::Running {
        text.push_str("; they will resume on the next server start");
        data["supervisor_pid"] = serde_json::Value::Null;
        data["deferred"] = json!(true);
    }
    Ok(Out::Text(text, data))
}

fn stop(env: &Env, scope: &Scope, mut names: Vec<String>, all: bool) -> Result<Out> {
    let actor = crate::check::lifecycle::human(env)?;
    let _control = crate::check::lifecycle::control(env)?;
    let mut store = env.store()?;
    for name in &mut names {
        *name = scope.key(name);
    }
    let workers = store.write(actor, false, |c| {
        if all {
            names = c
                .worker_settings()?
                .into_iter()
                .filter(|worker| {
                    worker.enabled
                        && (scope.checkout.is_none()
                            || !scope.unused()
                                && split(&worker.name)
                                    .is_ok_and(|(id, _)| id == scope.id.as_deref()))
                })
                .map(|worker| worker.name)
                .collect();
        }
        names
            .iter()
            .map(|name| c.set_worker_enabled(name, false))
            .collect::<Result<Vec<_>>>()
    })?;
    Ok(Out::Text(
        format!(
            "workers disabled; existing sessions unchanged: {}",
            names.join(", ")
        ),
        json!({"workers": workers}),
    ))
}

/// Remove only retired intent/diagnostics, never sessions or historical attempts.
fn forget(env: &Env, scope: &Scope, local: &str) -> Result<Out> {
    let key = scope.key(local);
    let name = key.as_str();
    let actor = env.actor()?;
    let _control = crate::check::lifecycle::control(env)?;
    let _admissions = crate::check::lifecycle::worker_records(env, false)?;
    let mut store = env.store()?;
    let removed = store.forget_worker(actor, name, || {
        // Read configuration after both lifecycle and database synchronization.
        let current = scope.load(env)?;
        if current.user.workers.contains_key(local) {
            return Err(Error::new(
                Code::InvalidState,
                format!("worker '{name}' is still configured"),
            )
            .with_hint("cleanup requires a disabled, unconfigured worker with no retained ownership; remove its project definition explicitly first"));
        }
        Ok(())
    })?;
    let status = if removed { "forgotten" } else { "absent" };
    Ok(Out::Text(
        format!(
            "Worker {name}: {status}; intent, last failure and last dispatch removed; run history and resources retained."
        ),
        json!({
            "worker": name, "status": status, "removed": removed, "actor": actor,
            "metadata": ["intent", "last_failure", "last_dispatch"],
            "history_retained": true, "resources_retained": true,
        }),
    ))
}

/// Read-only selection uses the same ready query, view ordering and capacity as a tick.
fn select_issues(
    c: &trk_core::Ctx<'_>,
    scope: &Scope,
    query: &crate::query::Selection,
    capacity: usize,
    supervised: bool,
) -> Result<(Vec<IssueView>, Option<ReleaseBackoff>)> {
    // Parse and validate even when capacity or the saved view limit is zero.
    let limit = query.limit.unwrap_or(capacity).min(capacity);
    let sort = query.sort.as_deref();
    let checkout = scope.checkout.as_ref();
    if supervised {
        c.list_supervised_worker_issues(&query.query, sort, limit, checkout)
    } else {
        c.list_in_repository(&query.query, sort, Some(limit), checkout)
            .map(|issues| (issues, None))
    }
}

fn selection(
    env: &Env,
    c: &trk_core::Ctx<'_>,
    scope: &Scope,
    name: &str,
    available: usize,
) -> WorkerSelection {
    let Some(worker) = env.user.workers.get(name) else {
        return WorkerSelection {
            decision: "unconfigured".into(),
            issues: Vec::new(),
            error: None,
            release_backoff: None,
        };
    };
    let selected = (|| {
        let query = crate::query::resolve(env, &worker.query, None, None, None, true)?;
        let (issues, release_backoff) = select_issues(c, scope, &query, available, true)?;
        let decision = if available == 0 {
            "full"
        } else if query.limit == Some(0) {
            "view_limit"
        } else if issues.is_empty() {
            if release_backoff.is_some() {
                "release_backoff"
            } else {
                "no_match"
            }
        } else {
            "ready"
        };
        Ok::<_, Error>(WorkerSelection {
            decision: decision.into(),
            issues: issues.into_iter().map(|issue| issue.id).collect(),
            error: None,
            release_backoff,
        })
    })();
    selected.unwrap_or_else(|error| WorkerSelection {
        decision: "invalid_query".into(),
        issues: Vec::new(),
        error: Some(error.to_json()),
        release_backoff: None,
    })
}

fn states(
    configured: bool,
    setting: &trk_core::worker::WorkerSetting,
    coordinator: &Health,
) -> (&'static str, &'static str) {
    if !configured {
        return ("unconfigured", "unconfigured");
    }
    if !setting.enabled {
        return (
            if setting.set_at.is_some() {
                "paused"
            } else {
                "configured"
            },
            "disabled",
        );
    }
    let status = match coordinator {
        Health::Conflict => "conflict",
        Health::Down => "down",
        Health::Running(_) if retry_pending(setting) => "backoff",
        Health::Running(_) => "running",
    };
    ("enabled", status)
}

pub(crate) fn snapshot(
    env: &Env,
    c: &trk_core::Ctx<'_>,
    schedule: &CheckSchedule,
) -> Result<Vec<WorkerStatus>> {
    fleet(env, c, &Scope::default(), Some(schedule))
}

fn fleet(
    env: &Env,
    c: &trk_core::Ctx<'_>,
    scope: &Scope,
    schedule: Option<&CheckSchedule>,
) -> Result<Vec<WorkerStatus>> {
    let selected = scope
        .checkout
        .as_ref()
        .map(|_| scope.load(env))
        .transpose()?;
    let current = selected.as_ref().unwrap_or(env);
    let mut names: std::collections::BTreeSet<_> = current
        .user
        .workers
        .keys()
        .map(|local| scope.key(local))
        .collect();
    for name in c.worker_names()? {
        if scope.checkout.is_none() || (!scope.unused() && split(&name)?.0 == scope.id.as_deref()) {
            names.insert(name);
        }
    }
    let coordinator = workers::health(&env.loc.home.dir)?;
    // Resolve only scopes with retained ownership/intent, once each. An
    // unavailable checkout must not break the rest of the fleet.
    let mut owners = std::collections::BTreeMap::new();
    names.into_iter().map(|name| {
        let (owner, local) = if scope.unused() {
            (None, name.rsplit_once(':').map_or(name.as_str(), |(_, local)| local))
        } else {
            split(&name)?
        };
        let context = if let Some(id) = owner.filter(|_| scope.checkout.is_none()) {
            owners.entry(id.to_owned()).or_insert_with(|| {
                let stored = Scope::stored(c, id)?;
                let selected = stored.load(env)?;
                Ok::<_, Error>((stored, selected))
            }).as_ref().map(|(scope, selected)| (scope, selected))
        } else {
            Ok((scope, current))
        };
        let setting = c.worker_setting(&name)?;
        let worker = context.ok().and_then(|(_, selected)| selected.user.workers.get(local));
        let attempts = c.worker_attempts(&name)?.into_iter()
            .map(|attempt| describe(env, c, attempt, true, schedule)).collect::<Result<Vec<_>>>()?;
        let occupied = c.worker_occupied(&name)?;
        let resumptions = c.worker_resumptions(&name)?;
        let slots = worker.map(|worker| worker.slots.get());
        let available = c.worker_available(&name, slots.unwrap_or(0))?;
        let selection = match context {
            Ok((owner, selected)) => selection(selected, c, owner, local, available),
            Err(error) => WorkerSelection { decision: "unavailable".into(), issues: vec![], error: Some(error.to_json()), release_backoff: None },
        };
        let (intent, status) = states(worker.is_some(), &setting, &coordinator);
        let next_action = if attempts.iter().any(|attempt| attempt["phase"] != "started") {
            "Inspect retained attempt diagnostics and the launcher before releasing or retrying an uncertain launch.".into()
        } else if !resumptions.is_empty() && worker.is_none() {
            format!("Restore worker {name} in its defining scope to resume queued work.")
        } else if !resumptions.is_empty() && !matches!(coordinator, Health::Running(_)) {
            "Inspect `trk server status`; queued work needs the local coordinator before it can resume.".into()
        } else if !resumptions.is_empty() {
            "The local server resumes queued work as capacity returns, ahead of new launches even when the worker is paused.".into()
        } else if let Some(action) = attempts.iter()
            .find_map(|attempt| attempt["diagnostics"]["recovery"].as_str())
        {
            action.to_owned()
        } else if worker.is_none() {
            if !setting.enabled && attempts.is_empty() {
                format!("Retire unused diagnostics with `trk worker forget {name}`; history and resources are retained.")
            } else {
                format!("Restore [workers.{name}] or ask a human to `trk worker stop {name}`; waiting sessions retain ownership without occupying slots.")
            }
        } else if selection.error.is_some() {
            format!("Fix worker {name}'s query or saved view; inspect selection.error.")
        } else if status == "conflict" {
            workers::CONFLICT.into()
        } else if status == "down" {
            "No live worker coordinator. Inspect `trk server status`; start the local server to restore enabled admissions.".into()
        } else if status == "backoff" {
            "Inspect last_failure and the log; automatic admission retries at last_failure.next_retry_at.".into()
        } else if setting.last_dispatch.as_ref().is_some_and(|dispatch| dispatch["decision"] == "failed") {
            "Inspect last_dispatch results and launcher/configuration errors before the next tick; do not retry uncertain launches blindly.".into()
        } else if selection.decision == "full" {
            "No capacity for new launches. Check worker and installation limits; eligible resumptions take priority.".into()
        } else if selection.decision == "release_backoff" {
            "Wait for the release cooldown or explicitly run the issue once it is safe to continue.".into()
        } else if selection.decision == "no_match" {
            "No ready issues match the query; inspect `trk ready` or wait for matching work.".into()
        } else if selection.decision == "view_limit" {
            "The saved view limit is zero; raise it to select work.".into()
        } else if !setting.enabled {
            format!("Preview with `trk worker tick {name} --dry-run`; ask a human to `trk worker start {name}` for automatic admissions.")
        } else {
            "The local server will admit selected ready work; selection is a read-only snapshot, not a reservation.".into()
        };
        Ok(WorkerStatus {
            worker: name, configured: worker.is_some(),
            query: worker.map(|worker| worker.query.clone()), slots, occupied,
            owned: attempts.len(), resumptions, available,
            intent: intent.into(), status: status.into(), selection, attempts,
            supervisor: coordinator.identity().cloned(), log_path: env.loc.home.dir.join("queue.log"),
            next_action, setting,
        })
    }).collect()
}

fn describe_resumptions(text: &mut String, resumptions: &[String]) {
    if !resumptions.is_empty() {
        let _ = write!(text, "\n  queued resumptions: {}", resumptions.join(", "));
    }
}

fn describe_release_backoff(text: &mut String, backoff: Option<&ReleaseBackoff>) {
    if let Some(backoff) = backoff {
        let _ = write!(
            text,
            "\n  {}: worker agent released the issue; eligible for automatic retry at {}. To start it sooner when safe: `trk run {}`.",
            backoff.issue, backoff.retry_at, backoff.issue,
        );
    }
}

fn worker_text(worker: &WorkerStatus) -> String {
    let mut text = format!(
        "worker {}: {} / {}; {}/{} slots occupied; {} owned; {} available for new launches\n  query: {}\n  selection: {}",
        worker.worker,
        worker.intent,
        worker.status,
        worker.occupied,
        worker
            .slots
            .map_or_else(|| "?".into(), |slots| slots.to_string()),
        worker.owned,
        worker.available,
        worker.query.as_deref().unwrap_or("(not configured)"),
        worker.selection.decision,
    );
    if !worker.selection.issues.is_empty() {
        let _ = write!(
            text,
            "; would start: {}",
            worker.selection.issues.join(", ")
        );
    }
    if let Some(error) = &worker.selection.error {
        let _ = write!(text, "; {}", error["message"].as_str().unwrap_or("?"));
    }
    describe_resumptions(&mut text, &worker.resumptions);
    describe_release_backoff(&mut text, worker.selection.release_backoff.as_ref());
    let _ = write!(
        text,
        "\n  configured: {}; enabled: {}",
        worker.configured, worker.setting.enabled
    );
    for attempt in &worker.attempts {
        let _ = write!(
            text,
            "\n  {} [{}; {}]: {}",
            attempt["issue"].as_str().unwrap_or("?"),
            attempt["state"].as_str().unwrap_or("?"),
            attempt["phase"].as_str().unwrap_or("?"),
            attempt["diagnostic"].as_str().unwrap_or("?")
        );
    }
    if let Some(by) = &worker.setting.set_by {
        let _ = write!(
            text,
            "\n  intent set by: {by} ({})",
            worker.setting.set_at.as_deref().unwrap_or("?")
        );
    }
    if let Some(supervisor) = &worker.supervisor {
        let _ = write!(
            text,
            "\n  server coordinator: pid {} on {}",
            supervisor.pid, supervisor.host
        );
    } else {
        text.push_str("\n  server coordinator: none observed");
    }
    if let Some(dispatch) = &worker.setting.last_dispatch {
        let _ = write!(
            text,
            "\n  last dispatch: {} ({})",
            dispatch["decision"].as_str().unwrap_or("?"),
            dispatch["at"].as_str().unwrap_or("?")
        );
        for result in dispatch["results"].as_array().into_iter().flatten() {
            let _ = write!(
                text,
                "\n    {}: {}",
                result["issue"].as_str().unwrap_or("?"),
                result["status"].as_str().unwrap_or("?")
            );
            if let Some(message) = result["error"]["message"].as_str() {
                let _ = write!(text, ": {message}");
            }
        }
    } else {
        text.push_str("\n  last dispatch: none recorded");
    }
    if let Some(failure) = &worker.setting.last_failure {
        let _ = write!(
            text,
            "\n  last failure: {} ({})",
            failure.message, failure.at
        );
        if let Some(retry) = &failure.next_retry_at {
            let _ = write!(text, "\n  next retry: {retry}");
        }
    }
    let _ = write!(text, "\n  next: {}", worker.next_action);
    let _ = write!(text, "\n  log: {}", worker.log_path.display());
    text
}

fn queue_text(queue: &trk_core::dashboard::QueueState) -> Result<String> {
    let value = serde_json::to_value(queue)?;
    let mut text = format!(
        "waiting queue: {} (enabled: {}; gate checks are independent of worker slots)",
        value["status"].as_str().unwrap_or("?"),
        queue.setting.enabled
    );
    if let Some(failure) = &queue.last_failure {
        let _ = write!(
            text,
            "\n  queue last failure: {} ({})",
            failure.message, failure.at
        );
        if let Some(retry) = &failure.next_retry_at {
            let _ = write!(text, "\n  queue next retry: {retry}");
        }
    }
    Ok(text)
}

fn list(env: &Env, scope: &Scope) -> Result<Out> {
    let store = trk_core::Store::open_read_only(&env.loc.home.db, env.store_opts()?)?;
    let (workers, queue) = store.read(None, |c| {
        let queue = c.queue()?;
        Ok((fleet(env, c, scope, None)?, queue))
    })?;
    let mut text = if workers.is_empty() {
        "No workers configured or retained; define [workers.NAME] with query and slots.".into()
    } else {
        workers
            .iter()
            .map(worker_text)
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    let _ = write!(text, "\n\n{}", queue_text(&queue)?);
    Ok(Out::Text(text, json!({"workers": workers, "queue": queue})))
}

fn status(env: &Env, scope: &Scope, name: &str) -> Result<Out> {
    let store = trk_core::Store::open_read_only(&env.loc.home.db, env.store_opts()?)?;
    let (workers, queue) = store.read(None, |c| {
        let queue = c.queue()?;
        Ok((fleet(env, c, scope, None)?, queue))
    })?;
    let worker = workers
        .into_iter()
        .find(|worker| worker.worker == name)
        .ok_or_else(|| {
            Error::new(Code::NotFound, format!("no worker '{name}' in this scope")).with_hint(
                "inspect `trk worker list` or define [workers.NAME] in the selected config.toml",
            )
        })?;
    let text = format!("{}\n\n{}", worker_text(&worker), queue_text(&queue)?);
    let mut data = serde_json::to_value(&worker)?;
    data["queue"] = serde_json::to_value(queue)?;
    Ok(Out::Text(text, data))
}

fn destination_output(
    name: &str,
    mode: Option<WorkerRexRouting>,
    target: Option<&trk_core::rex::WorkerDestination>,
) -> Out {
    let text = match (mode, target) {
        (Some(WorkerRexRouting::Repository), _) => format!(
            "worker: {name}\nRex routing: repository (stored primary checkout folder, or trk-independent)"
        ),
        (_, Some(target)) => format!(
            "worker: {name}\nlauncher: {}\nRex destination session: {}\nendpoint: {}\nhost ID: {}\nserver instance ID: {}",
            target
                .launcher
                .as_deref()
                .unwrap_or("unknown; human rebind required"),
            target.target.session_id,
            target.target.endpoint,
            target.target.host_id,
            target.target.instance_id,
        ),
        (_, None) => format!(
            "worker: {name}\nRex destination: not bound\nAsk a human to `trk worker destination {name} --rebind` from a live Rex pane on the configured server."
        ),
    };
    Out::Text(
        text,
        json!({"worker": name, "rex_routing": mode, "destination": target}),
    )
}

fn destination(env: &Env, scope: &mut Scope, local: &str, rebind: bool) -> Result<Out> {
    if !rebind {
        let key = scope.key(local);
        let name = key.as_str();
        let store = trk_core::Store::open_read_only(&env.loc.home.db, env.store_opts()?)?;
        let mode = scope
            .load(env)?
            .user
            .workers
            .get(local)
            .map(|w| w.rex_routing);
        let target = store.read(None, |c| {
            let target = c.worker_rex_destination(name)?;
            if target.is_none()
                && mode.is_none()
                && !c.worker_names()?.iter().any(|worker| worker == name)
            {
                return Err(Error::new(
                    Code::NotFound,
                    format!("no worker '{name}' in this scope"),
                ));
            }
            Ok(target.filter(|_| mode != Some(WorkerRexRouting::Repository)))
        })?;
        return Ok(destination_output(name, mode, target.as_ref()));
    }

    let actor = crate::check::lifecycle::human(env)?;
    let _control = crate::check::lifecycle::control(env)?;
    let current = scope.load(env)?;
    let Some(worker) = current.user.workers.get(local) else {
        return Err(Error::new(
            Code::NotFound,
            format!("no worker '{local}' in this scope"),
        ));
    };
    if worker.rex_routing != WorkerRexRouting::Fixed {
        return Err(
            Error::new(Code::NotPermitted, "only fixed Rex routing can be rebound").with_hint(
                format!("set rex_routing = \"fixed\" in [workers.{local}] first"),
            ),
        );
    }
    let Some(launcher) = crate::launcher::selected(&current.schema2, scope.cwd(env))?
        .filter(crate::launcher::Launcher::is_rex)
    else {
        return Err(
            Error::new(Code::NotPermitted, "the selected launcher is not Rex")
                .with_hint("select the intended Rex profile in [launcher] use before rebinding"),
        );
    };
    let mut store = env.store()?;
    scope.register(&mut store, actor)?;
    let name = scope.key(local);
    let target = crate::rex::bind_worker(&current, &mut store, actor, &name, &launcher, true)?;
    Ok(destination_output(
        &name,
        Some(WorkerRexRouting::Fixed),
        Some(&target),
    ))
}

/// One automatic admission, separately serialized from waiting conditions.
pub(crate) fn admit(env: &Env, name: &str) -> Result<Out> {
    let actor = crate::check::lifecycle::human(env)?;
    let _fence = crate::check::lifecycle::migration_fence(&env.loc.home.dir)?
        .ok_or_else(|| Error::new(Code::Busy, workers::CONFLICT))?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(env.loc.home.dir.join("worker-dispatch.lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            return Ok(Out::Silent(json!({"busy": true})));
        }
        Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
    }
    let setting = env.store()?.read(None, |c| c.worker_setting(name))?;
    if !setting.enabled || retry_pending(&setting) {
        return Ok(Out::Silent(json!({"skipped": true})));
    }
    let result = (|| {
        let (owner, local) = split(name)?;
        let scope = match owner {
            Some(id) => env.store()?.read(None, |c| Scope::stored(c, id))?,
            None => Scope::default(),
        };
        tick_inner(env, &scope, local, false, true)
    })();
    match &result {
        Ok(_) => env
            .store()?
            .write(env.actor()?, false, |c| c.clear_worker_retry(name))?,
        Err(error) => record_failure(env, actor, name, None, error.message(), None, None)?,
    }
    result
}

pub(crate) fn retry_pending(setting: &trk_core::worker::WorkerSetting) -> bool {
    setting
        .last_failure
        .as_ref()
        .and_then(|failure| failure.next_retry_at.as_deref())
        .and_then(|at| at.parse::<jiff::Timestamp>().ok())
        .is_some_and(|at| at > jiff::Timestamp::now())
}

pub(crate) fn record_failure(
    env: &Env,
    actor: &str,
    name: &str,
    resumption: Option<&(String, i64)>,
    message: impl Into<String>,
    exit: Option<i32>,
    signal: Option<i32>,
) -> Result<()> {
    let mut store = env.store()?;
    let message = message.into();
    let reporter = if resumption.is_some() {
        trk_core::wake::QUEUE_WAKE_ACTOR
    } else {
        actor
    };
    store.write(reporter, false, |c| {
        let previous = if let Some((issue, seq)) = resumption {
            // A failed child may already have consumed or superseded the wait.
            let Some(request) = c.resumption(issue)?.filter(|r| r.seq == *seq && r.worker == name) else {
                return Ok(());
            };
            request.last_failure
        } else {
            let setting = c.worker_setting(name)?;
            if !setting.enabled {
                return Ok(());
            }
            setting.last_failure
        };
        let now = c.now;
        let consecutive_failures = previous
            .as_ref()
            .filter(|failure| {
                failure
                    .at
                    .parse::<jiff::Timestamp>()
                    .is_ok_and(|at| now - at < jiff::SignedDuration::from_secs(300))
            })
            .map_or(1, |failure| failure.consecutive_failures.saturating_add(1));
        let seconds = retry_seconds(consecutive_failures);
        let retry = now + jiff::SignedDuration::from_secs(seconds);
        let failure = trk_core::queue::QueueFailure {
            at: now.to_string(),
            message,
            exit,
            signal,
            consecutive_failures,
            next_retry_at: Some(retry.to_string()),
        };
        if let Some((issue, seq)) = resumption {
            c.event(Some(issue), "note", json!({
                "body": format!("Worker {name} could not start the queued continuation: {}. Next retry at {retry}.", failure.message),
                "worker_resume_failure": {"request_seq":seq, "failure":failure}
            }))?;
            Ok(())
        } else {
            c.record_worker_failure(name, &failure)
        }
    })
}

fn retry_seconds(consecutive_failures: u32) -> i64 {
    (10 * (1_i64 << consecutive_failures.saturating_sub(1).min(5))).min(300)
}

#[cfg(test)]
mod tests {
    #[test]
    fn worker_retry_delay_doubles_and_caps() {
        for (failures, seconds) in [
            (1, 10),
            (2, 20),
            (3, 40),
            (4, 80),
            (5, 160),
            (6, 300),
            (u32::MAX, 300),
        ] {
            assert_eq!(super::retry_seconds(failures), seconds);
        }
    }
}
