//! Tracking uses a separate credential namespace. Neither browser bearers nor
//! delegated sessions can select CLI attribution or use these private routes.
use std::cell::Cell;
use std::collections::HashMap;
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{DefaultBodyLimit, Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use trk_app::tracking::{Caller, Change, Read};
use trk_core::context::TrackerHome;
use trk_core::error::Coded;
use trk_core::{Code, Error, Result, Store};
use uuid::Uuid;

use super::auth::Failure;
use super::drain::Continuation;
use crate::commands::tracking::execute;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Read(Read),
    Write {
        key: Uuid,
        change: Change,
        dry_run: bool,
    },
}

// Domain failures retain their exact code, message, hint and structured detail.
// Transport failures still go through the server's redacting middleware.
pub(super) type Reply<T> = Result<T, Box<Coded>>;
fn reply<T>(result: Result<T>) -> Reply<T> {
    result.map_err(|e| match e {
        Error::Coded(c) => c,
        other => Box::new(Coded {
            code: other.code(),
            message: other.to_string(),
            issue: None,
            hint: None,
            detail: serde_json::Map::new(),
        }),
    })
}

thread_local! {
    static EXECUTOR_OWNER: Cell<Option<u32>> = const { Cell::new(None) };
}

pub(super) fn executor_owner() -> Option<u32> {
    EXECUTOR_OWNER.get()
}

/// Process-local cwd, launcher placement, `SQLite` snapshot locks and signal
/// handlers must never be installed on the shared HTTP runtime. The bootstrap
/// process supplies its own host environment; only named placement coordinates
/// may cross from a client to a running service.
pub(super) fn isolated<T: serde::de::DeserializeOwned>(
    home: &TrackerHome,
    caller: &Caller,
    request: &Request,
    owner: Option<(u32, &Continuation)>,
) -> Result<T> {
    let mut command = Command::new(std::env::current_exe()?);
    crate::env::clear_git_context(&mut command);
    for key in super::CALLER_VARS {
        command.env_remove(key);
    }
    if let Some((_, continuation)) = owner {
        continuation.configure(&mut command);
    }
    // A launched session supervisor opens its own store to confirm and
    // renew the claim. It must use the dispatcher's explicit clock, not
    // wall time or a clock inherited from the long-lived server.
    if let Some(now) = &caller.now {
        command.env("TRK_NOW", now);
    }
    if let Some(ctx) = &caller.context {
        if !ctx.cwd.is_absolute() {
            return Err(trk_core::error::bad_args("caller cwd must be absolute"));
        }
        command.current_dir(&ctx.cwd);
        for (key, value) in [
            ("REX_BLOCK", &ctx.rex_block),
            ("REX_CLIENT", &ctx.rex_client),
            ("HC_TERMINAL_ID", &ctx.hc_terminal),
            ("TRK_HERDR_SPACE", &ctx.herdr_space),
        ] {
            if let Some(value) = value {
                command.env(key, value);
            }
        }
    }
    let input = serde_json::to_vec(&(
        super::client::PROTOCOL,
        env!("TRK_VERSION"),
        owner.map(|(pid, _)| pid),
        caller,
        request,
    ))?;
    let mut child = command
        .args(["server", "request"])
        .env_remove("COMPLETE")
        .env("TRK_HOME", &home.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let sent = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("tracking service input pipe missing"))
        .and_then(|mut stdin| stdin.write_all(&input));
    let response = child.wait_with_output()?;
    sent?;
    if !response.status.success() {
        return Err(Error::new(
            trk_core::Code::InvalidState,
            "tracking service exited before replying",
        )
        .with_hint(
            "Check TRK_HOME and `trk server status`; inspect history before repeating a write.",
        ));
    }
    serde_json::from_slice::<Reply<T>>(&response.stdout)?.map_err(Error::Coded)
}

