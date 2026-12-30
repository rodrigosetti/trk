//! Ephemeral browser I/O, deliberately outside the operation/receipt and SSE paths.
mod input;
mod stream;
mod wire;

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout};
use trk_core::rex::RexRun;

use super::{Auth, Service, Session, human};
use crate::rex;
use input::Input;
use wire::Control;

pub(in crate::server) const PATH: &str = "/api/v1/terminal";
pub(in crate::server) const PROTOCOL: &str = "trk.terminal.v1";
const INPUT_LIMIT: usize = 32 * 1024;
const DEADLINE: Duration = Duration::from_secs(3);
static SLOTS: Semaphore = Semaphore::const_new(8);

pub(in crate::server) fn router(auth: Auth) -> Router {
    Router::new()
        .route(PATH, get(upgrade))
        .route("/api/v1/terminal/availability", post(availability))
        .with_state(auth)
}

// Deliberately carry no extractor, transport or peer diagnostics to the browser or logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Detached,
    Auth,
    Denied,
    Unavailable,
    Incompatible,
    Input,
    Timeout,
}
type Result<T, E = End> = std::result::Result<T, E>;

impl End {
    fn close(self) -> Message {
        let (code, reason) = match self {
            Self::Detached => (1000, "detached"),
            Self::Auth => (4401, "session ended"),
            Self::Denied => (4403, "not permitted"),
            Self::Unavailable => (4409, "terminal unavailable"),
            Self::Incompatible => (4406, "incompatible Rex stream"),
            Self::Input => (4400, "invalid frame"),
            Self::Timeout => (4408, "timeout"),
        };
        Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    issue: trk_core::identity::IssueId,
    run_id: trk_core::identity::RunId,
    generation: trk_core::identity::AuthorityGeneration,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    token: String,
    issue: trk_core::identity::IssueId,
    run_id: trk_core::identity::RunId,
    generation: trk_core::identity::AuthorityGeneration,
}

struct Attempt {
    service: Service,
    target: Arc<Target>,
    session: Arc<Session>,
}

impl Attempt {
    async fn record(&self) -> Result<RexRun> {
        let target = self.target.clone();
        let record = self
            .service
            .call(move |reader| {
                reader.store.read(None, |c| {
                    let (claim, run) = trk_app::sessions::current(
                        c,
                        &target.issue,
                        &target.run_id,
                        target.generation,
                    )?;
                    Ok(run.rex.filter(|rex| {
                        claim.host.is_some()
                            && claim.host == run.host
                            && claim.host.as_deref() == trk_core::system::hostname()
                            && rex.run_id == target.run_id.as_str()
                            && rex.registered
                            && rex.block_id.is_some()
                            && rex.block_id == claim.terminal
                            && !rex.host_id.is_empty()
                            && !rex.instance_id.is_empty()
                    }))
                })
            })
            .await
            .map_err(|_| End::Unavailable)?
            .ok_or(End::Unavailable)?;
        if !self.session.active() {
            return Err(End::Auth);
        }
        Ok(record)
    }

    async fn connect(&self) -> Result<Control> {
        let record = self.record().await?;
        rex::local_endpoint(&record.endpoint).map_err(|_| End::Unavailable)?;
        let block = rex::registered(&record).ok_or(End::Unavailable)?;
        Control::connect(record, block).await
    }

