use std::convert::Infallible;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use tokio::sync::{oneshot, watch};
use trk_app::issues::{Catalog, IssueChange, Preview, Selection, inspect};
use trk_app::navigation;
use trk_app::operations::{Operation, Principal};
use trk_app::{Changes, POLL, activity, snapshot};
use trk_core::dashboard::Dashboard;
use trk_core::operation::Outcome;
use trk_core::repository::Checkout;
use trk_core::{Code, Error, Result, Store, StoreOpts};
use uuid::Uuid;

use super::auth::{Access, Auth, Failure, Session, single};
use super::drain::Drain;
use crate::env::Env;

mod automation;
mod sessions;
pub(super) mod terminal;

enum Read {
    Dashboard(Option<String>),
    Issue(String),
    Navigation,
    View(String, Option<String>),
    Activity(Option<String>),
    Subscribe,
}

type Reply = Result<(Bytes, Option<String>)>;
type Job = Box<dyn FnOnce(&mut Reader) + Send>;

#[derive(Clone)]
pub(super) struct Service {
    requests: mpsc::SyncSender<Job>,
    admission_slots: Arc<tokio::sync::Semaphore>,
    changes: watch::Sender<Option<String>>,
    pub(super) drain: Drain,
}

pub(super) fn router(
    env: Env,
    store: Store,
    drain: Drain,
    mut coordinator: Option<super::workers::Coordinator>,
) -> (Router, Service, impl FnOnce()) {
    // SQLite and launcher probes are blocking. One owner, one data_version
    // cursor and one liveness sweep, independent of the number of streams.
    let (requests, incoming) = mpsc::sync_channel::<Job>(64);
    let changes = watch::Sender::new(None);
    let mut reader = Reader {
        env,
        local: coordinator.is_some(),
        store,
        writer: None,
        changes: changes.clone(),
        cursor: Changes::default(),
        cached: None,
    };
    let stopping = drain.clone();
    let serve_reads = move || {
        let mut next = Instant::now() + POLL;
        loop {
            match incoming.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(job) => job(&mut reader),
                Err(RecvTimeoutError::Disconnected) => {
                    // Also reap an admitted launch on an unexpected network
                    // failure. A disposable fixture has its own process cleanup.
                    stopping.stop(false);
                    if let Some(workers) = &mut coordinator {
                        while workers.has_admission() && !crate::fixture_lifetime::ended() {
                            if let Err(error) = workers.poll(&reader.env, &reader.store, &stopping)
                            {
                                eprintln!("trk worker coordinator: {error}");
                            }
                            std::thread::sleep(POLL);
                        }
                    }
                    break;
                }
                Err(RecvTimeoutError::Timeout) => (),
            }
            if Instant::now() >= next {
                if let Some(workers) = &mut coordinator
                    && let Err(error) = workers.poll(&reader.env, &reader.store, &stopping)
                {
                    eprintln!("trk worker coordinator: {error}");
                }
                if reader.changes.receiver_count() > 0
                    && let Some(job) = stopping.background_job()
                    && job.with_launcher(|| reader.current().map(|_| ())).is_err()
                {
                    // End streams on observation failure. Never leave a client
                    // silently following the last successful snapshot.
                    reader.changes.send_replace(None);
                }
                next = Instant::now() + POLL;
            }
        }
    };
    let service = Service {
        requests,
        // Bound concurrent browser admissions independently of the reader queue.
        admission_slots: Arc::new(tokio::sync::Semaphore::new(4)),
        changes,
        drain,
    };
    let router = sessions::router()
        .merge(automation::router())
        .route("/api/v1/dashboard", get(dashboard))
        .route("/api/v1/issues/{id}", get(issue))
        .route("/api/v1/navigation", get(navigation_index))
        .route("/api/v1/navigation/views/{name}", get(saved_view))
        .route("/api/v1/events", get(events))
        .route("/api/v1/activity", get(history))
        .route(
            "/api/v1/openapi.json",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "application/json")],
                    include_str!("openapi.json"),
                )
            }),
        )
        .with_state(service.clone());
    (router, service, serve_reads)
}

struct Reader {
    env: Env,
    local: bool,
    store: Store,
    writer: Option<Store>,
    changes: watch::Sender<Option<String>>,
    cursor: Changes,
    cached: Option<(Dashboard, Option<Bytes>)>,
}

fn encode(value: &impl Serialize) -> Result<Bytes> {
    Ok(serde_json::to_vec(value)?.into())
}

