use super::*;
use std::time::Duration;
use tokio_tungstenite::tungstenite::{self as ws, Message, client::IntoClientRequest};
use trk_core::rex::RexTarget;

const PROTOCOL: &str = "trk.terminal.v1";
type Client = ws::WebSocket<TcpStream>;

fn connect(
    origin: &str,
    host: &str,
    from: &str,
    protocol: &str,
    suffix: &str,
) -> Result<Client, u16> {
    let addr = origin.strip_prefix("http://").unwrap();
    let tcp = TcpStream::connect(addr).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut req = format!("ws://{addr}/api/v1/terminal{suffix}")
        .into_client_request()
        .unwrap();
    req.headers_mut().insert("host", host.parse().unwrap());
    if !from.is_empty() {
        req.headers_mut().insert("origin", from.parse().unwrap());
    }
    req.headers_mut()
        .insert("sec-websocket-protocol", protocol.parse().unwrap());
    match ws::client(req, tcp) {
        Ok((socket, response)) => {
            assert_eq!(response.headers()["sec-websocket-protocol"], PROTOCOL);
            Ok(socket)
        }
        Err(ws::HandshakeError::Failure(ws::Error::Http(resp))) => Err(resp.status().as_u16()),
        _ => panic!("failed upgrade"),
    }
}

fn send(ws: &mut Client, input: &Value) {
    assert!(ws.send(Message::text(input.to_string())).is_ok());
}

fn handshake(origin: &str, token: &str, mut target: Value) -> Client {
    let mut client = connect(origin, &origin[7..], origin, PROTOCOL, "").unwrap();
    target["token"] = token.into();
    send(&mut client, &target);
    client
}

#[track_caller]
fn closed(ws: &mut Client, code: u16) {
    match ws.read() {
        Ok(Message::Close(Some(frame))) => assert_eq!(u16::from(frame.code), code),
        _ => panic!("expected close {code}, not stream data"),
    }
}

fn available(e: &Fixture, origin: &str, token: &str, target: &Value, status: u16) -> Value {
    request(
        curl(e, origin, "terminal/availability").args([
            "-H",
            &format!("Origin: {origin}"),
            "--json",
            &target.to_string(),
        ]),
        token,
        status,
    )
}

#[test]
fn browser_only_exact_origin_pairing_and_closed_target_shape() {
    let e = setup();
    let (_store, run) = managed(&e);
    let (_server, origin) = serve(&e);
    let host = &origin[7..];
    for (host, from, proto, suffix) in [
        (host, "", PROTOCOL, ""),
        (host, "https://other.invalid", PROTOCOL, ""),
        ("wrong.invalid", &origin, PROTOCOL, ""),
        (host, &origin, "trk.terminal.v2", ""),
        (host, &origin, PROTOCOL, "?target=other"),
    ] {
        assert!(matches!(
            connect(&origin, host, from, proto, suffix),
            Err(403)
        ));
    }
    let owner = human(&e, &origin);
    let target = json!({"issue":ISSUE,"run_id":run,"generation":1});
    let delegated = operation(
        &e,
        &owner,
        &key(),
        &json!({"delegate":{"run_id":run,"generation":1}}),
        200,
    );
    let agent = delegated["token"].as_str().unwrap();
    available(&e, &origin, agent, &target, 403);
    closed(&mut handshake(&origin, agent, target.clone()), 4403);
    closed(&mut handshake(&origin, "", target.clone()), 4401);
    assert_eq!(
        available(&e, &origin, &owner, &target, 200),
        json!({"available":false})
    );
    closed(&mut handshake(&origin, &owner, target.clone()), 4409);
    for field in ["endpoint", "session_id", "block_id", "method", "command"] {
        let mut forged = target.clone();
        forged[field] = "other".into();
        available(&e, &origin, &owner, &forged, 422);
        closed(&mut handshake(&origin, &owner, forged), 4400);
    }
    let mut oversized = connect(&origin, host, &origin, PROTOCOL, "").unwrap();
    oversized.send(Message::text("x".repeat(32769))).unwrap();
    closed(&mut oversized, 4401);
    let mut idle = connect(&origin, host, &origin, PROTOCOL, "").unwrap();
    let _others: Vec<_> = (0..7)
        .map(|_| connect(&origin, host, &origin, PROTOCOL, "").unwrap())
        .collect();
    assert!(matches!(
        connect(&origin, host, &origin, PROTOCOL, ""),
        Err(503)
    ));
    closed(&mut idle, 4408);
}

