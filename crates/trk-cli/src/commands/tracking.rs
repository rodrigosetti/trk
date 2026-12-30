//! Host adapter for tracking. Each call gets freshly resolved configuration and
//! isolated store options, never the browser writer's authority or clock.
use std::path::Path;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use trk_app::tracking::runtime::{Action, Projection};
use trk_app::tracking::{Caller, Change, Read, lifecycle::Change as Transition};
use trk_core::operation::Outcome;
use trk_core::{Code, Ctx, Error, Result, Store};
use uuid::Uuid;

use super::{issues, lifecycle, queries, repo};
use crate::env::Env;
use crate::render::Out;
use crate::server::tracking::Request;

pub(crate) fn execute(
    mut env: Env,
    caller: Caller,
    request: Request,
    standalone: bool,
) -> Result<Value> {
    if matches!(
        request,
        Request::Read(Read::Runtime(_))
            | Request::Write {
                change: Change::Runtime(_),
                ..
            }
    ) && caller.context.is_none()
    {
        return Err(trk_core::error::bad_args(
            "runtime operation requires caller context",
        ));
    }
    env.actor.clone_from(&caller.actor);
    env.caller = Some(caller);
    match request {
        Request::Read(Read::Runtime(query)) => Ok(serde_json::to_value(super::runtime::query(
            &env, *query, standalone,
        )?)?),
        Request::Write {
            key,
            change: Change::Runtime(action),
            dry_run,
        } => {
            if dry_run {
                return Err(trk_core::error::bad_args(
                    "use the corresponding preview operation",
                ));
            }
            dispatch(env, key, *action)
        }
        Request::Read(read) => {
            // Offline previews leave even SQLite sidecars unchanged. Never
            // take a filesystem snapshot in a process holding SQLite locks.
            let _snapshot;
            let store = if standalone && matches!(read, Read::Catalog { .. } | Read::Lifecycle(_)) {
                let (dir, store) = env.snapshot_store()?;
                _snapshot = dir;
                store
            } else if standalone
                && !matches!(
                    read,
                    Read::Queries(trk_app::tracking::queries::Read::Observe { .. })
                )
            {
                // A read-only SQLite handle can create WAL/SHM but cannot
                // clean them up on last close. Use normal installation
                // ownership for one-shot queries, without allowing writes.
                let store = env.store()?;
                store.conn().pragma_update(None, "query_only", true)?;
                store
            } else {
                Store::open_read_only(&env.loc.home.db, env.store_opts()?)?
            };
            match read {
                Read::Runtime(_) => unreachable!(),
                Read::Queries(q) => queries::read(&env, &store, q),
                Read::Issues(q) => issues::read(&env, &store, q),
                Read::Lifecycle(q) => lifecycle::read(&env, &store, q),
                Read::Catalog { checkout, action } => {
                    if checkout.is_some()
                        && matches!(
                            action,
                            trk_app::tracking::Catalog::Preview { issue: Some(_), .. }
                        )
                    {
                        return Err(trk_core::error::bad_args(
                            "--issue uses its stored repository; omit --repo",
                        ));
                    }
                    let selected = checkout
                        .as_ref()
                        .map(|repo| env.for_stored_checkout(repo))
                        .transpose()?
                        .flatten();
                    super::agents::inspect(selected.as_ref().unwrap_or(&env), &store, action)
                }
                Read::Repositories {} => store.read(None, |c| Ok(json!(c.repositories()?))),
            }
        }
        Request::Write {
            key,
            change,
            dry_run,
        } => {
            let resume = matches!(change, Change::ChatReply { .. } | Change::Resume { .. });
            let data = if matches!(change, Change::ChatReply { .. }) {
                crate::check::with_queue_lock(&env, || write(&env, key, change, dry_run))
            } else {
                write(&env, key, change, dry_run)
            }?;
            if standalone && !dry_run && resume && data["outcome"] == "queued" {
                crate::server::workers::schedule_resume(&env);
            }
            Ok(data)
        }
    }
}

fn apply(c: &Ctx<'_>, change: Change, admission: Option<crate::gates::Admission>) -> Result<Value> {
    match change {
        Change::Runtime(_) => unreachable!(),
        Change::Issues(change) => issues::apply(c, *change),
        Change::Lifecycle(change) => lifecycle::apply(c, change, admission),
        Change::Note { id, body, amends } => Ok(json!({"seq": c.note(&id, &body, amends)?})),
        Change::MoveRepository { old, new } => {
            let original = repo::missing_root(Path::new(&old))?;
            if original != Path::new(&old) {
                return Err(trk_core::error::bad_args(
                    "use the recorded primary checkout path",
                ));
            }
            new.require_available()?;
            Ok(json!(c.move_repository(&old, &new)?))
        }
        Change::ChatReply { id, message } => {
            let id = c.resolve_id(&id)?;
            let execution = c.reserve_execution(&id, trk_core::execution::Kind::Resume, None)?;
            let previous = c.latest_claim(&id)?.map(|claim| claim.id);
            let claim = c.request_chat_resume(&id, &message)?;
            execution.release(c)?;
            let Some(claim) = claim else {
                return Ok(
                    json!({"issue":id,"outcome":"queued","chat_reply":true,"delivered":false}),
                );
            };
            Ok(
                json!({"issue":id,"actor":claim.actor,"terminal":claim.terminal,
                "claim":claim.id,"resumed_from":previous,"message":message,
                "chat_reply":true,"delivered":false}),
            )
        }
        Change::Resume { .. } => Err(trk_core::error::bad_args("cannot preview a resume")),
    }
}

