//! The API 31 subset qualified with rex-gnome a189bad7. One in-flight
//! request, no event queue, reconnect token, automatic resume or network URL.
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

use axum::body::Bytes;
use data_encoding::BASE64URL_NOPAD;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::UnixStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::{
    CloseFrame, WebSocketConfig, frame::coding::CloseCode,
};
use tokio_tungstenite::{WebSocketStream, client_async_with_config};
use trk_core::rex::RexRun;

use super::{Attempt, End, Result, input::Input, stream::TerminalDemux};

const CONTROL: &str = "rex.control.v1";
const DATA: &str = "rex.data.terminal.v1";
type Socket = WebSocketStream<UnixStream>;

fn identity(path: &Path) -> Result<(u64, u64)> {
    let meta = std::fs::metadata(path).map_err(|_| End::Unavailable)?;
    if !meta.file_type().is_socket() {
        return Err(End::Unavailable);
    }
    Ok((meta.dev(), meta.ino()))
}

async fn open(path: &Path, route: &str, protocol: &'static str, limit: usize) -> Result<Socket> {
    let stream = UnixStream::connect(path)
        .await
        .map_err(|_| End::Unavailable)?;
    let mut request = route.into_client_request().map_err(|_| End::Incompatible)?;
    request
        .headers_mut()
        .insert("sec-websocket-protocol", HeaderValue::from_static(protocol));
    let config = WebSocketConfig::default()
        .max_message_size(Some(limit))
        .max_frame_size(Some(limit))
        .write_buffer_size(0)
        .max_write_buffer_size(128 * 1024);
    let (socket, response) = client_async_with_config(request, stream, Some(config))
        .await
        .map_err(|_| End::Incompatible)?;
    if response
        .headers()
        .get("sec-websocket-protocol")
        .is_none_or(|p| p != protocol)
    {
        return Err(End::Incompatible);
    }
    Ok(socket)
}

async fn next(socket: &mut Socket) -> Result<Message> {
    loop {
        match socket.next().await {
            Some(Ok(Message::Ping(_))) => socket.flush().await.map_err(|_| End::Unavailable)?,
            Some(Ok(Message::Pong(_))) => (),
            Some(Ok(Message::Close(_)) | Err(_)) | None => return Err(End::Unavailable),
            Some(Ok(msg)) => return Ok(msg),
        }
    }
}

pub(super) async fn receive(socket: &mut Socket) -> Result<Bytes> {
    match next(socket).await? {
        Message::Binary(bytes) => Ok(bytes),
        _ => Err(End::Incompatible),
    }
}

pub(super) async fn close(socket: &mut Socket) {
    let _ = socket
        .close(Some(CloseFrame {
            code: CloseCode::Normal,
            reason: "".into(),
        }))
        .await;
}

async fn read_json(socket: &mut Socket) -> Result<Value> {
    let Message::Text(text) = next(socket).await? else {
        return Err(End::Incompatible);
    };
    serde_json::from_str(&text).map_err(|_| End::Incompatible)
}

pub(super) struct Control {
    pub record: RexRun,
    path: PathBuf,
    inode: (u64, u64),
    client: String,
    block: String,
    session: String,
    socket: Socket,
    seq: u64,
}

