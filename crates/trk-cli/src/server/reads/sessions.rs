//! Terminal controls use a recorded run, never a name from HTTP.
use super::{
    Access, Arc, Code, Env, Error, Extension, Failure, HeaderMap, Json, Outcome, Path, Principal,
    Response, Result, Router, Serialize, Service, Session, State, StatusCode, Store, encode, get,
    human, json, request_id,
};
use crate::{gates as discovery, launcher, render::Out, run, run_status};
use axum::extract::Request;
use axum::middleware::{Next, from_fn};
use axum::routing::post;
use serde_json::{Value, json};
use trk_app::launch::Preview as RunPreview;
use trk_app::sessions::{Action, Pass, Wait, can_wait};
use trk_core::config_v2::gates::GateOnPass;

pub(super) fn router() -> Router<Service> {
    Router::new()
        .route("/api/v1/sessions", get(index))
        .route("/api/v1/issues/{id}/runs", get(history))
        .route("/api/v1/issues/{id}/gates", get(gates))
        .route("/api/v1/run-preview", post(preview))
        .route("/api/v1/session-actions", post(action))
        .route_layer(from_fn(operator_access))
}

// The outer guard enforces origin, credential validity and socket-only
// unauthenticated reads. Do not probe launchers on behalf of a reader.
async fn operator_access(
    Extension(Access(session)): Extension<Access>,
    request: Request,
    next: Next,
) -> Result<Response, Failure> {
    if session.is_some_and(|s| matches!(s.principal, Principal::Reader)) {
        return Err(Failure(StatusCode::FORBIDDEN, "not_permitted"));
    }
    Ok(next.run(request).await)
}

async fn index(State(service): State<Service>) -> Result<Response, Failure> {
    service
        .call(|r| {
            let env = r.snapshot_env()?;
            Ok(json(encode(&run::session_rows(&env, &r.store)?)?))
        })
        .await
}

async fn history(
    State(service): State<Service>,
    Path(id): Path<String>,
    Extension(Access(session)): Extension<Access>,
) -> Result<Response, Failure> {
    service
        .call(move |r| {
            let env = r.snapshot_env()?;
            r.store.read(None, |c| {
                #[derive(Serialize)]
                struct History {
                    runs: Vec<run_status::RunStatus>,
                    current: Option<Value>,
                    can_wait: bool,
                }
                let issue = c.issue(&c.resolve_id(&id)?)?;
                let claim = c.session_claim(&id)?;
                let may_wait = session.as_ref().is_some_and(|s| {
                    can_wait(
                        &s.principal,
                        &id,
                        issue.state,
                        claim.as_ref().filter(|x| x.released_at.is_none()),
                    )
                });
                let runs = run_status::inspect_history(
                    &env,
                    c,
                    c.run_history(&id)?,
                    issue.state,
                    claim.as_ref(),
                    false,
                )?;
                let current = runs
                    .iter()
                    .find(|status| {
                        (status.claim_authority == "claimed" || status.waiting.is_some())
                            && matches!(status.record.phase.as_str(), "started" | "waiting")
                    })
                    .map(|status| {
                        let wait_id = status
                            .waiting
                            .as_ref()
                            .and_then(|w| w.accepted.as_ref())
                            .map(|w| &w.wait_id);
                        json!({
                            "run_id": status.record.id,
                            "generation": status.record.authority_generation,
                            "wait_id": wait_id,
                        })
                    });
                Ok(json(encode(&History {
                    runs,
                    current,
                    can_wait: may_wait,
                })?))
            })
        })
        .await
}

async fn gates(
    State(service): State<Service>,
    Path(id): Path<String>,
) -> Result<Response, Failure> {
    service
        .call(move |r| {
            let gates = discovery::for_issue_from_store(&r.env.reload()?, &id, &r.store)?;
            Ok(json(encode(&gates)?))
        })
        .await
}

async fn preview(
    State(service): State<Service>,
    Extension(session): Extension<Arc<Session>>,
    Json(request): Json<RunPreview>,
) -> Result<Json<Value>, Failure> {
    let (session, preview) = service
        .prepare(move || {
            let result = launch_source(&session)
                .and_then(|(env, store)| run::browser_preview(&env, &store, &request));
            (session, result)
        })
        .await?;
    service
        .call(move |_| {
            human(&session)?;
            preview.map(Json)
        })
        .await
}

fn launch_source(session: &Session) -> Result<(Env, Store)> {
    let actor = human(session)?;
    let mut env = Env::installation(&crate::Global::default())?;
    env.actor = Some(actor.to_owned());
    let store = Store::open_read_only(&env.loc.home.db, env.installation_opts()?)?;
    Ok((env, store))
}

fn prepare_gate(
    op: &Action,
    session: &Session,
) -> Result<(discovery::Admission, trk_core::StoreOpts)> {
    let Action::Wait(
        wait @ Wait {
            gate: Some(gate), ..
        },
    ) = op
    else {
        unreachable!("only named waits require admission")
    };
    let principal = &session.principal;
    let actor = op.actor(principal)?;
    let mut env = Env::installation(&crate::Global::default())?;
    env.actor = Some(actor.to_owned());
    let store = Store::open_read_only(&env.loc.home.db, env.installation_opts()?)?;
    store.read(None, |c| {
        if !session.active() {
            return Err(Error::new(Code::NotPermitted, "session ended"));
        }
        principal.validate(c)?;
        let issue = c.issue(&c.resolve_id(&wait.issue)?)?;
        if !can_wait(
            principal,
            &wait.issue,
            issue.state,
            c.active_claim(&wait.issue)?.as_ref(),
        ) {
            return Err(Error::new(Code::NotPermitted, "not the claimant"));
        }
        Ok(())
    })?;
    let params = discovery::Parameters {
        inputs: wait
            .params
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        script: None,
    };
    let pass = wait.on_pass.as_ref().map(|p| match p {
        Pass::Wake => GateOnPass::Wake,
        Pass::Close => GateOnPass::Close,
    });
    let (gate, selected) = discovery::accept(
        &env,
        &store,
        &wait.issue,
        gate,
        params,
        pass,
        wait.every.as_deref(),
    )?;
    let opts = match selected {
        Some(selected) => selected.installation_opts()?,
        None => store.opts,
    };
    Ok((gate, opts))
}