fn validate_run(c: &Ctx<'_>, actor: &str) -> Result<()> {
    if let Some(authority) = &c.opts.run_authority {
        let run = c.run_record(&authority.run_id)?;
        if run.actor != actor
            || authority
                .generation
                .is_some_and(|g| g != run.authority_generation)
        {
            return Err(
                Error::new(Code::NotPermitted, "stale or mismatched run authority")
                    .with_issue(run.issue_id),
            );
        }
    }
    Ok(())
}

fn binding(caller: &Caller, action: &Action) -> Result<(&'static str, [u8; 32])> {
    // Bind the complete request without recording launch notes, messages or
    // the caller's terminal coordinates in the journal.
    Ok((
        "runtime-v1",
        Sha256::digest(serde_json::to_vec(&(caller, action))?).into(),
    ))
}

fn dispatch(mut env: Env, key: Uuid, action: Action) -> Result<Value> {
    use crate::render::{Format, Renderer};
    let color = env
        .caller
        .as_ref()
        .and_then(|c| c.context.as_ref())
        .is_some_and(|c| c.color);
    let renderer = Renderer {
        format: Format::Pretty,
        color,
    };
    // A one-shot dry run must leave even the dispatch journal untouched.
    if matches!(
        action,
        Action::Check {
            dry_run: true,
            watch: None,
            ..
        }
    ) {
        return Ok(serde_json::to_value(super::runtime::action(
            &env,
            action,
            vec![],
            &renderer,
        )?)?);
    }
    let mut store = env.store()?;
    store.conn().pragma_update(None, "synchronous", "FULL")?;
    let caller = env.caller.as_mut().ok_or_else(|| {
        Error::new(
            Code::InvalidState,
            "runtime dispatch requires a service caller",
        )
    })?;
    if let Some(run) = &mut caller.authority
        && run.generation.is_none()
    {
        run.generation = Some(store.read(None, |c| {
            Ok(c.run_record(&run.run_id)?.authority_generation)
        })?);
        store.opts.run_authority = Some(run.clone());
    }
    let generation = caller.authority.as_ref().and_then(|a| a.generation);
    let binding = binding(caller, &action)?;
    let actor = env.actor()?;
    if matches!(
        action,
        Action::StartQueue { .. }
            | Action::StopQueue { .. }
            | Action::ReviveQueue {}
            | Action::Check { watch: Some(_), .. }
            | Action::StartWorkers { .. }
            | Action::StopWorkers { .. }
            | Action::Rebind { .. }
    ) {
        crate::check::lifecycle::human(&env)?;
    }
    // Printed plans can contain briefing text and configured environment
    // values. Deliver them once, but never persist them as API receipts.
    let private_plan = matches!(&action, Action::Launch(spec) if spec.print || spec.full);
    let terminal = crate::server::terminal::required(&action);
    // Plan against the dispatch connection before reserving. A file snapshot
    // would need to freeze concurrent writers. Replays still use their receipt.
    let prepared = super::runtime::preflight(&env, &store, &action);
    match store.reserve_dispatch(actor, key, &binding, |c| validate_run(c, actor), prepared)? {
        Outcome::Recorded(data) if !terminal => Ok(data),
        Outcome::Conflict => Err(Error::new(Code::InvalidState, "request ID was already used for a different operation")),
        Outcome::Recorded(_) | Outcome::Uncertain => Err(Error::new(Code::InvalidState, "dispatch outcome unknown")
            .with_hint("Inspect the issue, run history or automation status before taking further action; do not repeat delivery.")),
        Outcome::Dispatch(()) if terminal => Ok(json!({"executor":key,"generation":generation})),
        Outcome::Dispatch(()) => {
            let data = serde_json::to_value(super::runtime::action(&env, action, vec![], &renderer)?)?;
            if !private_plan {
                store.record_dispatch(key, &binding, &data)?;
            }
            Ok(data)
        }
    }
}

