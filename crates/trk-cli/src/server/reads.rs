use std::convert::Infallible;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Instant;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::stream;
use serde::{Deserialize, Serialize};
use tokio::sync::{oneshot, watch};
use trk_app::{Changes, POLL, activity, detail, snapshot};
use trk_core::dashboard::Dashboard;
use trk_core::view::With;
use trk_core::{Code, Result, Store};

use super::auth::Deadline;
use crate::env::Env;

enum Read {
    Dashboard(Option<String>),
    Issue(String),
    Activity(Option<String>),
    Subscribe,
}

type Reply = Result<(Bytes, Option<String>)>;

#[derive(Clone)]
struct Service {
    requests: mpsc::SyncSender<(Read, oneshot::Sender<Reply>)>,
    changes: watch::Sender<Option<String>>,
}

pub(super) fn router(env: Env, store: Store) -> (Router, impl FnOnce()) {
    // SQLite and launcher probes are blocking. One owner, one data_version
    // cursor and one liveness sweep, independent of the number of streams.
    let (requests, incoming) = mpsc::sync_channel::<(Read, oneshot::Sender<Reply>)>(64);
    let changes = watch::Sender::new(None);
    let mut reader = Reader {
        env,
        store,
        changes: changes.clone(),
        cursor: Changes::default(),
        cached: None,
    };
    let serve_reads = move || {
        let mut next = Instant::now() + POLL;
        loop {
            match incoming.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok((op, reply)) => {
                    if !reply.is_closed() {
                        let _ = reply.send(reader.read(op));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => (),
            }
            if Instant::now() >= next {
                if reader.changes.receiver_count() > 0 && reader.current().is_err() {
                    // End streams on observation failure. Never leave a client
                    // silently following the last successful snapshot.
                    reader.changes.send_replace(None);
                }
                next = Instant::now() + POLL;
            }
        }
    };
    let router = Router::new()
        .route("/api/v1/dashboard", get(dashboard))
        .route("/api/v1/issues/{id}", get(issue))
        .route("/api/v1/activity", get(history))
        .route("/api/v1/events", get(events))
        .route(
            "/api/v1/openapi.json",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "application/json")],
                    include_str!("openapi.json"),
                )
            }),
        )
        .with_state(Service { requests, changes });
    (router, serve_reads)
}

struct Reader {
    env: Env,
    store: Store,
    changes: watch::Sender<Option<String>>,
    cursor: Changes,
    cached: Option<(Dashboard, Option<Bytes>)>,
}

fn encode(value: &impl Serialize) -> Result<Bytes> {
    Ok(serde_json::to_vec(value)?.into())
}

impl Reader {
    fn current(&mut self) -> Result<&mut (Dashboard, Option<Bytes>)> {
        if self.cursor.due(&self.store)? {
            let dash = self
                .cursor
                .refresh(&self.store, || snapshot(&self.store, &self.env, None))?;
            self.cached = Some((dash, None));
        }
        let current = self
            .cached
            .as_mut()
            .expect("first observation is always due");
        if self.changes.borrow().as_ref() != Some(&current.0.etag) {
            self.changes.send_replace(Some(current.0.etag.clone()));
        }
        Ok(current)
    }

    fn read(&mut self, op: Read) -> Reply {
        let data = match op {
            Read::Dashboard(None) => {
                let (dash, encoded) = self.current()?;
                if encoded.is_none() {
                    *encoded = Some(encode(dash)?);
                }
                return Ok((encoded.as_ref().unwrap().clone(), Some(dash.etag.clone())));
            }
            Read::Dashboard(Some(repo)) => {
                // Only accept recorded repository IDs, never paths or Git arguments.
                let repository = self.store.read(None, |c| c.repository(&repo))?;
                let dash = snapshot(&self.store, &self.env, Some(&repository.checkout))?;
                return Ok((encode(&dash)?, Some(dash.etag)));
            }
            Read::Issue(id) => {
                let with = With {
                    deps: true,
                    notes: true,
                    events: true,
                    claims: true,
                };
                encode(&self.store.read(None, |c| detail(c, &id, with))?)?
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
    async fn read(&self, op: Read) -> Result<(Bytes, Option<String>), StatusCode> {
        let (tx, rx) = oneshot::channel();
        self.requests
            .try_send((op, tx))
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        rx.await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
            .map_err(|e| match e.code() {
                Code::NotFound => StatusCode::NOT_FOUND,
                Code::BadArgs => StatusCode::BAD_REQUEST,
                Code::Busy => StatusCode::SERVICE_UNAVAILABLE,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            })
    }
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
) -> Result<Response, StatusCode> {
    let (data, etag) = service.read(Read::Dashboard(filter.repo)).await?;
    // generated_at and heartbeat fields can differ even with equal content.
    let tag = format!("W/\"{}\"", etag.unwrap());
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
    response
        .headers_mut()
        .insert(header::ETAG, tag.parse().unwrap());
    Ok(response)
}

fn json(data: Bytes) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], data).into_response()
}

async fn issue(
    State(service): State<Service>,
    Path(id): Path<String>,
) -> Result<Response, StatusCode> {
    Ok(json(service.read(Read::Issue(id)).await?.0))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    issue: Option<String>,
}

async fn history(
    State(service): State<Service>,
    Query(filter): Query<History>,
) -> Result<Response, StatusCode> {
    Ok(json(service.read(Read::Activity(filter.issue)).await?.0))
}

async fn events(
    State(service): State<Service>,
    Extension(Deadline(deadline)): Extension<Deadline>,
) -> Result<Response, StatusCode> {
    // Subscribe before taking the baseline. A watch receiver coalesces slow
    // consumers to the latest token. Every connection starts with a full
    // resync, including reconnects with unknown or pre-restart Last-Event-ID.
    let rx = service.changes.subscribe();
    service.read(Read::Subscribe).await?;
    let stream = stream::unfold((rx, true), move |(mut rx, first)| async move {
        if !first {
            let changed = match deadline {
                Some(end) => tokio::time::timeout_at(end, rx.changed()).await.ok()?,
                None => rx.changed().await,
            };
            changed.ok()?;
        }
        if deadline.is_some_and(|end| end <= tokio::time::Instant::now()) {
            return None;
        }
        let etag = rx.borrow_and_update().clone()?;
        let event = Event::default()
            .event(if first { "resync" } else { "invalidate" })
            .id(&etag)
            .data(etag);
        Some((Ok::<_, Infallible>(event), (rx, false)))
    });
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response())
}