impl Control {
    pub(super) async fn connect(record: RexRun, block: String) -> Result<Self> {
        let encoded = record
            .endpoint
            .strip_prefix("unix://")
            .ok_or(End::Unavailable)?;
        let path = PathBuf::from(
            percent_encoding::percent_decode_str(encoded)
                .decode_utf8()
                .map_err(|_| End::Unavailable)?
                .as_ref(),
        );
        let inode = identity(&path)?;
        let mut socket = open(
            &path,
            "ws://localhost/api/control",
            CONTROL,
            4 * 1024 * 1024,
        )
        .await?;
        let hello = json!({"type":"hello","api_revision":31,"api_min_revision":31,
            "client":{"kind":"app","platform":std::env::consts::OS,"name":"trk","version":env!("CARGO_PKG_VERSION")}});
        socket
            .send(Message::text(hello.to_string()))
            .await
            .map_err(|_| End::Unavailable)?;
        let welcome = read_json(&mut socket).await?;
        if welcome["protocol"] != CONTROL
            || welcome["api_revision"] != 31
            || welcome["client"]["resumed"] == true
        {
            return Err(End::Incompatible);
        }
        let client = welcome["client"]["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or(End::Incompatible)?
            .to_owned();
        let mut control = Self {
            record,
            client,
            path,
            inode,
            socket,
            seq: 0,
            session: String::new(),
            block,
        };
        let peer = control.call("server.whoami", json!({})).await?;
        let status = control.call("server.status", json!({})).await?;
        if peer["principal"]["kind"] != "peer"
            || peer["principal"]["transport"] != "unix"
            || status["host_id"] != control.record.host_id
            || status["instance_id"] != control.record.instance_id
            || !status["listeners"].as_array().is_some_and(|ls| {
                ls.iter()
                    .any(|l| l["transport"] == "unix" && l["endpoint"] == control.record.endpoint)
            })
        {
            return Err(End::Unavailable);
        }
        control.session = control.resolve().await?;
        Ok(control)
    }

    async fn call(&mut self, method: &'static str, payload: Value) -> Result<Value> {
        self.seq += 1;
        let id = self.seq.to_string();
        let request = json!({"id":id,"type":"request","method":method,"payload":payload});
        self.socket
            .send(Message::text(request.to_string()))
            .await
            .map_err(|_| End::Unavailable)?;
        loop {
            let mut reply = read_json(&mut self.socket).await?;
            if reply["type"] == "event" {
                continue;
            }
            if reply["type"] != "response" || reply["id"] != id {
                return Err(End::Incompatible);
            }
            if !reply["error"].is_null() {
                return Err(End::Unavailable);
            }
            return Ok(reply["payload"].take());
        }
    }

    async fn resolve(&mut self) -> Result<String> {
        let reply = self
            .call(
                "target.resolve",
                json!({"kinds":["block"],"queries":[self.block]}),
            )
            .await?;
        let (session, _) = crate::rex::resolved_block(&reply, &self.block)
            .ok()
            .flatten()
            .ok_or(End::Unavailable)?;
        Ok(session)
    }

    pub(super) async fn check(&mut self) -> Result<()> {
        if self.resolve().await? != self.session || identity(&self.path)? != self.inode {
            return Err(End::Unavailable);
        }
        Ok(())
    }

    pub(super) async fn attach(&mut self) -> Result<(Socket, TerminalDemux)> {
        self.call("session.attach", json!({"session_id":self.session}))
            .await?;
        // Rex only permits describe_block after session.attach. Availability
        // probes resolve the full registered block without attaching a client.
        let description = self
            .call(
                "session.describe_block",
                json!({"session_id":self.session,"block_id":self.block}),
            )
            .await?;
        let pane = &description["block"];
        if pane["block_id"] != self.block
            || pane["host_id"] != self.record.host_id
            || pane["flavor"] != "com.superlogical.terminal.shell"
        {
            return Err(End::Unavailable);
        }
        let ticket = self
            .call(
                "data.connect",
                json!({"session_id":self.session,"block_id":self.block,
            "data_ref_id":"terminal","subprotocol":DATA}),
            )
            .await?;
        let ticket = ticket["ticket"]
            .as_str()
            .ok_or(End::Incompatible)?
            .trim_end_matches('=');
        let mut hello = [0u8; 17];
        hello[0] = 1;
        if ticket.len() != 22
            || BASE64URL_NOPAD
                .decode_mut(ticket.as_bytes(), &mut hello[1..])
                .is_err()
        {
            return Err(End::Incompatible);
        }
        let mut data = open(&self.path, "ws://localhost/api/data", DATA, 65536).await?;
        if identity(&self.path)? != self.inode {
            return Err(End::Unavailable);
        }
        data.send(Message::binary(hello.to_vec()))
            .await
            .map_err(|_| End::Unavailable)?;
        let welcome = receive(&mut data).await?;
        if welcome.len() != 32 || welcome[0] != 0x81 {
            return Err(End::Incompatible);
        }
        let nonce = u64::from_le_bytes(welcome[24..].try_into().map_err(|_| End::Incompatible)?);
        Ok((data, TerminalDemux::new(nonce, self.client.clone())))
    }

    pub(super) async fn input(&mut self, attempt: &Attempt, input: Input) -> Result<()> {
        match input {
            Input::Resize { cols, rows } => {
                let result = self
                    .call(
                        "session.own_block",
                        json!({"session_id":self.session,"block_ids":[self.block],"mode":"take"}),
                    )
                    .await?;
                let owners = &result["blocks"];
                if owners.as_array().is_none_or(|a| a.len() != 1)
                    || owners[0]["block_id"] != self.block
                    || owners[0]["owner"] != self.client
                {
                    return Err(End::Unavailable);
                }
                attempt.check(self).await?;
                self.call(
                    "com.superlogical.terminal.resize",
                    json!({"session_id":self.session,"block_id":self.block,
                    "args":{"columns":cols,"rows":rows}}),
                )
                .await?;
            }
            Input::Release => {
                self.call(
                    "session.disown_block",
                    json!({"session_id":self.session,"block_ids":[self.block]}),
                )
                .await?;
            }
            Input::Key(_) | Input::Paste(_) => {
                if input.is_activity() {
                    attempt.session.record_activity().map_err(|_| End::Auth)?;
                }
                // client.key invokes server Lua bindings before reaching the terminal.
                self.call(
                    "block.event",
                    json!({"session_id":self.session,"block_id":self.block,"event":input.event()}),
                )
                .await?;
            }
            Input::Detach => unreachable!(),
        }
        Ok(())
    }

    pub(super) async fn close(&mut self) {
        close(&mut self.socket).await;
    }
}