pub(super) fn reader(e: &Fixture, origin: &str, token: &str) {
    let target = json!({"issue":ISSUE,"run_id":"unknown","generation":1});
    available(e, origin, token, &target, 403);
    closed(&mut handshake(origin, token, target), 4403);
}

pub(in crate::server) fn remote(target: &str, host: &str, origin: &str, token: &str, local: &str) {
    assert!(matches!(
        connect(target, host, local, PROTOCOL, ""),
        Err(403)
    ));
    let mut socket = connect(target, host, origin, PROTOCOL, "").unwrap();
    send(
        &mut socket,
        &json!({"issue":ISSUE,"run_id":"unknown","generation":1,"token":token}),
    );
    closed(&mut socket, 4409);
}

fn record(e: &Fixture, target: &RexTarget, block: &str, registered: bool) -> (Store, Value) {
    let mut store = Store::open(
        &e.root.join("tracker/trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    let run = store
        .write(AGENT, false, |c| {
            let claim = c.claim(
                ISSUE,
                ClaimOpts {
                    agent: Some("implementer".into()),
                    launcher: Some("custom-rex".into()),
                    host: trk_core::system::hostname().map(str::to_owned),
                    ..Default::default()
                },
            )?;
            let run = c.prepare_run(claim.id, trk_core::run::RunOpts::default())?;
            c.run_phase(&run.id, "launching")?;
            c.rex_prepare(&run.id, target, e.root.to_str().unwrap())?;
            if registered {
                c.rex_register(&run.id, block)?;
                c.rex_started(&run.id)?;
            } else {
                c.rex_record_reply(
                    &run.id,
                    "window:aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                    block,
                )?;
            }
            Ok(run.id)
        })
        .unwrap();
    (store, json!({"issue":ISSUE,"run_id":run,"generation":1}))
}

#[test]
fn unregistered_missing_or_remote_rex_never_falls_back() {
    for (registered, endpoint) in [
        (false, "unix:///absent"),
        (true, "unix:///absent"),
        (true, "https://other.invalid"),
    ] {
        let e = setup();
        let (_, target) = record(
            &e,
            &RexTarget {
                endpoint: endpoint.into(),
                host_id: "host".into(),
                instance_id: "instance".into(),
                session_id: TARGET.into(),
            },
            CALLER,
            registered,
        );
        let (_server, origin) = serve(&e);
        let token = human(&e, &origin);
        assert_eq!(
            available(&e, &origin, &token, &target, 200),
            json!({"available":false})
        );
        closed(&mut handshake(&origin, &token, target), 4409);
    }
}

// Opt-in only. No implicit endpoint, daemon, user config, login shell or agent.
fn daemon(e: &Fixture, endpoint: &str) -> Process {
    fs::write(e.root.join("init.lua"), "").unwrap();
    let server = Process(
        e.command("rex", &e.root)
            .args([
                "--autostart=false",
                "server",
                "run",
                "--listen",
                endpoint,
                "--config",
                "init.lua",
                "--state-dir",
                "state",
                "--restore=false",
                "--no-fs",
                "--log-level",
                "error",
            ])
            .spawn()
            .unwrap(),
    );
    wait_file(e, "r s");
    server
}

fn wait_file(e: &Fixture, name: &str) {
    for _ in 0..200 {
        if e.root.join(name).exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("missing fixture file: {name}");
}

#[track_caller]
fn attach(origin: &str, token: &str, target: &Value) -> Client {
    let mut ws = handshake(origin, token, target.clone());
    match ws.read().unwrap() {
        Message::Binary(b) => assert!(b.starts_with(b"GHOSTSNP\x01\x00") && b.len() > 20),
        Message::Close(frame) => panic!("attach refused: {frame:?}"),
        _ => panic!("missing snapshot"),
    }
    size(&mut ws, None);
    ws
}

fn size(ws: &mut Client, expected: Option<(u16, u16, bool)>) {
    loop {
        let Message::Text(frame) = ws.read().unwrap() else {
            panic!("missing size")
        };
        let v: Value = serde_json::from_str(&frame).unwrap();
        if let Some(size) = v["size"].as_array()
            && expected.is_none_or(|(x, y, mine)| size[0] == x && size[1] == y && v["mine"] == mine)
        {
            return;
        }
    }
}

fn rex(e: &Fixture, endpoint: &str, args: &[&str]) -> Value {
    let output = e
        .command("rex", &e.root)
        .args(["--autostart=false", "-S", endpoint])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice::<Value>(&output.stdout).unwrap()
}

fn shell(e: &Fixture, endpoint: &str) -> (Value, RexTarget) {
    fs::write(
        e.root.join("fixture.py"),
        include_str!("../../../../../scripts/rex-terminal/fixture.py"),
    )
    .unwrap();
    let created = rex(
        e,
        endpoint,
        &[
            "new",
            "trial",
            "--shell=none",
            "--json",
            "-c",
            e.root.to_str().unwrap(),
            "--",
            "/usr/bin/python3",
            "-I",
            "fixture.py",
        ],
    );
    wait_file(e, "ready");
    let info = rex(e, endpoint, &["whoami", "--json"]);
    let pin = RexTarget {
        endpoint: endpoint.into(),
        host_id: info["host_id"].as_str().unwrap().into(),
        instance_id: info["instance_id"].as_str().unwrap().into(),
        session_id: created["session_id"].as_str().unwrap().into(),
    };
    (created, pin)
}

#[test]
#[ignore = "needs Rex, /usr/bin/python3 and web's Playwright Chromium and WebKit"]
fn isolated_terminal_browser() {
    let e = setup();
    let endpoint = format!("unix://{}/r%20s", e.root.display());
    let server = daemon(&e, &endpoint);
    fs::write(e.root.join("long-history"), "").unwrap();
    let (created, pin) = shell(&e, &endpoint);
    let block = created["initial_windows"][0]["block_ids"][0]
        .as_str()
        .unwrap();
    let (mut store, target) = record(&e, &pin, block, true);
    let (_server, origin) = serve(&e);
    let legacy = setup();
    let (_, legacy_id) = managed(&legacy);
    let (_legacy, legacy_origin) = serve(&legacy);
    let reader = setup();
    fs::write(
        reader.root.join("tracker/config.toml"),
        "schema = 2\nuse = 'std.compositions.local'\n[imports]\nstd = 'builtin:standard@1'\n",
    )
    .unwrap();
    let (_reader, reader_origin) = serve(&reader);
    let before = local(&e, "issues/00001");
    let mut cmd = e.command("node", &e.root);
    if let Some(path) = std::env::var_os("PLAYWRIGHT_BROWSERS_PATH") {
        cmd.env("PLAYWRIGHT_BROWSERS_PATH", path);
    }
    let mut browser = Process(
        cmd.arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../web/terminal-smoke.mjs"
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap(),
    );
    let mut input = browser.0.stdin.take().unwrap();
    writeln!(
        input,
        "{}",
        json!({
            "origin":origin, "run":target["run_id"], "code":code(&e, &origin),
            "webkitCode":code(&e, &origin),
            "second":code(&e, &origin), "legacy":legacy_origin, "legacyId":legacy_id,
            "legacyCode":code(&legacy, &legacy_origin), "reader":reader_origin,
            "readerCode":code(&reader, &reader_origin)
        })
    )
    .unwrap();
    let mut lines = BufReader::new(browser.0.stdout.take().unwrap()).lines();
    assert_eq!(lines.next().unwrap().unwrap(), "waiting");
    assert_eq!(local(&e, "issues/00001"), before);
    store
        .write(AGENT, false, |c| {
            c.wait(
                ISSUE,
                WaitOpts {
                    reason: Some("browser fixture".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let waiting = local(&e, "issues/00001");
    writeln!(input, "waiting").unwrap();
    assert_eq!(lines.next().unwrap().unwrap(), "stale");
    assert_eq!(local(&e, "issues/00001"), waiting);
    store
        .write(AGENT, false, |c| c.resume_chat(ISSUE, "fixture"))
        .unwrap();
    writeln!(input, "stale").unwrap();
    assert_eq!(lines.next().unwrap().unwrap(), "unavailable");
    drop(server);
    assert!(browser.0.wait().unwrap().success());
}

fn reject_mismatched_bindings(pin: &RexTarget, block: &str) {
    // Even a real, reachable socket and live block do not compensate for
    // absent registration, a different peer, or a historical run.
    for mismatch in ["unregistered", "host", "instance", "historical"] {
        let wrong = setup();
        let mut binding = pin.clone();
        match mismatch {
            "host" => binding.host_id = key(),
            "instance" => binding.instance_id = key(),
            _ => (),
        }
        let (mut store, target) = record(&wrong, &binding, block, mismatch != "unregistered");
        if mismatch == "historical" {
            store
                .write(AGENT, false, |c| c.release_claim(ISSUE, false, None))
                .unwrap();
        }
        let (_server, origin) = serve(&wrong);
        let token = human(&wrong, &origin);
        closed(&mut handshake(&origin, &token, target), 4409);
    }
}

fn exchange_terminal_input(
    e: &Fixture,
    origin: &str,
    token: &str,
    target: &Value,
    block: &str,
    sibling: &Value,
    blocks: impl Fn() -> Value,
) -> Vec<u8> {
    let mut a = attach(origin, token, target);
    send(&mut a, &json!({"resize":{"cols":96,"rows":32}}));
    size(&mut a, Some((96, 32, true)));
    let mut b = attach(origin, token, target);
    send(&mut b, &json!({"resize":{"cols":81,"rows":25}}));
    size(&mut b, Some((81, 25, true)));
    size(&mut a, Some((81, 25, false)));
    let panes = blocks();
    let pane = |id: &Value| {
        panes["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| &v["block_id"] == id)
            .unwrap()
    };
    assert!(pane(&json!(block))["owner"].is_string());
    assert!(pane(&sibling["block_ids"][0])["owner"].is_null());
    let start = fs::read(e.root.join("sent")).unwrap().len();
    let mut live = Vec::new();
    let mut expected = Vec::new();
    for (input, raw) in [
        (
            json!({"key":{"key":"key_a","text":"a","unshifted_codepoint":97}}),
            "a",
        ),
        (
            json!({"key":{"key":"arrow_up","text":"","unshifted_codepoint":0}}),
            "\x1b[A",
        ),
        (
            json!({"key":{"key":"key_c","ctrl":true,"text":"","unshifted_codepoint":99}}),
            "\x03",
        ),
        (json!({"paste":"private-Ω"}), "\x1b[200~private-Ω\x1b[201~"),
    ] {
        send(&mut a, &input);
        expected.extend_from_slice(raw.as_bytes());
        let tail = format!(
            "81x25 RX {} {}",
            expected.len(),
            data_encoding::HEXLOWER.encode(&expected)
        );
        while !live.ends_with(tail.as_bytes()) {
            match a.read().unwrap() {
                Message::Binary(bytes) => live.extend_from_slice(&bytes),
                Message::Text(_) => {}
                _ => panic!("unexpected disconnect during input"),
            }
        }
        assert!(fs::read(e.root.join("received")).unwrap() == expected);
        assert!(live == fs::read(e.root.join("sent")).unwrap()[start..]);
    }
    send(&mut a, &json!("detach"));
    closed(&mut a, 1000);
    send(&mut b, &json!("release"));
    for _ in 0..100 {
        if blocks()["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["owner"].is_null())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        blocks()["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["owner"].is_null())
    );
    drop(b);
    expected
}

#[test]
#[ignore = "needs Rex 1.0.1 and /usr/bin/python3; runs its own isolated daemon"]
fn isolated_rex_terminal_round_trip() {
    let e = setup();
    let endpoint = format!("unix://{}/r%20s", e.root.display());
    let daemon1 = daemon(&e, &endpoint);
    let (created, pin) = shell(&e, &endpoint);
    let rex = |args: &[&str]| rex(&e, &endpoint, args);
    let session = pin.session_id.as_str();
    let block = created["initial_windows"][0]["block_ids"][0]
        .as_str()
        .unwrap();
    reject_mismatched_bindings(&pin, block);
    let sibling = rex(&[
        "window",
        "new",
        "-s",
        session,
        "--shell=none",
        "--focus=false",
        "--json",
        "--",
        "/bin/sleep",
        "30",
    ]);
    let blocks = || {
        rex(&[
            "api",
            "call",
            "session.list_blocks",
            &json!({"session_id":session}).to_string(),
        ])
    };
    let (mut store, mut target) = record(&e, &pin, block, true);
    let (server, origin) = serve(&e);
    let token = human(&e, &origin);
    assert_eq!(
        available(&e, &origin, &token, &target, 200),
        json!({"available":true})
    );
    let mut expected =
        exchange_terminal_input(&e, &origin, &token, &target, block, &sibling, blocks);
    fs::write(e.root.join("away"), "").unwrap();
    wait_file(&e, "written");
    // Restart the paired dashboard, not Rex. The credential dies with the
    // server; a new pairing must reach the same process without replay.
    let mut interrupted = attach(&origin, &token, &target);
    drop(server);
    assert!(interrupted.read().is_err());
    let (_restarted, origin) = serve(&e);
    closed(&mut handshake(&origin, &token, target.clone()), 4401);
    let token = human(&e, &origin);
    let mut fresh = attach(&origin, &token, &target);
    send(
        &mut fresh,
        &json!({"key":{"key":"key_z","text":"z","unshifted_codepoint":122}}),
    );
    while !matches!(fresh.read().unwrap(), Message::Binary(_)) {}
    expected.push(b'z');
    assert!(fs::read(e.root.join("received")).unwrap() == expected);
    let mut events = Stream::subscribe(&e, SOCKET, "", "unknown");
    assert_eq!(events.event("resync"), local(&e, "dashboard")["etag"]);
    for file in [
        "tracker/trk.db",
        "tracker/trk.db-wal",
        "tracker/server/server.log",
    ] {
        let data = fs::read(e.root.join(file)).unwrap();
        for secret in [token.as_str(), "private-Ω", "LIVE 4", "GHOSTSNP"] {
            assert!(!data.windows(secret.len()).any(|w| w == secret.as_bytes()));
        }
    }
    request(
        curl(&e, SOCKET, "session").args(["-X", "DELETE"]),
        &token,
        204,
    );
    closed(&mut fresh, 4401);
    closed(&mut handshake(&origin, &token, target.clone()), 4401);
    let token = human(&e, &origin);
    store
        .write(AGENT, false, |c| {
            c.wait(
                ISSUE,
                WaitOpts {
                    reason: Some("fixture".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let mut waiting = attach(&origin, &token, &target);
    send(&mut waiting, &json!({"paste":"waiting"}));
    while !matches!(waiting.read().unwrap(), Message::Binary(_)) {}
    expected.extend_from_slice(b"\x1b[200~waiting\x1b[201~");
    assert!(fs::read(e.root.join("received")).unwrap() == expected);
    assert_eq!(local(&e, "issues/00001")["state"], "waiting");
    store
        .write(AGENT, false, |c| c.resume_chat(ISSUE, "fixture"))
        .unwrap();
    closed(&mut waiting, 4409);
    closed(&mut handshake(&origin, &token, target.clone()), 4409);
    target["generation"] = 2.into();
    let mut prior = attach(&origin, &token, &target);
    let other = rex(&[
        "new",
        "other",
        "--shell=none",
        "--json",
        "-c",
        e.root.to_str().unwrap(),
        "--",
        "/usr/bin/python3",
        "-I",
        "-c",
        "import os,time,pathlib\nwhile not pathlib.Path('flood').exists(): time.sleep(.01)\nfor _ in range(128): os.write(1, b'\\r' * 65536)\ntime.sleep(30)",
    ]);
    let transfer = json!({"session_id":session,"to_session_id":other["session_id"],"window_id":created["initial_windows"][0]["window_id"]});
    rex(&[
        "api",
        "call",
        "session.transfer_window",
        &transfer.to_string(),
    ]);
    closed(&mut prior, 4409);
    let mut moved = attach(&origin, &token, &target);
    send(
        &mut moved,
        &json!({"paste":"unexpected","block_id":"other"}),
    );
    closed(&mut moved, 4400);
    assert!(fs::read(e.root.join("received")).unwrap() == expected);
    // An authenticated client which stops reading must not pin the block
    // indefinitely. Check the peer's ownership, not a timer in the relay.
    let slow_home = setup();
    let sibling_pin = RexTarget {
        session_id: other["session_id"].as_str().unwrap().into(),
        ..pin
    };
    let id = other["initial_windows"][0]["block_ids"][0]
        .as_str()
        .unwrap();
    let (_, slow_target) = record(&slow_home, &sibling_pin, id, true);
    let (_slow_server, slow_origin) = serve(&slow_home);
    let mut slow = attach(&slow_origin, &human(&slow_home, &slow_origin), &slow_target);
    send(&mut slow, &json!({"resize":{"cols":111,"rows":33}}));
    size(&mut slow, Some((111, 33, true)));
    fs::write(e.root.join("flood"), "").unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(7);
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let state = rex(&[
            "api",
            "call",
            "session.list_blocks",
            &json!({"session_id":other["session_id"]}).to_string(),
        ]);
        let panes = state["blocks"].as_array().unwrap();
        if panes.iter().find(|p| p["block_id"] == id).unwrap()["owner"].is_null() {
            break;
        }
        assert!(
            std::time::Instant::now() < until,
            "stalled client retained geometry"
        );
    }
    drop(slow);
    let mut ending = attach(&origin, &token, &target);
    drop(daemon1);
    closed(&mut ending, 4409);
    if e.root.join("r s").exists() {
        fs::remove_file(e.root.join("r s")).unwrap();
    }
    let _daemon2 = daemon(&e, &endpoint);
    assert_ne!(
        rex(&["whoami", "--json"])["instance_id"],
        sibling_pin.instance_id
    );
    closed(&mut handshake(&origin, &token, target), 4409);
}