// Tailnet listeners never schedule. Local socket discovery changes the process
// working directory on Darwin, so keep it outside this threaded server.
pub(super) fn start_local(env: &Env) -> std::io::Result<bool> {
    Ok(Command::new(std::env::current_exe()?)
        .args(["server", "start"])
        .env("TRK_HOME", &env.loc.home.dir)
        .current_dir(&env.loc.home.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?
        .success())
}

impl Reader {
    fn writer(&mut self) -> Result<(&mut Store, &Env)> {
        let writer = match &mut self.writer {
            Some(writer) => writer,
            slot @ None => {
                // Separate connection: data_version also observes our own writes.
                let store = Store::open(&self.env.loc.home.db, self.store.opts.clone())?;
                // A one-shot reservation must survive power loss before dispatch.
                store.conn().pragma_update(None, "synchronous", "FULL")?;
                slot.insert(store)
            }
        };
        Ok((writer, &self.env))
    }

    // A server can predate an inline worker definition or capacity change.
    // Match the executor and the operator panel without replacing the paired
    // identity or mutating a request's credentials.
    fn snapshot_env(&mut self) -> Result<Env> {
        let env = self.env.reload()?;
        self.store.opts.queue = env.user.check.clone();
        self.store.opts.worker_capacity = env
            .schema2
            .catalog
            .settings
            .capacity
            .slots
            .map(std::num::NonZeroUsize::get);
        Ok(env)
    }

    fn current(&mut self) -> Result<&mut (Dashboard, Option<Bytes>)> {
        if self.cursor.due(&self.store)? {
            let env = self.snapshot_env()?;
            let dash = self
                .cursor
                .refresh(&self.store, || snapshot(&self.store, &env, None))?;
            self.cached = Some((dash, None));
        }
        let current = self
            .cached
            .as_mut()
            .ok_or_else(|| Error::new(Code::Internal, "dashboard cursor has no snapshot"))?;
        if self.changes.borrow().as_ref() != Some(&current.0.etag) {
            self.changes.send_replace(Some(current.0.etag.clone()));
        }
        Ok(current)
    }

    fn read(&mut self, op: Read) -> Reply {
        let data = match op {
            Read::Dashboard(None) => {
                let (dash, encoded) = self.current()?;
                let bytes = match encoded {
                    Some(bytes) => bytes,
                    slot @ None => {
                        automation::hide_log_paths(dash);
                        slot.insert(encode(dash)?)
                    }
                };
                return Ok((bytes.clone(), Some(dash.etag.clone())));
            }
            Read::Dashboard(Some(repo)) => {
                // Only accept recorded repository IDs, never paths or Git arguments.
                let repository = self.store.read(None, |c| c.repository(&repo))?;
                let env = self.snapshot_env()?;
                let mut dash = snapshot(&self.store, &env, Some(&repository.checkout))?;
                automation::hide_log_paths(&mut dash);
                return Ok((encode(&dash)?, Some(dash.etag)));
            }
            Read::Issue(id) => {
                self.snapshot_env()?;
                self.store.read(None, |c| {
                    #[derive(Serialize)]
                    struct BrowserIssue {
                        #[serde(flatten)]
                        issue: trk_app::issues::VersionedIssue,
                        references: Vec<trk_core::mentions::IssueReference>,
                    }
                    let issue = inspect(c, &id)?;
                    let references = issue.references(c)?;
                    encode(&BrowserIssue { issue, references })
                })?
            }
            Read::Navigation => self.store.read(None, |c| {
                #[derive(Serialize)]
                struct Index<'a> {
                    #[serde(flatten)]
                    navigation: navigation::Navigation,
                    views: Vec<&'a str>,
                }
                let mut views: Vec<_> = self.env.user.views.keys().map(String::as_str).collect();
                views.sort_unstable();
                encode(&Index {
                    navigation: navigation::index(c)?,
                    views,
                })
            })?,
            Read::View(name, actor) => {
                if !self.env.user.views.contains_key(&name) {
                    return Err(Error::new(Code::NotFound, "saved view does not exist"));
                }
                let view =
                    crate::query::resolve(&self.env, &format!("@{name}"), None, None, None, false)?;
                self.store.read(actor.as_deref(), |c| {
                    encode(&c.matching_issue_ids(&view.query, view.sort.as_deref(), view.limit)?)
                })?
            }
            Read::Activity(Some(id)) => {
                encode(&self.store.read(None, |c| activity(c, Some(&id)))?)?
            }
            Read::Activity(None) => encode(&self.current()?.0.activity)?,
            Read::Subscribe => {
                self.current()?;
                Bytes::new()
            }
        };
        Ok((data, None))
    }
}