    // Never follow a moved block on an existing connection. A fresh attach
    // resolves the same full ID again, including across session transfers.
    async fn check(&self, control: &mut Control) -> Result<()> {
        control.check().await?;
        if self.record().await? != control.record {
            return Err(End::Unavailable);
        }
        Ok(())
    }
}

async fn availability(
    State(auth): State<Auth>,
    Extension(session): Extension<Arc<Session>>,
    Json(target): Json<Target>,
) -> Result<Json<Value>, StatusCode> {
    human(&session).map_err(|_| StatusCode::FORBIDDEN)?;
    let _permit = SLOTS
        .try_acquire()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let attempt = Attempt {
        service: auth.service,
        target: Arc::new(target),
        session,
    };
    let available = timeout(DEADLINE, async {
        let mut control = attempt.connect().await?;
        let result = attempt.check(&mut control).await;
        control.close().await;
        result
    })
    .await
    .is_ok_and(|r| r.is_ok());
    Ok(Json(json!({"available":available})))
}

async fn upgrade(State(auth): State<Auth>, ws: WebSocketUpgrade) -> Result<Response, StatusCode> {
    let slot = SLOTS
        .try_acquire()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let work = auth.service.drain.request();
    Ok(ws
        .protocols([PROTOCOL])
        .max_frame_size(INPUT_LIMIT)
        .max_message_size(INPUT_LIMIT)
        .write_buffer_size(0)
        .max_write_buffer_size(stream::MAX_SNAPSHOT + 1024)
        .on_upgrade(move |socket| async move {
            let _slot = slot;
            let _work = work;
            let mut browser = Browser {
                socket,
                sending: false,
            };
            let end = serve(&auth, &mut browser)
                .await
                .err()
                .unwrap_or(End::Detached);
            // A cancelled send may still have private output buffered. Do
            // not flush it by sending a close frame after revocation/timeout.
            if !browser.sending {
                let _ = timeout(Duration::from_millis(250), browser.socket.send(end.close())).await;
            }
        }))
}

struct Browser {
    socket: WebSocket,
    sending: bool,
}

async fn serve(auth: &Auth, browser: &mut Browser) -> Result<()> {
    let first = tokio::select! {
        biased;
        () = crate::server::stopping(auth.service.drain.watch()) => return Err(End::Detached),
        result = timeout(DEADLINE, browser.socket.recv()) => result.map_err(|_| End::Timeout)?,
    };
    let Some(Ok(Message::Text(text))) = first else {
        return Err(End::Auth);
    };
    if text.len() > 1024 {
        return Err(End::Input);
    }
    let Hello {
        token,
        issue,
        run_id,
        generation,
    } = serde_json::from_str(&text).map_err(|_| End::Input)?;
    let session = auth.operator(&token).map_err(|s| {
        if s == StatusCode::FORBIDDEN {
            End::Denied
        } else {
            End::Auth
        }
    })?;
    drop(token);
    drop(text);
    let attempt = Attempt {
        service: auth.service.clone(),
        target: Arc::new(Target {
            issue,
            run_id,
            generation,
        }),
        session,
    };
    relay(browser, &attempt).await
}

async fn relay(browser: &mut Browser, attempt: &Attempt) -> Result<()> {
    let attach = timeout(DEADLINE, async {
        let mut control = attempt.connect().await?;
        attempt.check(&mut control).await?;
        let (data, decoder) = control.attach().await?;
        Ok::<_, End>((control, data, decoder))
    });
    let ended = async {
        tokio::select! {
            () = attempt.session.ended() => End::Auth,
            () = crate::server::stopping(attempt.service.drain.watch()) => End::Detached,
        }
    };
    tokio::pin!(ended);
    let (mut control, mut data, mut decoder) = tokio::select! {
        biased;
        end = &mut ended => return Err(end),
        result = attach => result.map_err(|_| End::Timeout)??,
    };
    let pump = async {
        let snapshot_by = Instant::now() + Duration::from_secs(10);
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                () = tokio::time::sleep_until(snapshot_by), if !decoder.ready() => return Err(End::Timeout),
                _ = tick.tick() => timeout(DEADLINE, attempt.check(&mut control)).await.map_err(|_| End::Timeout)??,
                packet = browser.socket.recv() => {
                    let input = match packet {
                        Some(Ok(Message::Text(text))) if decoder.ready() => Input::parse(&text)?,
                        Some(Ok(Message::Close(_))) | None => return Ok(()),
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                        _ => return Err(End::Input),
                    };
                    if matches!(input, Input::Detach) { return Ok(()); }
                    timeout(DEADLINE, async {
                        attempt.check(&mut control).await?;
                        control.input(attempt, input).await
                    }).await.map_err(|_| End::Timeout)??;
                }
                bytes = wire::receive(&mut data) => {
                    let frames = decoder.push(bytes?)?;
                    if frames.is_empty() { continue; }
                    timeout(DEADLINE, async {
                        attempt.check(&mut control).await?;
                        browser.sending = true;
                        for frame in frames {
                            browser.socket.send(frame).await.map_err(|_| End::Detached)?;
                        }
                        browser.sending = false;
                        Ok::<_, End>(())
                    }).await.map_err(|_| End::Timeout)??;
                    if decoder.exited() { return Ok(()); }
                }
            }
        }
    };
    let result = tokio::select! {
        biased;
        end = &mut ended => Err(end),
        result = pump => result,
    };
    // A normal close relinquishes geometry and tells Rex not to retain a resume window.
    let _ = timeout(Duration::from_millis(250), async {
        tokio::join!(wire::close(&mut data), control.close());
    })
    .await;
    result
}