// Only ordinary tracking and dashboard reads demand a persistent listener.
// Diagnostics, completion, previews and offline maintenance must stay usable
// without running gates or admitting work, even with enabled intent.
fn demand_start(request: &Request) -> bool {
    use trk_app::tracking::{queries, runtime};

    match request {
        Request::Read(Read::Queries(
            queries::Read::List { .. } | queries::Read::Show { .. } | queries::Read::Whoami { .. },
        )) => true,
        Request::Read(Read::Runtime(query)) => matches!(**query, runtime::Query::Dashboard { .. }),
        _ => false,
    }
}

pub(crate) fn serve_request() {
    let result = (|| {
        let (protocol, version, owner, caller, request): (
            u32,
            String,
            Option<u32>,
            Caller,
            Request,
        ) = serde_json::from_reader(std::io::stdin().lock())?;
        if protocol != super::client::PROTOCOL || version != env!("TRK_VERSION") {
            return Err(super::client::incompatible("executor protocol differs"));
        }
        let env = crate::env::Env::installation(&crate::Global::default())?;
        if let Some(pid) = owner {
            // The listener already checked If-Match. Never recursively call
            // its socket while serving a request (a relay may be serial).
            if rustix::process::getppid()
                .is_none_or(|parent| parent.as_raw_pid().unsigned_abs() != pid)
            {
                return Err(super::client::incompatible("executor owner changed"));
            }
            EXECUTOR_OWNER.set(Some(pid));
        } else if let Some(client) = super::Client::status(&env)? {
            // Another process may have started the listener after discovery.
            return super::client::tracking::send_to(client, &mut { caller }, &request);
        }
        // An online preview admits its own read-only SQLite backup. The
        // offline admission probe may need raw locks that conflict with WAL
        // writers, even though the running installation has a safe read view.
        if owner.is_some()
            && matches!(&request, Request::Read(Read::Runtime(query))
                if matches!(**query, trk_app::tracking::runtime::Query::Preview(_)))
        {
            return execute(env, caller, request, false);
        }
        let demand = owner.is_none() && demand_start(&request);
        let start = crate::commands::show_snapshot::inspect(&env.loc.home.db, |conn| {
            if !demand {
                return Ok(false);
            }
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM queue_setting WHERE enabled)
                     OR EXISTS(SELECT 1 FROM worker_setting WHERE enabled)",
                [],
                |row| row.get::<_, bool>(0),
            )? || trk_core::worker::has_resumptions(conn)?)
        })?;
        if start {
            // The listener independently checks current intent. No caller
            // credential, clock or pane is inherited by its schedulers.
            let client = super::Client::ensure(&env, super::Mode::Local)?;
            return super::client::tracking::send_to(client, &mut { caller }, &request);
        }
        execute(env, caller, request, true)
    })();
    let _ = serde_json::to_writer(std::io::stdout().lock(), &reply(result));
}

#[derive(Default, Clone)]
pub(super) struct Grants(Arc<Mutex<HashMap<String, (Instant, Caller)>>>);

impl Grants {
    fn issue(&self, caller: Caller) -> Result<String, Failure> {
        let mut grants = self
            .0
            .lock()
            .map_err(|_| Failure(StatusCode::INTERNAL_SERVER_ERROR, "internal"))?;
        let now = Instant::now();
        grants.retain(|_, (until, _)| *until > now);
        let token = Uuid::new_v4().simple().to_string();
        grants.insert(token.clone(), (now + Duration::from_secs(60), caller));
        Ok(token)
    }

    pub(super) fn take(&self, header: Option<&str>) -> Result<Caller, StatusCode> {
        let token = header
            .and_then(|v| v.strip_prefix("Bearer "))
            .ok_or(StatusCode::UNAUTHORIZED)?;
        self.0
            .lock()
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .remove(token)
            .filter(|(until, _)| *until > Instant::now())
            .map(|(_, caller)| caller)
            .ok_or(StatusCode::UNAUTHORIZED)
    }
}

#[derive(Clone)]
struct Sessions {
    grants: Grants,
    authority: Arc<Mutex<Store>>,
}

