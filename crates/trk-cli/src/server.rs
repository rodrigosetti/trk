//! Per-installation API and paired dashboards. Service lifetime is independent
//! of queue and worker intent.

mod auth;
mod client;
mod console;
pub(crate) mod drain;
mod log;
mod reads;
mod socket;
mod tailscale;
pub(crate) mod terminal;
pub(crate) mod tracking;
pub(crate) mod workers;
pub(crate) use client::tracking::{action, complete, output, query, read, write};
pub(crate) use tracking::serve_request;

use std::fmt::Write as _;
use std::io::{IsTerminal, Write};
use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::header;
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::Html;
use axum::routing::{delete, get, post};
use serde_json::{Value, json};
use tokio::net::{TcpListener, UnixListener};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;
use trk_app::operations::Principal;
use trk_app::tracking::runtime::Query;
use trk_core::repository::Checkout;
use trk_core::{Result, Store};

use crate::ServerCmd;
use crate::env::Env;
use crate::render::{Out, Renderer};
use auth::Auth;
use client::{Client, Hello};
use console::Console;
use drain::{CONTINUATION_ENV, Drain};
use log::{Event, Log};

const CALLER_VARS: &[&str] = &[
    "REX_BLOCK",
    "REX_CLIENT",
    "REX_SERVER",
    "TRK_HERDR_SPACE",
    "TRK_ACTOR",
    "TRK_RUN_ID",
    "HC_TERMINAL_ID",
    "TRK_AUTHORITY_GENERATION",
    "TRK_NOW",
    CONTINUATION_ENV,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Local,
    Tailscale,
}

impl Mode {
    // Separate locks, listeners and credential stores, even in the same home.
    fn directory(self) -> &'static str {
        match self {
            Self::Local => "server",
            Self::Tailscale => "tailscale",
        }
    }

    // Reserve the high bit for operator-capable Serve. A reader-only CLI
    // must also refuse a code from a newer owner, not just vice versa.
    fn console_version(self) -> u8 {
        match self {
            Self::Local => auth::CONSOLE_VERSION,
            Self::Tailscale => auth::CONSOLE_VERSION | 0x80,
        }
    }

    fn valid_origin(self, origin: &str) -> bool {
        match self {
            Self::Local => origin
                .strip_prefix("http://127.0.0.1:")
                .and_then(|s| s.parse::<u16>().ok())
                .is_some_and(|port| port != 0),
            Self::Tailscale => tailscale::valid_origin(origin),
        }
    }

    fn tailnet_actor(self, paired: &Principal) -> Option<&str> {
        match (self, paired) {
            (Self::Tailscale, Principal::Human { actor }) => Some(actor),
            _ => None,
        }
    }
}