impl Service {
    // Resolver I/O must not stall the reader, worker polls or revocation. Both
    // guards belong to the blocking job, even if its HTTP client disconnects.
    async fn prepare<T: Send + 'static>(
        &self,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Failure> {
        let slot = self
            .admission_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| Failure(StatusCode::SERVICE_UNAVAILABLE, "busy"))?;
        let work = self.drain.job();
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            work.with_launcher(f)
        })
        .await
        .map_err(|_| Failure(StatusCode::INTERNAL_SERVER_ERROR, "internal"))
    }

    async fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Reader) -> Result<T> + Send + 'static,
    ) -> Result<T, Failure> {
        let (tx, rx) = oneshot::channel();
        let busy = || Failure(StatusCode::SERVICE_UNAVAILABLE, "busy");
        let work = self.drain.job();
        self.requests
            .try_send(Box::new(move |reader| {
                if !tx.is_closed() {
                    let _ = tx.send(work.with_launcher(|| f(reader)));
                }
            }))
            .map_err(|_| busy())?;
        rx.await.map_err(|_| busy())?.map_err(|e| {
            let status = match e.code() {
                Code::NotFound => StatusCode::NOT_FOUND,
                Code::BadArgs | Code::BadQuery | Code::AmbiguousReference => {
                    StatusCode::BAD_REQUEST
                }
                Code::InvalidField | Code::ConfigInvalid => StatusCode::UNPROCESSABLE_ENTITY,
                Code::NotPermitted | Code::NotClaimant => StatusCode::FORBIDDEN,
                Code::InvalidState
                | Code::StaleIssue
                | Code::StaleCatalog
                | Code::StaleEpic
                | Code::ClaimedByOther
                | Code::Blocked
                | Code::Cycle => StatusCode::CONFLICT,
                Code::Busy => StatusCode::SERVICE_UNAVAILABLE,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            Failure(status, e.code().as_str())
        })
    }

    async fn read(&self, op: Read) -> Result<(Bytes, Option<String>), Failure> {
        self.call(move |reader| reader.read(op)).await
    }

    pub(super) async fn validate(&self, session: &Arc<Session>) -> Result<(), StatusCode> {
        if matches!(session.principal, Principal::Managed(_)) {
            let session = session.clone();
            self.call(move |reader| reader.store.read(None, |c| session.principal.validate(c)))
                .await
                .map_err(|e| e.0)?;
        }
        Ok(())
    }

    // Serialize revocation behind any in-flight reservation and delivery.
    pub(super) async fn revoke(&self, f: impl FnOnce() + Send + 'static) -> Result<(), Failure> {
        self.call(move |_| {
            f();
            Ok(())
        })
        .await
    }
}

fn filing_opts(env: &Env, checkout: Option<&Checkout>) -> Result<StoreOpts> {
    let selected = match checkout {
        Some(checkout) => {
            checkout.check_metadata()?;
            env.for_repository(checkout)?
        }
        None => env.reload()?,
    };
    selected.installation_opts()
}

fn human(session: &Session) -> Result<&str> {
    match &session.principal {
        Principal::Human { actor } if session.active() => Ok(actor),
        _ => Err(Error::new(Code::NotPermitted, "human session required")),
    }
}

pub(super) async fn catalog(
    State(auth): State<Auth>,
    Extension(session): Extension<Arc<Session>>,
    Json(selection): Json<Selection>,
) -> Result<Response, Failure> {
    auth.service
        .call(move |reader| {
            human(&session)?;
            let catalog =
                Catalog::select(selection, |checkout| filing_opts(&reader.env, checkout))?;
            reader
                .store
                .read(None, |c| Ok(json(encode(&catalog.describe(c)?)?)))
        })
        .await
}

pub(super) async fn preview(
    State(auth): State<Auth>,
    Extension(session): Extension<Arc<Session>>,
    Json(change): Json<IssueChange>,
) -> Result<Json<Preview>, Failure> {
    auth.service
        .call(move |reader| {
            let actor = human(&session)?;
            let (writer, env) = reader.writer()?;
            change
                .preview(
                    writer,
                    actor,
                    |checkout| filing_opts(env, checkout),
                    || human(&session).map(|_| ()),
                )
                .map(Json)
        })
        .await
}

pub(super) fn request_id(headers: &HeaderMap) -> Result<Uuid, Failure> {
    let invalid = || Failure(StatusCode::BAD_REQUEST, "invalid_request_id");
    let key = single(headers, "idempotency-key")
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    let id = Uuid::parse_str(key).map_err(|_| invalid())?;
    if id.get_version_num() != 4
        || id.get_variant() != uuid::Variant::RFC4122
        || id.hyphenated().to_string() != key
    {
        return Err(invalid());
    }
    Ok(id)
}