async fn action(
    State(service): State<Service>,
    Extension(session): Extension<Arc<Session>>,
    headers: HeaderMap,
    Json(op): Json<Action>,
) -> Result<Json<Value>, Failure> {
    let id = request_id(&headers)?;
    // Only read-only preparation runs outside the reader. Keep reservation,
    // dispatch and recording in one job, including on client disconnect.
    let (op, session, prepared, launch) = match op {
        Action::Launch(request) => {
            service
                .prepare(move || {
                    let launch = launch_source(&session)
                        .and_then(|(env, store)| run::browser_launch(&env, &store, &request));
                    (Action::Launch(request), session, None, Some(launch))
                })
                .await?
        }
        Action::Wait(wait) if wait.gate.is_some() => {
            service
                .prepare(move || {
                    let op = Action::Wait(wait);
                    let admission = prepare_gate(&op, &session);
                    (op, session, Some(admission), None)
                })
                .await?
        }
        _ => (op, session, None, None),
    };
    service
        .call(move |r| {
            let principal = &session.principal;
            let actor = op.actor(principal)?;
            if !session.active() {
                return Err(Error::new(Code::NotPermitted, "session ended"));
            }
            let local = r.local;
            let (writer, base) = r.writer()?;
            let mut env = base.reload()?;
            env.actor = Some(actor.to_owned());
            // Reauthorize and check the submitted revision and prepared origin
            // under the write lock. A committed receipt still wins on replay.
            let (admission, opts) = match prepared {
                Some(Ok((gate, opts))) => (Some(gate.recheck(&env)), opts),
                Some(Err(error)) => (Some(Err(error)), env.installation_opts()?),
                None => (None, env.installation_opts()?),
            };
            let prior = std::mem::replace(&mut writer.opts, opts);
            let result = op.reserve(
                writer,
                principal,
                id,
                || session.active(),
                |c, reason| {
                    let gate = admission.ok_or_else(|| {
                        Error::new(Code::Internal, "named wait has no admission")
                    })??;
                    gate.write(c, reason)
                },
            );
            writer.opts = prior;
            let result = result?;
            let unknown = || Failure(StatusCode::CONFLICT, "outcome_unknown");
            Ok(match result {
                Outcome::Recorded(data) => Ok(Json(data)),
                Outcome::Conflict => Err(Failure(StatusCode::CONFLICT, "request_id_conflict")),
                Outcome::Uncertain => Err(unknown()),
                Outcome::Dispatch(()) => {
                    human(&session)?;
                    let dispatched = match (&op, launch) {
                        (Action::Launch(request), Some(prepared)) => {
                            prepared.and_then(|launch| launch.dispatch(&env, writer, request))
                        }
                        _ => dispatch(&env, writer, &op),
                    };
                    let data = match dispatched {
                        Ok(data) => data,
                        Err(Error::Coded(e))
                            if e.detail
                                .get("launch_outcome")
                                .is_some_and(|s| s == "unconfirmed") =>
                        {
                            return Ok(Err(unknown()));
                        }
                        Err(e) if e.code() == Code::Internal => return Ok(Err(unknown())),
                        Err(e) => return Err(e),
                    };
                    writer.record_dispatch(id, &op.binding(principal), &data)?;
                    // The authorization and receipt are durable. A failed start
                    // must not invite the operator to repeat the resume.
                    if !local
                        && matches!(op, Action::Resume { .. })
                        && data["outcome"] == "queued"
                        && !super::start_local(&env).unwrap_or(false)
                    {
                        eprintln!("trk: continuation saved; local server unavailable");
                    }
                    Ok(Json(data))
                }
            })
        })
        .await?
}

fn dispatch(env: &Env, store: &Store, op: &Action) -> Result<Value> {
    match op {
        Action::Wait(_) => unreachable!("database operation"),
        Action::Launch(_) => unreachable!("launch requires preparation"),
        Action::Resume {
            issue,
            run_id,
            wait_id,
            message,
            allow_pass_wake,
            ..
        } => {
            // resume checks this immutable wait again under the queue lock,
            // fences restoration by claim + revision and compensates a failed send.
            let receipt = run::resume(env, issue, message, *allow_pass_wake, false, Some(wait_id))?;
            Ok(json!({
                "run_id": run_id, "delivered": receipt["delivered"], "outcome": receipt["outcome"]
            }))
        }
        Action::Send {
            issue,
            run_id,
            message,
            ..
        } => {
            let unavailable = || Error::new(Code::InvalidState, "no local terminal route");
            let (claim, route) = store.read(None, |c| {
                let claim = op.target(c)?;
                let record = c.run_record(run_id)?;
                let route = launcher::for_run(env, c, &record)?.ok_or_else(unavailable)?;
                Ok((claim, route))
            })?;
            if claim.host.is_none()
                || claim.host.as_deref() != trk_core::system::hostname()
                || claim.terminal.as_deref().is_none_or(str::is_empty)
            {
                return Err(unavailable());
            }
            if let Out::Silent(_) = run::send_to(env, issue, claim, &route, message)? {
                return Err(unavailable());
            }
            Ok(json!({"run_id":run_id,"delivered":true}))
        }
    }
}