pub(super) fn dashboard(
    env: Env,
    renderer: &Renderer,
    checkout: Option<&Checkout>,
    no_open: bool,
    tailscale: bool,
) -> Result<Out> {
    let mode = if tailscale {
        Mode::Tailscale
    } else {
        Mode::Local
    };
    if checkout.is_none() {
        query(&env, Query::Automation {}, false).map_err(recovery)?;
    }
    let repo = checkout
        .map(|checkout| -> Result<String> {
            let id = query(
                &env,
                Query::RepositoryId {
                    checkout: checkout.clone(),
                },
                false,
            )
            .map_err(recovery)?
            .data;
            Ok(id.as_str().unwrap_or("unregistered").to_owned())
        })
        .transpose()?;
    let console = Console::new(repo, no_open, mode);
    if tailscale {
        match socket::Socket::bind(&env.loc.home.dir, mode) {
            Ok(listener) => {
                let store = open(&env)?;
                return serve(env, store, renderer, listener, Some(console));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {}
            Err(e) => return Err(e.into()),
        }
    }
    let client = Client::ensure(&env, mode)?;
    let pairing = client.pairing()?;
    let paired = Principal::paired(env.user.user.email.as_deref());
    if pairing.tailnet_actor.as_deref() != mode.tailnet_actor(&paired) {
        return Err(trk_core::Error::new(
            trk_core::Code::InvalidState,
            "unexpected dashboard principal; stop the foreground server and pair again",
        ));
    }
    console.open(pairing)?;
    Ok(Out::Silent(Value::Null))
}

pub(super) fn logs() -> Result<Out> {
    log::tail(&crate::env::tracker_home()?.dir)
}

pub(super) fn stop(force: bool, renderer: &Renderer) -> Result<Out> {
    Client::stop(
        &crate::env::tracker_home()?,
        force,
        renderer.format == crate::render::Format::Pretty || std::io::stderr().is_terminal(),
    )?;
    Ok(Out::Text("Server stopped".into(), json!({"running":false})))
}

fn open(env: &Env) -> Result<Store> {
    crate::commands::show_snapshot::check_upgrade(&env.loc.home.db).map_err(recovery)?;
    Store::open_read_only(&env.loc.home.db, env.installation_opts()?)
}

fn recovery(error: trk_core::Error) -> trk_core::Error {
    if matches!(
        error.code(),
        trk_core::Code::UnsupportedDatabase | trk_core::Code::NewerDatabase
    ) {
        error.with_hint("Check TRK_HOME. Use the matching binary to run `trk server stop` and `trk backup /path/to/copy.db`; preserve the entire home. For project storage use `trk import plan --help` offline. Do not downgrade or edit the schema.")
    } else {
        error
    }
}

pub(super) fn command(env: Env, renderer: &Renderer, cmd: &ServerCmd) -> Result<Out> {
    let home = &env.loc.home;
    let client = match cmd {
        ServerCmd::Run => {
            let store = open(&env)?;
            let listener = socket::Socket::bind(&home.dir, Mode::Local)?;
            return serve(env, store, renderer, listener, None);
        }
        ServerCmd::Start => {
            // Reject unsupported storage before creating a persistent listener.
            query(&env, Query::Automation {}, false).map_err(recovery)?;
            Some(Client::ensure(&env, Mode::Local)?)
        }
        ServerCmd::Status => Client::inspect(home)?,
        ServerCmd::Request | ServerCmd::Stop { .. } | ServerCmd::Logs => unreachable!(),
    };
    let automation = crate::commands::automation(&env).map_err(recovery)?;
    let shutdown = client.as_ref().and_then(|c| c.hello.shutdown.as_ref());
    let queue = &automation["queue"];
    let enabled = &automation["workers_enabled"];
    let origin = client.as_ref().map(|c| c.hello.origin.as_str());
    let mut text = format!(
        "Server: {}\nQueue: {} ({})\nWorkers enabled: {enabled}",
        origin.unwrap_or("stopped"),
        queue["status"]
            .as_str()
            .ok_or_else(|| client::incompatible("queue status is missing"))?,
        if queue["enabled"] == true {
            "enabled"
        } else {
            "disabled"
        }
    );
    if client.is_none() && (queue["enabled"] == true || enabled.as_u64().is_some_and(|n| n > 0)) {
        text.push_str(
            "\nLocal startup, even from a read or dashboard, resumes enabled workers and queue gates, including merges.",
        );
    }
    let mut data = json!({
        "running": client.is_some(), "origin": origin, "socket": home.dir.join("server/api.sock"),
        "binary": env!("TRK_VERSION"), "protocol": client::PROTOCOL,
        "installation": crate::env::HOME_FORMAT.trim_end(), "storage": trk_core::store::schema_version(),
        "automation": automation
    });
    if let Some(progress) = shutdown {
        let work = client::DrainWork::sample(home, progress);
        let _ = write!(
            text,
            "\nServer {}: {work}",
            if progress.force {
                "interrupting checks"
            } else {
                "draining"
            }
        );
        data["shutdown"] = json!({
            "force": progress.force, "requests": progress.requests, "store_jobs": progress.jobs,
            "worker": progress.worker, "gates": work.gates,
        });
    }
    Ok(Out::Text(text, data))
}

async fn stopping(mut shutdown: watch::Receiver<bool>) {
    let _ = shutdown.wait_for(|stop| *stop).await;
}

fn serve(
    mut env: Env,
    store: Store,
    renderer: &Renderer,
    (socket, local): (socket::Socket, std::os::unix::net::UnixListener),
    console: Option<Console>,
) -> Result<Out> {
    // The catalog's resource provider is thread-local. Keep store operations
    // here and run HTTP on its own thread; dropping the routers ends the loop.
    let mode = console.as_ref().map_or(Mode::Local, |c| c.mode);
    let paired = Principal::paired(env.user.user.email.as_deref());
    // A browser has neither an invoking pane nor the server starter's
    // authority. Clear these once, including for configured launcher children.
    env.actor = None;
    for key in CALLER_VARS {
        #[allow(
            unsafe_code,
            reason = "strip CLI authority before creating server threads"
        )]
        // SAFETY: both foreground entry points remain single-threaded until
        // the scope below. No concurrent environment readers exist here.
        unsafe {
            std::env::remove_var(key);
        };
    }
    let mut hello = Hello::new(&env, mode)?;
    // Pin a separate read-only connection for private grant issuance. Browser
    // snapshots and coordinator work can block the Reader on host operations.
    let authority = (mode == Mode::Local)
        .then(|| Store::open_read_only(&env.loc.home.db, store.opts.clone()))
        .transpose()?;
    let log = if mode == Mode::Local {
        let dir = socket
            .path
            .parent()
            .ok_or_else(|| std::io::Error::other("server socket has no parent"))?;
        let log = Log::open(dir)?;
        log.record(Event::Starting)?;
        Some(log)
    } else {
        None
    };
    let drain = Drain::new();
    let coordinator = (mode == Mode::Local)
        .then(|| workers::Coordinator::new(&env.loc.home.dir, hello.database))
        .transpose()?;
    let queue = coordinator.as_ref().map(|owner| {
        (
            env.loc.clone(),
            hello.database,
            owner.started_at.clone(),
            drain.clone(),
        )
    });
    let (reads, service, serve_requests) = reads::router(env, store, drain.clone(), coordinator);
    // Retain the owner lock until both the HTTP runtime and any executing
    // store job have finished. A client disconnect cannot cancel a commit.
    let result = std::thread::scope(|scope| {
        let path = &socket.path;
        let log = log.as_ref();
        // A gate can take minutes. Never run it on the HTTP runtime or the
        // store/worker dispatch loop. Retain the listener lock through cleanup.
        let scheduler = queue.map(|(loc, database, started, drain)| {
            scope.spawn(move || crate::check::scheduler::serve(&loc, database, &started, &drain))
        });
        let network = scope.spawn(move || {
            let result = (|| tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(async {
                    let local = UnixListener::from_std(local)?;
                    let tcp = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
                    let mut terminate = signal(SignalKind::terminate())?;
                    let mut interrupt = signal(SignalKind::interrupt())?;
                    let mut hangup = signal(SignalKind::hangup())?;
                    let shutdown = async {
                        tokio::select! {
                            _ = terminate.recv() => (),
                            _ = interrupt.recv() => (),
                            _ = hangup.recv() => (),
                            () = stopping(drain.watch()) => return,
                            () = crate::fixture_lifetime::until_ended() => {
                                drain.stop(true);
                                return;
                            }
                        }
                        drain.stop(false);
                        let mut stderr = std::io::stderr().lock();
                        let _ = writeln!(stderr, "Draining server; waiting for admitted work.");
                        if mode == Mode::Local {
                            let _ = writeln!(stderr, "To interrupt server-owned gates, run `trk server stop --force` in another terminal.");
                        }
                    };
                    tokio::pin!(shutdown);
                    let addr = tcp.local_addr()?;
                    let mut exposure = match mode {
                        Mode::Local => None,
                        Mode::Tailscale => tokio::select! {
                            serve = tailscale::Serve::start(addr) => Some(serve?),
                            () = &mut shutdown => return Ok(Out::Silent(Value::Null)),
                        },
                    };
                    let host = match &exposure {
                        Some(serve) => serve.host.clone(),
                        None => addr.to_string(),
                    };
                    let auth = Auth::new(host, mode, paired, service, hello.instance.clone());
                    hello.origin.clone_from(&auth.origin);
                    let (mut private, api) = routes(&auth, reads, hello, &drain);
                    if let Some(store) = authority {
                        private = private.merge(tracking::router(auth.grants.clone(), store));
                    }
                    let browser = assets().merge(api).merge(reads::terminal::router(auth.clone()));
                    if let Some(console) = console {
                        console.open(auth.pairing())?;
                        eprintln!("Serving this home until Ctrl-C.");
                    } else {
                        if let Some(log) = log { log.record(Event::Ready)?; }
                        renderer.emit(Out::Text(
                            format!("{}\nPrivate socket: {}", auth.origin, path.display()),
                            json!({"origin":auth.origin, "socket":path}),
                        ));
                        std::io::stdout().flush()?;
                    }
                    let (finish, finished_rx) = watch::channel(false);
                    let servers = async {
                        tokio::try_join!(
                            axum::serve(local, secure(private, auth.clone(), false, drain.clone()))
                                .with_graceful_shutdown(stopping(finished_rx.clone())).into_future(),
                            axum::serve(tcp, secure(browser, auth, true, drain.clone()))
                                .with_graceful_shutdown(stopping(finished_rx)).into_future()
                        )
                    };
                    tokio::pin!(servers);
                    tokio::select! {
                        result = &mut servers => {
                            drain.stop(result.is_err());
                            result?;
                        }
                        e = async {
                            match &mut exposure {
                                Some(serve) => serve.watch().await,
                                None => std::future::pending().await,
                            }
                        } => {
                            drain.stop(true);
                            return Err(e);
                        }
                        () = shutdown => {
                            let finished = async {
                                loop {
                                    if scheduler.as_ref().is_none_or(std::thread::ScopedJoinHandle::is_finished)
                                        && drain.settled(crate::fixture_lifetime::ended())
                                    {
                                        break;
                                    }
                                    tokio::time::sleep(Duration::from_millis(50)).await;
                                }
                            };
                            // Retain private control while the queue, worker dispatch
                            // and admitted requests finish. Idle HTTP connections and
                            // sockets not reading their replies aren't application work.
                            tokio::select! {
                                result = &mut servers => { result?; }
                                () = finished => {
                                    finish.send_replace(true);
                                    if let Ok(result) = tokio::time::timeout(Duration::from_secs(2), servers).await {
                                        result?;
                                    }
                                }
                                () = crate::fixture_lifetime::until_ended(), if !crate::fixture_lifetime::ended() => {
                                    drain.stop(true);
                                    // The enclosing scope still joins store and gate work.
                                }
                            }
                        },
                    }
                    Ok(Out::Silent(Value::Null))
                }))();
            drain.stop(result.is_err());
            result
        });
        serve_requests();
        network
            .join()
            .map_err(|_| trk_core::Error::new(trk_core::Code::Internal, "HTTP thread panicked"))?
    });
    if let Some(log) = log {
        log.record(if result.is_ok() {
            Event::Stopped
        } else {
            Event::Failed
        })?;
    }
    result
}