pub(super) async fn operation(
    State(auth): State<Auth>,
    Extension(session): Extension<Arc<Session>>,
    headers: HeaderMap,
    Json(op): Json<Operation>,
) -> Result<Json<serde_json::Value>, Failure> {
    let id = request_id(&headers)?;
    let service = auth.service.clone();
    service
        .call(move |reader| {
            let (writer, env) = reader.writer()?;
            let result = op.execute(
                writer,
                &session.principal,
                id,
                |checkout| filing_opts(env, checkout),
                || {
                    if !session.active() {
                        return Err(Error::new(Code::NotPermitted, "session ended"));
                    }
                    Ok(())
                },
            )?;
            Ok(match result {
                Outcome::Recorded(data) => Ok(Json(data)),
                Outcome::Dispatch(managed) => Ok(Json(
                    serde_json::json!({"token":auth.delegate(managed, id)}),
                )),
                Outcome::Uncertain => Err(Failure(StatusCode::CONFLICT, "outcome_unknown")),
                Outcome::Conflict => Err(Failure(StatusCode::CONFLICT, "request_id_conflict")),
            })
        })
        .await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    repo: Option<String>,
}

async fn dashboard(
    State(service): State<Service>,
    Query(filter): Query<Filter>,
    headers: HeaderMap,
) -> Result<Response, Failure> {
    let (data, etag) = service.read(Read::Dashboard(filter.repo)).await?;
    // generated_at and heartbeat fields can differ even with equal content.
    let etag = etag.ok_or(Failure(StatusCode::INTERNAL_SERVER_ERROR, "internal"))?;
    let tag = format!("W/\"{etag}\"");
    let unchanged = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .any(|v| v == "*" || v.trim_start_matches("W/") == &tag[2..]);
    let mut response = if unchanged {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        json(data)
    };
    response.headers_mut().insert(
        header::ETAG,
        tag.parse()
            .map_err(|_| Failure(StatusCode::INTERNAL_SERVER_ERROR, "internal"))?,
    );
    Ok(response)
}

fn json(data: Bytes) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], data).into_response()
}

async fn issue(
    State(service): State<Service>,
    Path(id): Path<String>,
) -> Result<Response, Failure> {
    Ok(json(service.read(Read::Issue(id)).await?.0))
}

async fn navigation_index(State(service): State<Service>) -> Result<Response, Failure> {
    Ok(json(service.read(Read::Navigation).await?.0))
}

async fn saved_view(
    State(service): State<Service>,
    Extension(Access(session)): Extension<Access>,
    Path(name): Path<String>,
) -> Result<Response, Failure> {
    let actor = session
        .as_ref()
        .and_then(|session| match &session.principal {
            Principal::Human { actor } => Some(actor.clone()),
            _ => None,
        });
    Ok(json(service.read(Read::View(name, actor)).await?.0))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    issue: Option<String>,
}

async fn history(
    State(service): State<Service>,
    Query(filter): Query<History>,
) -> Result<Response, Failure> {
    Ok(json(service.read(Read::Activity(filter.issue)).await?.0))
}

async fn events(
    State(service): State<Service>,
    Extension(Access(session)): Extension<Access>,
) -> Result<Response, Failure> {
    // Subscribe before taking the baseline. A watch receiver coalesces slow
    // consumers to the latest token. Every connection starts with a full
    // resync, including reconnects with unknown or pre-restart Last-Event-ID.
    let rx = service.changes.subscribe();
    service.read(Read::Subscribe).await?;
    let shutdown = super::stopping(service.drain.watch());
    let stream = stream::unfold(
        (rx, true, service, session),
        |(mut rx, first, service, session)| async move {
            if !first {
                if let Some(session) = &session {
                    tokio::select! {
                        () = session.ended() => return None,
                        result = rx.changed() => result.ok()?,
                    }
                } else {
                    rx.changed().await.ok()?;
                }
            }
            if let Some(session) = &session {
                service.validate(session).await.ok()?;
                if !session.active() {
                    return None;
                }
            }
            let etag = rx.borrow_and_update().clone()?;
            let event = Event::default()
                .event(if first { "resync" } else { "invalidate" })
                .id(&etag)
                .data(etag);
            Some((Ok::<_, Infallible>(event), (rx, false, service, session)))
        },
    );
    Ok(Sse::new(stream.take_until(shutdown))
        .keep_alive(KeepAlive::default())
        .into_response())
}