pub(super) fn router(grants: Grants, authority: Store) -> Router {
    Router::new()
        .route("/api/v1/tracking/session", post(session))
        .route("/api/v1/tracking/read", post(read))
        .route("/api/v1/tracking/write", post(write))
        // A local note or an editor document can exceed the browser limit.
        .layer(DefaultBodyLimit::disable())
        .with_state(Sessions {
            grants,
            authority: Arc::new(Mutex::new(authority)),
        })
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Grant {
    pub token: String,
    pub generation: Option<trk_core::identity::AuthorityGeneration>,
}

async fn session(
    State(sessions): State<Sessions>,
    Extension(drain): Extension<super::Drain>,
    Json(mut caller): Json<Caller>,
) -> Result<Json<Grant>, Failure> {
    // The next CLI invocation follows a wake. An already-issued credential
    // must not acquire its successor's authority while in flight.
    // This pins a snapshot only; the executor still checks the caller against
    // durable authority at operation time, including after a racing wake.
    let mut generation = None;
    if let Some(run) = &mut caller.authority {
        if run.generation.is_none() {
            let id = run.run_id.clone();
            let job = drain.job();
            run.generation = Some(
                tokio::task::spawn_blocking(move || {
                    let _job = job;
                    sessions
                        .authority
                        .lock()
                        .map_err(|_| Failure(StatusCode::INTERNAL_SERVER_ERROR, "internal"))?
                        .read(None, |c| c.run_authority_generation(&id))
                        .map_err(|error| match error.code() {
                            Code::NotFound => Failure(StatusCode::NOT_FOUND, "not_found"),
                            _ => Failure(StatusCode::SERVICE_UNAVAILABLE, "busy"),
                        })
                })
                .await
                .map_err(|_| Failure(StatusCode::INTERNAL_SERVER_ERROR, "internal"))??,
            );
        }
        generation = run.generation;
    }
    Ok(Json(Grant {
        token: sessions.grants.issue(caller)?,
        generation,
    }))
}

async fn call(
    caller: Caller,
    request: Request,
    drain: &super::Drain,
) -> Result<Json<Reply<Value>>, Failure> {
    // Do not block the shared dashboard cursor on Git, SQLite locks, or a
    // launcher that can itself invoke a tracking command during delivery.
    let work = drain.job();
    let drain = drain.clone();
    tokio::task::spawn_blocking(move || {
        let result = if matches!(
            request,
            Request::Read(Read::Runtime(_))
                | Request::Write {
                    change: Change::Runtime(_) | Change::Resume { .. },
                    ..
                }
        ) {
            let continuation = drain.continuation();
            crate::env::installed_home().and_then(|home| {
                isolated(
                    &home,
                    &caller,
                    &request,
                    Some((std::process::id(), &continuation)),
                )
            })
        } else {
            work.with_launcher(|| {
                crate::env::Env::installation(&crate::Global::default())
                    .and_then(|env| execute(env, caller, request, false))
            })
        };
        drop(work);
        Json(reply(result))
    })
    .await
    .map_err(|_| Failure(StatusCode::INTERNAL_SERVER_ERROR, "internal"))
}

async fn read(
    Extension(caller): Extension<Caller>,
    Extension(drain): Extension<super::Drain>,
    Json(request): Json<Read>,
) -> Result<Json<Reply<Value>>, Failure> {
    call(caller, Request::Read(request), &drain).await
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Write<T = Change> {
    pub change: T,
    pub dry_run: bool,
}

async fn write(
    Extension(caller): Extension<Caller>,
    Extension(drain): Extension<super::Drain>,
    headers: HeaderMap,
    Json(write): Json<Write>,
) -> Result<Json<Reply<Value>>, Failure> {
    let key = super::reads::request_id(&headers)?;
    call(
        caller,
        Request::Write {
            key,
            change: write.change,
            dry_run: write.dry_run,
        },
        &drain,
    )
    .await
}