fn routes(auth: &Auth, reads: Router, hello: Hello, drain: &Drain) -> (Router, Router) {
    let instance = hello.instance.clone();
    let state = drain.clone();
    let bootstrap = Router::new()
        .route(
            drain::IDENTITY,
            get(move || {
                let mut hello = hello.clone();
                if state.stopping() {
                    hello.shutdown = Some(state.progress());
                }
                async move { axum::Json(hello) }
            }),
        )
        .route("/api/v1/bootstrap", post(auth::bootstrap))
        .with_state(auth.clone());
    // Both origins serve exactly the same authenticated browser API. Only
    // the local private socket also supports direct API calls.
    let api = Router::new()
        .route(
            "/api/v1/session",
            post(auth::exchange)
                .get(auth::identity)
                .delete(auth::logout),
        )
        .route("/api/v1/agent-sessions/{id}", delete(auth::revoke))
        .route("/api/v1/operations", post(reads::operation))
        .route("/api/v1/catalog", post(reads::catalog))
        .route("/api/v1/preview", post(reads::preview))
        .with_state(auth.clone())
        .merge(reads);
    let private = match auth.mode {
        Mode::Local => {
            let mut private = bootstrap.merge(api.clone());
            for (path, force) in [(drain::STOP, false), (drain::FORCE, true)] {
                let state = drain.clone();
                let instance = instance.clone();
                private = private.route(
                    path,
                    post(
                        move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                            let state = state.clone();
                            let instance = instance.clone();
                            async move {
                                if !body.is_empty() {
                                    return Err(axum::http::StatusCode::BAD_REQUEST);
                                }
                                // A task cannot wait for the instance that is waiting
                                // for it. Validate the capability at this owner; a
                                // session with an expired inherited token may stop it.
                                if state.active_continuation(&headers).is_some() {
                                    return Err(axum::http::StatusCode::CONFLICT);
                                }
                                state.stop(force);
                                state.wait_for_gate_reservation().await;
                                Ok(axum::Json(instance))
                            }
                        },
                    ),
                );
            }
            private
        }
        Mode::Tailscale => bootstrap,
    };
    (
        private,
        api.route("/api/v1/session/activity", post(auth::activity)),
    )
}

fn assets() -> Router {
    Router::new()
        .route(
            "/",
            get(async || {
                Html(
                    include_str!("../../../web/index.html")
                        .replace("__TRK_VERSION__", env!("TRK_VERSION")),
                )
            }),
        )
        .route(
            "/console.css",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("../../../web/console.css"),
                )
            }),
        )
        .route(
            "/console.js",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../../../web/console.js"),
                )
            }),
        )
        .route(
            "/terminal-worker.js",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../../../web/terminal-worker.js"),
                )
            }),
        )
        .route(
            "/ghostty-vt.wasm",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "application/wasm")],
                    include_bytes!("../../../web/vendor/ghostty-vt-1.1.0-small.wasm").as_slice(),
                )
            }),
        )
}

fn secure(router: Router, auth: Auth, browser: bool, drain: Drain) -> Router {
    router
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(from_fn_with_state((auth, browser), auth::guard))
        .layer(from_fn_with_state((drain, browser), drain::intake))
        .layer(from_fn(auth::headers))
}
