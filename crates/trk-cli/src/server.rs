//! Foreground local API or isolated tailnet console. No automation lifecycle actions.

mod auth;
mod console;
mod reads;
mod socket;
mod tailscale;

use std::io::Write;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::header;
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::Html;
use axum::routing::{delete, get, post};
use serde_json::{Value, json};
use tokio::net::{TcpListener, UnixListener};
use tokio::signal::unix::{SignalKind, signal};
use trk_app::operations::Principal;
use trk_core::repository::Checkout;
use trk_core::{Result, Store};

use crate::env::Env;
use crate::render::{Out, Renderer};
use auth::Auth;
use console::Console;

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
    let store = Store::open_read_only(&env.loc.home.db, env.installation_opts()?)?;
    let mode = if tailscale {
        Mode::Tailscale
    } else {
        Mode::Local
    };
    let console = Console::new(&store, checkout, no_open, mode)?;
    match socket::Socket::bind(&env.loc.home.dir, mode) {
        Ok(listener) => serve(env, store, renderer, listener, Some(console)),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            let paired = Principal::paired(env.user.user.email.as_deref());
            console.reuse(&env.loc.home.dir, mode.tailnet_actor(&paired))?;
            Ok(Out::Silent(Value::Null))
        }
        Err(e) => Err(e.into()),
    }
}

pub(super) fn run(env: Env, renderer: &Renderer) -> Result<Out> {
    let listener = socket::Socket::bind(&env.loc.home.dir, Mode::Local)?;
    let store = Store::open_read_only(&env.loc.home.db, env.installation_opts()?)?;
    serve(env, store, renderer, listener, None)
}

fn serve(
    env: Env,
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
    // SAFETY: both foreground entry points are single-threaded until scope.spawn
    // below. This process serves until exit; it never returns to CLI dispatch.
    for key in [
        "REX_BLOCK",
        "REX_CLIENT",
        "REX_SERVER",
        "TRK_HERDR_SPACE",
        "TRK_ACTOR",
        "TRK_RUN_ID",
        "HC_TERMINAL_ID",
        "TRK_AUTHORITY_GENERATION",
        "TRK_NOW",
    ] {
        unsafe { std::env::remove_var(key) };
    }
    let (reads, service, serve_requests) = reads::router(env, store);
    std::thread::scope(|scope| {
        let network = scope.spawn(move || {
            tokio::runtime::Builder::new_current_thread()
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
                        }
                    };
                    tokio::pin!(shutdown);
                    let addr = tcp.local_addr()?;
                    let mut exposure = match mode {
                        Mode::Local => None,
                        Mode::Tailscale => tokio::select! {
                            serve = tailscale::Serve::start(addr) => Some(serve?),
                            _ = &mut shutdown => return Ok(Out::Silent(Value::Null)),
                        },
                    };
                    let host = match &exposure {
                        Some(serve) => serve.host.clone(),
                        None => addr.to_string(),
                    };
                    let auth = Auth::new(host, mode, paired, service);
                    let (private, api) = routes(&auth, reads);
                    let browser = assets().merge(api);
                    if let Some(console) = console {
                        console.open(auth.pairing())?;
                        eprintln!("Serving this home until Ctrl-C.");
                    } else {
                        renderer.emit(Out::Text(
                            format!("{}\nPrivate socket: {}", auth.origin, socket.path.display()),
                            json!({"origin":auth.origin, "socket":socket.path}),
                        ));
                        std::io::stdout().flush()?;
                    }
                    tokio::select! {
                        result = axum::serve(local, secure(private, auth.clone(), false)) => result?,
                        result = axum::serve(tcp, secure(browser, auth, true)) => result?,
                        e = async {
                            match &mut exposure {
                                Some(serve) => serve.watch().await,
                                None => std::future::pending().await,
                            }
                        } => return Err(e),
                        _ = shutdown => (),
                    }
                    Ok(Out::Silent(Value::Null))
                })
        });
        serve_requests();
        network.join().expect("HTTP thread panicked")
    })
}

fn routes(auth: &Auth, reads: Router) -> (Router, Router) {
    let bootstrap = Router::new()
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
        Mode::Local => bootstrap.merge(api.clone()),
        Mode::Tailscale => bootstrap,
    };
    (private, api)
}

fn assets() -> Router {
    Router::new()
        .route(
            "/",
            get(async || Html(include_str!("../../../web/index.html"))),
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
}

fn secure(router: Router, auth: Auth, browser: bool) -> Router {
    router
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(from_fn_with_state((auth, browser), auth::guard))
        .layer(from_fn(auth::headers))
}
