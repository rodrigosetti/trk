//! Foreground read service. No queue, worker or installation lifecycle actions.

mod auth;
mod reads;
mod socket;

use std::io::Write;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::header;
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::Html;
use axum::routing::{get, post};
use serde_json::{Value, json};
use tokio::net::{TcpListener, UnixListener};
use tokio::signal::unix::{SignalKind, signal};
use trk_core::{Result, Store};

use crate::env::Env;
use crate::render::{Out, Renderer};
use auth::Auth;

pub(super) fn run(env: Env, renderer: &Renderer) -> Result<Out> {
    let (socket, local) = socket::Socket::bind(&env.loc.home.dir)?;
    let store = Store::open_read_only(&env.loc.home.db, env.store_opts()?)?;
    // The catalog's resource provider is thread-local. Keep reads here and
    // run HTTP on its own thread; dropping the routers ends the read loop.
    let (reads, serve_reads) = reads::router(env, store);
    std::thread::scope(|scope| {
        let network = scope.spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(async {
                    let local = UnixListener::from_std(local)?;
                    let tcp = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
                    let auth = Auth::new(tcp.local_addr()?.to_string());
                    let private = Router::new()
                        .route("/api/v1/bootstrap", post(auth::bootstrap))
                        .with_state(auth.clone())
                        .merge(reads.clone());
                    let browser = Router::new()
                        .route("/api/v1/session", post(auth::exchange))
                        .route("/", get(async || Html(include_str!("server/pair.html"))))
                        .route(
                            "/pair.js",
                            get(async || {
                                (
                                    [(header::CONTENT_TYPE, "text/javascript")],
                                    include_str!("server/pair.js"),
                                )
                            }),
                        )
                        .with_state(auth.clone())
                        .merge(reads);
                    let mut terminate = signal(SignalKind::terminate())?;
                    let mut interrupt = signal(SignalKind::interrupt())?;
                    renderer.emit(Out::Text(
                        format!("{}\nPrivate socket: {}", auth.origin, socket.path.display()),
                        json!({"origin":auth.origin, "socket":socket.path}),
                    ));
                    std::io::stdout().flush()?;
                    tokio::select! {
                        result = axum::serve(local, secure(private, None)) => result?,
                        result = axum::serve(tcp, secure(browser, Some(auth))) => result?,
                        _ = terminate.recv() => (),
                        _ = interrupt.recv() => (),
                    }
                    Ok(Out::Silent(Value::Null))
                })
        });
        serve_reads();
        network.join().expect("HTTP thread panicked")
    })
}

fn secure(router: Router, browser: Option<Auth>) -> Router {
    router
        .layer(DefaultBodyLimit::max(1024))
        .layer(from_fn_with_state(browser, auth::guard))
        .layer(from_fn(auth::headers))
}
