use std::{io, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use axum::{
    Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use rex_protocol::{
    ClientInfo, ControlClient, DataEvent, DataStream, Endpoint, TERMINAL_SUBPROTOCOL,
    stream::{RexMessage, TerminalDemux, TerminalItem},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{net::TcpListener, time::timeout};

// Only the parent process supplies the new fixture IDs, never the browser.
#[derive(Deserialize)]
struct Fixture {
    session: String,
    block: String,
    secret: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Input {
    Key(Value),
    Paste(String),
    Resize { cols: u16, rows: u16, take: bool },
    Detach,
}

#[tokio::main]
async fn main() -> Result<()> {
    let fixture: Fixture = serde_json::from_reader(io::stdin())?;
    ensure!(fixture.secret.len() == 64);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?.to_string();
    println!("http://{address}");
    let app = Router::new()
        .route("/", get(async || Html(include_str!("index.html"))))
        .route(
            "/view.js",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("view.js"),
                )
            }),
        )
        .route(
            "/vt.wasm",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "application/wasm")],
                    include_bytes!("vt.wasm").as_slice(),
                )
            }),
        )
        .route("/terminal", get(upgrade))
        .with_state(Arc::new((address, fixture)));
    axum::serve(listener, app).await?;
    Ok(())
}

async fn upgrade(
    State(state): State<Arc<(String, Fixture)>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let address = &state.0;
    let origin = format!("http://{address}");
    if headers.get(header::HOST) != Some(&address.parse().unwrap())
        || headers.get(header::ORIGIN) != Some(&origin.parse().unwrap())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.max_message_size(4096)
        .on_upgrade(move |mut ws| async move {
            let fixture = &state.1;
            let first = timeout(Duration::from_secs(3), ws.recv()).await;
            if !matches!(first, Ok(Some(Ok(Message::Text(key)))) if key.as_str() == fixture.secret)
            {
                let _ = ws.send(Message::Close(None)).await;
                return;
            }
            if let Err(err) = relay(&mut ws, fixture).await {
                eprintln!("terminal relay: {err:#}");
            }
            let _ = ws.send(Message::Close(None)).await;
        })
}

async fn relay(ws: &mut WebSocket, fixture: &Fixture) -> Result<()> {
    let Fixture { session, block, .. } = fixture;
    let endpoint = Endpoint::Unix(std::env::current_dir()?.join("s"));
    let info = ClientInfo {
        kind: "app".into(),
        platform: std::env::consts::OS.into(),
        name: "terminal-trial".into(),
        version: "0".into(),
        label: None,
    };
    let connection = ControlClient::connect(&endpoint, &info, None).await?;
    let client = connection.client;
    let id = connection.welcome.client.context("no client identity")?.id;
    println!("attached API {}", client.api_revision());
    client
        .request("session.attach", json!({"session_id":session}))
        .await?;
    let ticket = client
        .request(
            "data.connect",
            json!({
                "session_id":session, "block_id":block, "data_ref_id":"terminal",
                "subprotocol":TERMINAL_SUBPROTOCOL
            }),
        )
        .await?;
    let mut data = DataStream::open(
        endpoint,
        ticket.payload["ticket"].as_str().context("no ticket")?,
        TERMINAL_SUBPROTOCOL,
    );
    let Some(DataEvent::Started { nonce }) = data.events.recv().await else {
        bail!("terminal data handshake failed");
    };
    let mut demux = TerminalDemux::new(nonce);
    let mut items = Vec::new();
    let mut snapshot = false;
    loop {
        tokio::select! {
            event = data.events.recv() => {
                let Some(DataEvent::Bytes(bytes)) = event else { bail!("stream ended: {event:?}") };
                demux.push(&bytes, &mut items)?;
                for item in items.drain(..) {
                    // First binary message is exactly one complete GHOSTSNP. Subsequent
                    // binary messages are VT bytes, with ordered resize notifications.
                    let msg = match item {
                        TerminalItem::Snapshot(bytes) => {
                            ensure!(!snapshot);
                            snapshot = true;
                            Message::Binary(bytes.into())
                        }
                        TerminalItem::Output(bytes) => {
                            ensure!(snapshot, "output before snapshot");
                            Message::Binary(bytes.into())
                        }
                        TerminalItem::Message(RexMessage::Resize(r)) => {
                            Message::Text(json!({"size":[r.cols,r.rows,r.cell_width_px,r.cell_height_px]}).to_string().into())
                        }
                        // The fixture uses explicit truecolor, not theme changes.
                        TerminalItem::Message(RexMessage::Theme(_)) => continue,
                        TerminalItem::Message(other) => bail!("unexpected stream message: {other:?}"),
                    };
                    ws.send(msg).await?;
                }
            }
            packet = ws.recv() => {
                let Some(Ok(Message::Text(text))) = packet else { return Ok(()) };
                ensure!(snapshot);
                match serde_json::from_str(&text)? {
                    Input::Detach => return Ok(()),
                    Input::Key(key) => {
                        client.request("client.key", json!({"session_id":session,"block_id":block,"key":key})).await?;
                    }
                    Input::Paste(text) => {
                        client.request("block.event", json!({"session_id":session,"block_id":block,
                            "event":{"type":"paste","payload":{"text":text}}})).await?;
                    }
                    Input::Resize { cols, rows, take } => {
                        ensure!((60..=120).contains(&cols) && (16..=48).contains(&rows));
                        let mode = if take { "take" } else { "request" };
                        let claim = client.request("session.own_block", json!({
                            "session_id":session,"block_ids":[block],"mode":mode
                        })).await?;
                        let mine = claim.payload["blocks"][0]["owner"] == id;
                        let result = client.call_block::<Value>("com.superlogical.terminal.resize", session, block,
                            json!({"columns":cols,"rows":rows})).await;
                        let status = match result {
                            Ok(_) => json!("ok"),
                            Err(err) if !mine => json!(err.code().context("resize transport failure")?),
                            Err(err) => return Err(err.into()),
                        };
                        ws.send(Message::Text(json!({"mine":mine,"resize":status}).to_string().into())).await?;
                    }
                }
            }
        }
    }
}
