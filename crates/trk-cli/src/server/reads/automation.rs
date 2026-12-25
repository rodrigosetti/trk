//! Read-only automation projections and explicitly confirmed lifecycle changes.
use std::io::{Read as _, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;

use axum::routing::post;
use serde_json::{Value, json};
use trk_core::Ctx;
use trk_core::dashboard::{CheckPhase, CheckSchedule, QueueState};
use trk_core::scheduler::Admission;
use trk_core::waits::{GateEvidence, WaitPayload};

use super::{
    Access, Arc, Code, Dashboard, Deserialize, Env, Error, Extension, Failure, HeaderMap, Json,
    Outcome, Principal, Query, Response, Result, Router, Serialize, Service, Session, State,
    StatusCode, encode, get, human, json, request_id,
};
use crate::check::lifecycle;
use crate::worker::console as workers;

pub(super) fn router() -> Router<Service> {
    Router::new()
        .route("/api/v1/scheduler", get(scheduler))
        .route("/api/v1/automation", get(index))
        .route("/api/v1/automation/log", get(log))
        .route("/api/v1/automation/actions", post(action))
}

pub(super) fn hide_log_paths(dash: &mut Dashboard) {
    if let Some(failure) = &mut dash.queue.last_failure
        && let Some((message, _)) = failure.message.split_once("; see ")
        && failure.message.ends_with("/queue.log")
    {
        failure.message = message.to_string();
    }
    for worker in &mut dash.workers {
        worker.log_path.clear();
    }
}

#[derive(Serialize)]
struct Schedule {
    issue: String,
    title: String,
    wait_id: String,
    gate: String,
    phase: Option<CheckPhase>,
    admission: Admission,
    position: Option<usize>,
    next_run_at: Option<String>,
    eta_at: Option<String>,
    started_at: Option<String>,
    interval_seconds: i64,
    timeout_ms: u64,
}

fn schedule(c: &Ctx, mut schedule: CheckSchedule) -> Result<Vec<Schedule>> {
    let mut rows = Vec::new();
    for issue in c.check_queue(true)? {
        let wait = schedule
            .waiting
            .remove(&issue.id)
            .ok_or_else(|| Error::new(Code::Internal, "queued issue missing from schedule"))?;
        let accepted = wait
            .accepted
            .ok_or_else(|| Error::new(Code::Internal, "queued issue has no accepted wait"))?;
        let WaitPayload::Gated { gate } = accepted.payload else {
            continue;
        };
        rows.push(Schedule {
            issue: issue.id,
            title: issue.title,
            wait_id: accepted.wait_id,
            gate: gate.gate,
            phase: wait.phase,
            admission: wait
                .admission
                .ok_or_else(|| Error::new(Code::Internal, "scheduled gate has no admission"))?,
            position: wait.queue_position,
            next_run_at: wait.next_check_at,
            started_at: wait.started_at,
            eta_at: wait.eta_at,
            interval_seconds: gate.schedule.interval_seconds,
            timeout_ms: gate.schedule.timeout_ms,
        });
    }
    rows.sort_by_key(|row| match row.phase {
        Some(CheckPhase::Running) => (0, None),
        Some(CheckPhase::Scheduled) => (
            2,
            row.next_run_at
                .as_deref()
                .and_then(trk_core::model::parse_ts),
        ),
        _ => (1, None),
    });
    Ok(rows)
}

#[derive(Serialize)]
struct GateAttempt {
    issue: String,
    gate: String,
    wait_id: String,
    attempt_id: String,
    started_at: String,
    result: Option<Observation>,
}

#[derive(Serialize)]
struct Observation {
    result_id: String,
    finished_at: String,
    evidence: GateEvidence,
    disposition: Option<Value>,
    wake: Option<Value>,
}

// Include unfinished reservations, not just successful checks. Never send the
// accepted handler, arguments, scripts, or broker context to this surface.
fn attempts(c: &Ctx) -> Result<Vec<GateAttempt>> {
    let mut stmt = c.conn.prepare(
        "SELECT e.issue_id, json_extract(w.snapshot,'$.gate'), w.wait_id,
                json_extract(e.payload,'$.gate_attempt.attempt_id'),
                json_extract(e.payload,'$.gate_attempt.started_at'), r.result_id
         FROM event e JOIN accepted_wait w ON w.wait_id=json_extract(e.payload,'$.gate_attempt.wait_id')
         LEFT JOIN gate_result r ON r.attempt_id=json_extract(e.payload,'$.gate_attempt.attempt_id')
         WHERE e.op='note' ORDER BY e.seq DESC LIMIT 20")?;
    let mut rows = stmt.query([])?;
    let mut attempts = Vec::new();
    while let Some(row) = rows.next()? {
        let result = row
            .get::<_, Option<String>>(5)?
            .map(|id| c.gate_result(&id))
            .transpose()?;
        attempts.push(GateAttempt {
            issue: row.get(0)?,
            gate: row.get(1)?,
            wait_id: row.get(2)?,
            attempt_id: row.get(3)?,
            started_at: row.get(4)?,
            result: result.map(|r| Observation {
                result_id: r.result_id,
                finished_at: r.finished_at,
                evidence: r.evidence,
                disposition: r.disposition,
                wake: r.wake,
            }),
        });
    }
    Ok(attempts)
}

#[derive(Serialize)]
struct Automation {
    queue: QueueState,
    revision: String,
    pause: String,
    no_gc: bool,
    schedule: Vec<Schedule>,
    attempts: Vec<GateAttempt>,
    workers: Vec<workers::Worker>,
}

fn queue_revision(env: &Env, c: &Ctx, queue: &QueueState) -> Result<String> {
    let supervisor = queue
        .supervisor
        .as_ref()
        .map(|s| (s.pid, &s.host, &s.started_at));
    let runner = queue
        .runner
        .as_ref()
        .map(|r| (r.pid, &r.host, &r.started_at, &r.running));
    workers::revision(
        Some(env),
        &(
            workers::change(c, None)?,
            &queue.setting,
            c.queue_watch_options()?,
            supervisor,
            runner,
        ),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoOptions {}

async fn scheduler(
    State(service): State<Service>,
    Query(_): Query<NoOptions>,
) -> Result<Response, Failure> {
    service
        .call(|reader| {
            reader.snapshot_env()?;
            reader
                .store
                .read(None, |c| Ok(json(encode(&c.check_schedule()?.scheduler)?)))
        })
        .await
}

async fn index(
    State(service): State<Service>,
    Extension(Access(session)): Extension<Access>,
    Query(_): Query<NoOptions>,
) -> Result<Response, Failure> {
    service
        .call(move |reader| {
            operator(session.as_deref())?;
            let env = reader.env.reload()?;
            let opts = env.installation_opts()?;
            reader.store.read(None, |c| {
                let c = &Ctx {
                    opts: &opts,
                    actor: None,
                    ..*c
                };
                let checks = c.check_schedule()?;
                let mut queue = c.queue_from_schedule(&checks)?;
                if let Some(failure) = &mut queue.last_failure {
                    failure.message = redact_log(&env, &failure.message);
                }
                let (pause, no_gc) = c.queue_watch_options()?;
                Ok(json(encode(&Automation {
                    revision: queue_revision(&env, c, &queue)?,
                    pause,
                    no_gc: no_gc || !env.user.check.gc,
                    schedule: schedule(c, checks)?,
                    attempts: attempts(c)?,
                    workers: workers::inventory(&env, c)?,
                    queue,
                })?))
            })
        })
        .await
}

fn operator(session: Option<&Session>) -> Result<&str> {
    human(session.ok_or_else(|| Error::new(Code::NotPermitted, "pair as a human"))?)
}

fn redact_log(env: &Env, text: &str) -> String {
    text.replace(
        &env.loc.home.dir.join("queue.log").to_string_lossy()[..],
        "[supervisor log]",
    )
}
fn tail(env: &Env) -> Result<String> {
    const LIMIT: u64 = 32 * 1024;
    let mut file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(env.loc.home.dir.join("queue.log"))
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(e.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(Error::new(Code::NotPermitted, "not a log file"));
    }
    file.seek(SeekFrom::Start(metadata.len().saturating_sub(LIMIT)))?;
    let mut bytes = Vec::new();
    file.take(LIMIT).read_to_end(&mut bytes)?;
    Ok(redact_log(env, &String::from_utf8_lossy(&bytes)))
}

async fn log(
    State(service): State<Service>,
    Extension(Access(session)): Extension<Access>,
    Query(_): Query<NoOptions>,
) -> Result<Json<Value>, Failure> {
    service
        .call(move |reader| {
            operator(session.as_deref())?;
            Ok(Json(json!({"text":tail(&reader.env)?})))
        })
        .await
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Control {
    StartQueue {},
    StopQueue {
        #[serde(default)]
        force: bool,
    },
    StartWorker {
        worker: String,
    },
    PauseWorker {
        worker: String,
    },
    BindWorker {
        worker: String,
        profile: String,
        session_id: String,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Action {
    confirmed: bool,
    revision: String,
    control: Control,
}

impl Action {
    fn validate(&self, env: &Env, c: &Ctx) -> Result<()> {
        match &self.control {
            Control::StartQueue {} | Control::StopQueue { .. } => {
                if self.revision != queue_revision(env, c, &c.queue()?)? {
                    return Err(Error::new(Code::StaleIssue, "review queue again"));
                }
            }
            Control::StartWorker { worker }
            | Control::PauseWorker { worker }
            | Control::BindWorker { worker, .. } => {
                workers::reviewed(env, c, worker, &self.revision)?;
                if matches!(self.control, Control::BindWorker { .. })
                    && c.worker_setting(worker)?.enabled
                {
                    return Err(Error::new(Code::InvalidState, "pause before rebinding"));
                }
            }
        }
        Ok(())
    }
}

async fn action(
    State(service): State<Service>,
    Extension(session): Extension<Arc<Session>>,
    headers: HeaderMap,
    Json(op): Json<Action>,
) -> Result<Json<Value>, Failure> {
    let id = request_id(&headers)?;
    service.call(move |reader| {
        let actor = human(&session)?;
        if !op.confirmed { return Err(Error::new(Code::BadArgs, "confirmation required")); }
        let local = reader.local;
        let (store, base) = reader.writer()?;
        let _lock = lifecycle::try_control(&base.loc.home.dir)?.ok_or_else(|| Error::new(Code::Busy, "another control is pending"))?;
        let mut env = base.reload()?;
        if !matches!(Principal::paired(env.user.user.email.as_deref()), Principal::Human { actor: current } if current == actor) {
            return Err(Error::new(Code::NotPermitted, "configured operator changed"));
        }
        env.actor = Some(actor.to_owned());
        let opts = env.installation_opts()?;
        let binding = ("automation", actor, &op);
        // No launcher RPC inside a SQLite write transaction. A stale review
        // (including replay after dispatch) must not probe a new destination.
        let prepared = (|| {
            store.read(None, |c| op.validate(&env, &Ctx { opts: &opts, actor: None, ..*c }))?;
            match &op.control {
                Control::StartWorker { worker } => {
                    if local {
                        crate::server::workers::require(&env.loc.home.dir)?;
                    } else if lifecycle::legacy_active(&env.loc.home.dir)? {
                        return Err(Error::new(Code::Busy, crate::server::workers::CONFLICT));
                    }
                    workers::prepare(&env, store, worker, None)
                }
                Control::BindWorker { worker, profile, session_id } => workers::prepare(&env, store, worker, Some((profile, session_id))),
                _ => Ok(None),
            }
        })();
        let prior = std::mem::replace(&mut store.opts, opts);
        let outcome = store.operation(actor, id, &binding, |_| human(&session).map(|_| ()), |c| {
            let destination = prepared?;
            op.validate(&env, c)?;
            human(&session)?;
            match &op.control {
                Control::StartQueue {} => {
                    lifecycle::ensure_startable(&env, c)?;
                    c.set_queue_enabled(true)?;
                }
                Control::StopQueue { .. } => { c.request_queue_stop()?; }
                Control::StartWorker { worker } => {
                    c.set_worker_enabled(worker, true)?;
                    if local {
                        return Ok(Outcome::Recorded(json!({"outcome":"enabled"})));
                    }
                }
                Control::PauseWorker { worker } => {
                    c.set_worker_enabled(worker, false)?;
                    return Ok(Outcome::Recorded(json!({"outcome":"paused"})));
                }
                Control::BindWorker { worker, .. } => {
                    let destination = destination.ok_or_else(|| Error::new(Code::InvalidState, "worker binding has no validated destination"))?;
                    c.set_worker_rex_destination(worker, &destination)?;
                    return Ok(Outcome::Recorded(json!({"outcome":"bound"})));
                }
            }
            Ok(Outcome::Dispatch(()))
        });
        store.opts = prior;
        let unknown = || Failure(StatusCode::CONFLICT, "outcome_unknown");
        Ok(match outcome? {
            Outcome::Recorded(data) => Ok(Json(data)),
            Outcome::Conflict => Err(Failure(StatusCode::CONFLICT, "request_id_conflict")),
            Outcome::Uncertain => Err(unknown()),
            Outcome::Dispatch(()) => {
                let receipt = match op.control {
                    Control::StartWorker { .. } | Control::StartQueue {} => {
                        if !local {
                            // Tailnet listeners never schedule. Socket discovery uses
                            // chdir on Darwin, so run it outside this threaded server.
                            let started = std::process::Command::new(std::env::current_exe()?)
                                .args(["server", "start"]).env("TRK_HOME", &env.loc.home.dir)
                                .current_dir(&env.loc.home.dir).output()?;
                            if !started.status.success() || crate::server::workers::require(&env.loc.home.dir).is_err() {
                                return Ok(Err(unknown()));
                            }
                        }
                        if matches!(op.control, Control::StartQueue {}) && lifecycle::start_runner(&env, store, actor, true).is_err() {
                            return Ok(Err(unknown()));
                        }
                        json!({"outcome":"enabled"})
                    }
                    Control::StopQueue { force } => {
                        let observed = lifecycle::stop_disabled(&env, store, actor, force)
                            .and_then(|targets| targets.observe(&env, store, false));
                        let Ok(observation) = observed else { return Ok(Err(unknown())); };
                        observation.receipt(force, false)
                    }
                    _ => unreachable!("only start and queue stop require dispatch"),
                };
                store.record_dispatch(id, &binding, &receipt)?;
                Ok(Json(receipt))
            }
        })
    }).await?
}