pub(crate) fn terminal(
    caller: Caller,
    action: Action,
    key: Uuid,
    completed: Vec<crate::check::CheckView>,
    renderer: &crate::render::Renderer,
) -> Result<Projection> {
    if !crate::server::terminal::required(&action) {
        return Err(trk_core::error::bad_args("not a terminal operation"));
    }
    let binding = binding(&caller, &action)?;
    let mut env = Env::installation(&crate::Global::default())?;
    env.actor.clone_from(&caller.actor);
    env.caller = Some(caller);
    let mut store = env.store()?;
    store.conn().pragma_update(None, "synchronous", "FULL")?;
    store.read(None, |c| validate_run(c, env.actor()?))?;
    // Compare-and-set before terminal I/O. Even two executors with identical
    // inputs cannot both consume a reservation. Never journal a harness plan.
    store.record_dispatch(key, &binding, &json!({"consumed":true}))?;
    drop(store);
    super::runtime::action(&env, action, completed, renderer)
}

fn write(env: &Env, key: Uuid, change: Change, dry_run: bool) -> Result<Value> {
    let actor = env.actor()?;
    let mut store = env.store()?;
    // Preparation can inspect Git or load policy outside the write lock. If
    // it now fails, still let a committed receipt win before reporting it.
    let prepared = match &change {
        Change::Issues(change) => {
            issues::select(env, &store, change).map(|selected| (None, selected))
        }
        Change::Lifecycle(change) => lifecycle::prepare(env, &store, change),
        _ => Ok((None, None)),
    };
    if let Ok((_, Some(selected))) = &prepared {
        store.opts = selected.store_opts()?;
    }
    let validate = |c: &Ctx<'_>| validate_run(c, actor);
    if dry_run {
        return store.write(actor, true, |c| {
            validate(c)?;
            apply(c, change, prepared?.0)
        });
    }
    store.conn().pragma_update(None, "synchronous", "FULL")?;
    let digest = Sha256::digest(serde_json::to_vec(&change)?);
    let binding = ("tracking-v1", &env.caller, &digest[..]);
    let mut closed = false;
    let result = store.operation(actor, key, &binding, validate, |c| {
        if let Change::Resume { .. } = change {
            // Only the first committer may contact a launcher.
            return Ok(Outcome::Dispatch(change));
        }
        closed = matches!(change, Change::Lifecycle(Transition::Close { .. }));
        Ok(Outcome::Recorded(apply(c, change, prepared?.0)?))
    })?;
    match result {
        Outcome::Recorded(data) => {
            if closed && let Some(id) = data["id"].as_str() {
                let _ = crate::run::mark_closed_issue(env, id);
            }
            Ok(data)
        }
        Outcome::Dispatch(Change::Resume {id, message, allow_pass_wake, start_if_gone, expect_wait_id}) => {
            let data = crate::run::resume(env, &id, &message, allow_pass_wake, start_if_gone, expect_wait_id.as_deref())?;
            store.record_dispatch(key, &binding, &data)?;
            Ok(data)
        }
        Outcome::Dispatch(_) => unreachable!("only resume dispatches"),
        Outcome::Uncertain => Err(Error::new(Code::InvalidState, "resume outcome unknown")
            .with_hint("Inspect `trk show ID --with notes,runs,claims` before taking further action; do not repeat delivery.")),
        Outcome::Conflict => Err(Error::new(Code::InvalidState, "request ID was already used for a different operation")),
    }
}

pub(super) fn resume(
    env: &Env,
    cmd: crate::Cmd,
    renderer: &crate::render::Renderer,
) -> Result<Out> {
    let crate::Cmd::Resume {
        id,
        message,
        message_option,
        chat_reply,
        allow_pass_wake,
        start_if_gone,
        expect_wait_id,
        full,
    } = cmd
    else {
        unreachable!()
    };
    let message = message
        .or(message_option)
        .ok_or_else(|| trk_core::error::bad_args("resume requires a message"))?;
    let receipt = super::receipt::Receipt { renderer, full };
    let change = if chat_reply {
        Change::ChatReply {
            id: id.clone(),
            message,
        }
    } else {
        Change::Resume {
            id: id.clone(),
            message,
            allow_pass_wake,
            start_if_gone,
            expect_wait_id,
        }
    };
    let data = crate::server::write(env, change, false)?;
    let (action, session) = if data["outcome"] == "queued" {
        (
            "Queued resume for",
            "waiting for worker capacity; no claim restored",
        )
    } else if chat_reply {
        ("Resumed", "original session from reported human chat reply")
    } else if data["outcome"] == "replacement_started" {
        ("Started replacement for", "new session")
    } else {
        ("Resumed", "original session")
    };
    let mut outcome = session.to_owned();
    if !chat_reply && let Some(terminal) = data["terminal"].as_str() {
        use std::fmt::Write as _;
        let _ = write!(outcome, " in {terminal}");
    }
    if data["briefing_delivery"] == "not_delivered" {
        outcome.push_str("; initial briefing was not delivered");
    }
    Ok(receipt.related(env, data, &id, action, &outcome))
}
