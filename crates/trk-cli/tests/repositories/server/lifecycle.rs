use super::*;
use std::io::Write;
use std::os::unix::net::UnixListener;
use tokio_tungstenite::tungstenite::{Message, client, client::IntoClientRequest};

#[test]
fn fixture_drop_retires_only_its_own_detached_server() {
    let control = Fixture::new();
    let started = control.trk(&control.root, &["server", "start"]);
    let control_pid = fixture_process::listener(&control.root.join("tracker"));
    for unwind in [false, true] {
        let e = Fixture::new();
        // Start through automation rather than explicitly owning a server Child.
        e.trk(&e.root, &["queue", "start", "--no-gc"]);
        let status = e.trk(&e.root, &["server", "status"]);
        assert_eq!(status["running"], true);
        assert_ne!(status["origin"], started["origin"]);
        let pid = fixture_process::listener(&e.root.join("tracker"));
        let owned = fixture_process::capture(&[pid]);
        let root = e.root.clone();
        let retired = std::panic::catch_unwind(move || {
            let _fixture = e;
            assert!(!unwind, "exercise fixture assertion unwinding");
        });
        assert_eq!(retired.is_err(), unwind);
        fixture_process::assert_exited(&owned);
        assert!(!root.exists());
        let origin = status["origin"].as_str().unwrap();
        let addr = origin.strip_prefix("http://").unwrap();
        assert!(std::net::TcpStream::connect(addr).is_err());
        assert_eq!(control.trk(&control.root, &["server", "status"]), started);
        assert_eq!(
            fixture_process::listener(&control.root.join("tracker")),
            control_pid
        );
    }
    let owned = fixture_process::capture(&[control_pid]);
    drop(control);
    fixture_process::assert_exited(&owned);
}

#[test]
fn cold_dashboard_and_concurrent_starters_share_one_neutral_owner() {
    let e = writes::setup();
    let offline = e.trk(&e.root, &["server", "status"]);
    assert_eq!(offline["running"], false);
    assert_eq!(
        offline["automation"]["queue"],
        json!({"enabled":false,"status":"stopped"})
    );
    assert_eq!(e.trk(&e.root, &["server", "logs"]), json!([]));
    assert!(!e.root.join("tracker/server").exists());
    let children = (0..8)
        .map(|i| {
            let mut cmd = e.command(env!("CARGO_BIN_EXE_trk"), &e.root);
            if i % 2 == 0 {
                cmd.args(["dashboard", "--no-open"]);
            } else {
                cmd.args(["server", "start", "--json"]);
            }
            cmd.env("TRK_HOME", "tracker")
                .env("TRK_ACTOR", "agent:omp:caller")
                .env("TRK_RUN_ID", "caller-run")
                .env("TRK_AUTHORITY_GENERATION", "99")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect::<Vec<_>>();
    let outputs = children
        .into_iter()
        .map(|child| child.wait_with_output().unwrap())
        .collect::<Vec<_>>();
    let status = e.trk(&e.root, &["server", "status"]);
    assert_eq!(status["automation"], offline["automation"]);
    let origin = status["origin"].as_str().unwrap();
    for (i, out) in outputs.into_iter().enumerate() {
        assert!(out.status.success(), "{out:?}");
        if i % 2 == 0 {
            assert_eq!(
                String::from_utf8(out.stdout).unwrap().trim(),
                format!("{origin}/")
            );
            assert!(
                !String::from_utf8(out.stderr)
                    .unwrap()
                    .contains("One-use pairing code")
            );
        } else {
            assert_eq!(data(&out), status);
        }
    }
    let secret = code(&e, origin);
    let session = exchange(&e, origin, origin, &secret, 200);
    let token = session["token"].as_str().unwrap();
    let principal = writes::request(&mut curl(&e, origin, "session"), token, 200);
    assert_eq!(principal["actor"], writes::OWNER);
    let log = e.root.join("tracker/server/server.log");
    assert_eq!(fs::metadata(&log).unwrap().mode() & 0o777, 0o600);
    let raw = fs::read_to_string(&log).unwrap();
    for value in [&secret[..], token, "caller-run", "agent:omp:caller"] {
        assert!(!raw.contains(value));
    }
    writeln!(
        fs::OpenOptions::new().append(true).open(&log).unwrap(),
        "Authorization: Bearer {token}\n{{\"code\":\"{secret}\"}}"
    )
    .unwrap();
    assert_eq!(e.trk(&e.root, &["server", "stop"])["running"], false);
    let logs = e.trk(&e.root, &["server", "logs"]);
    assert!(!logs.to_string().contains(token) && !logs.to_string().contains(&secret));
    assert_eq!(
        logs.as_array()
            .unwrap()
            .iter()
            .map(|e| &e["event"])
            .collect::<Vec<_>>(),
        ["starting", "ready", "stopped"]
    );
    assert_eq!(e.trk(&e.root, &["server", "status"]), offline);
}

#[test]
fn interrupted_start_and_stale_socket_after_reboot_are_recoverable() {
    let e = Fixture::new();
    let dir = e.root.join("tracker/server");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let log = dir.join("server.log");
    let target = e.root.join("private");
    fs::write(&target, "do not disclose").unwrap();
    symlink(&target, &log).unwrap();
    // Failure after bind, before readiness: neither overwrite nor echo the target.
    let failed = e.fail(&["server", "start"], "invalid_state");
    assert!(failed["hint"].as_str().unwrap().contains("trk server run"));
    assert!(!dir.join("api.sock").exists());
    assert!(
        !e.fail(&["server", "logs"], "internal")
            .to_string()
            .contains("do not disclose")
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "do not disclose");
    assert_eq!(fs::read_link(&log).unwrap(), target);
    fs::remove_file(log).unwrap();
    let (mut server, _) = serve(&e);
    let old = local(&e, "server");
    server.0.kill().unwrap();
    server.0.wait().unwrap();
    assert_eq!(e.trk(&e.root, &["server", "status"])["running"], false);
    assert!(dir.join("api.sock").exists());
    let out = e
        .command(env!("CARGO_BIN_EXE_trk"), &e.root)
        .args(["dashboard", "--no-open"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let new = local(&e, "server");
    assert_ne!(old["instance"], new["instance"]);
    for route in ["server/stop", "server/stop/force"] {
        response(
            curl(&e, "http://localhost", route).args([
                "-X",
                "POST",
                "-H",
                &format!("If-Match: {}", old["instance"]),
            ]),
            412,
        );
    }
    assert_eq!(local(&e, "server"), new);
}

#[test]
fn stop_drains_active_stream_and_stays_private_after_config_change() {
    let e = writes::setup();
    let (mut server, origin) = serve(&e);
    let session = exchange(&e, &origin, &origin, &code(&e, &origin), 200);
    let token = session["token"].as_str().unwrap();
    let mut stream = Stream::subscribe(&e, &origin, &format!("Authorization: Bearer {token}"), "");
    stream.event("resync");
    let owner = local(&e, "server");
    for route in ["server/stop", "server/stop/force"] {
        writes::request(
            curl(&e, &origin, route).args([
                "-X",
                "POST",
                "-H",
                &format!("Origin: {origin}"),
                "-H",
                &format!("If-Match: {}", owner["instance"]),
            ]),
            token,
            404,
        );
        response(
            curl(&e, "http://localhost", route).args(["-X", "POST"]),
            412,
        );
    }

    // A browser can upgrade before sending the authentication frame, and
    // an unrelated client can stop mid-upload. Neither should hold shutdown.
    let addr = origin.strip_prefix("http://").unwrap();
    let mut request = format!("ws://{addr}/api/v1/terminal")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("origin", origin.parse().unwrap());
    request
        .headers_mut()
        .insert("sec-websocket-protocol", "trk.terminal.v1".parse().unwrap());
    let socket = std::net::TcpStream::connect(addr).unwrap();
    socket
        .set_read_timeout(Some(std::time::Duration::from_secs(4)))
        .unwrap();
    let (mut terminal, _) = client(request, socket).unwrap();
    let mut idle = std::net::TcpStream::connect(addr).unwrap();
    idle.set_read_timeout(Some(std::time::Duration::from_secs(4)))
        .unwrap();
    write!(idle, "POST /api/v1/session HTTP/1.1\r\nHost: {addr}\r\nOrigin: {origin}\r\nContent-Length: 80\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{{").unwrap();
    let config = e.root.join("tracker/config.toml");
    fs::write(
        &config,
        fs::read_to_string(&config)
            .unwrap()
            .replace("owner@example.org", "new@example.org"),
    )
    .unwrap();
    assert!(
        e.fail(&["server", "start"], "invalid_state")["hint"]
            .as_str()
            .unwrap()
            .contains("trk server stop")
    );
    fs::write(config, "broken = [").unwrap();
    assert_eq!(e.trk(&e.root, &["server", "stop"])["running"], false);
    assert!(server.0.wait().unwrap().success());
    assert!(stream.1.0.wait().unwrap().success());
    assert!(matches!(terminal.read(), Ok(Message::Close(_))));
    let mut response = Vec::new();
    idle.read_to_end(&mut response).unwrap();
    assert!(!response.starts_with(b"HTTP/1.1 200"));
    assert!(!e.root.join("tracker/server/api.sock").exists());
    assert_eq!(e.trk(&e.root, &["server", "stop"])["running"], false);
}

#[test]
fn mismatches_never_receive_a_stop_or_disclose_peer_content() {
    let e = Fixture::new();
    let (mut server, _) = serve(&e);
    let actual = local(&e, "server");
    e.trk(&e.root, &["server", "stop"]);
    assert!(server.0.wait().unwrap().success());
    let dir = e.root.join("tracker/server");
    // Bind through a short test-only alias even in a deep worktree on Darwin.
    let alias = tempfile::tempdir_in(".").unwrap();
    symlink(&dir, alias.path().join("s")).unwrap();
    let socket = alias
        .path()
        .strip_prefix(std::env::current_dir().unwrap())
        .unwrap_or(alias.path())
        .join("s/api.sock");
    let listener = UnixListener::bind(socket).unwrap();
    let ino = fs::metadata(dir.join("api.sock")).unwrap().ino();
    e.fail(&["server", "stop"], "invalid_state");
    let (mut unknown, _) = listener.accept().unwrap();
    assert_eq!(unknown.read(&mut [0]).unwrap(), 0);
    let lock = fs::File::open(&dir).unwrap();
    lock.try_lock().unwrap();
    for (command, field, value) in [
        ("stop", "binary", json!("secret-version")),
        ("stop", "protocol", json!(3)),
        ("stop", "protocol", json!(99)),
        ("stop", "installation", json!("99")),
        ("stop", "storage", json!(999)),
        ("stop", "home", json!([0, 0])),
        ("status", "binary", json!("secret-version")),
        ("status", "home", json!([0, 0])),
        ("status", "database", json!([0, 0])),
        ("status", "instance", json!("not-a-uuid")),
    ] {
        let mut reply = actual.clone();
        reply[field] = value;
        let child = e
            .cli(&e.root)
            .args(["server", command])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (stream, _) = listener.accept().unwrap();
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        while !line.ends_with("\r\n\r\n") {
            assert_ne!(stream.read_line(&mut line).unwrap(), 0);
        }
        assert!(line.starts_with("GET /api/v1/server "));
        write!(stream.get_mut(), "HTTP/1.0 200 OK\r\n\r\n{reply}").unwrap();
        drop(stream);
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success());
        let error = envelope(&output);
        assert_eq!(error["error"]["code"], "invalid_state");
        assert!(
            error["error"]["hint"]
                .as_str()
                .unwrap()
                .contains("trk server stop")
        );
        assert!(!error.to_string().contains("secret-version"));
    }
    assert_eq!(fs::metadata(dir.join("api.sock")).unwrap().ino(), ino);
}

#[test]
fn terminal_stop_does_not_open_replaced_storage_or_stop_a_new_instance() {
    for restarted in [false, true] {
        let e = Fixture::new();
        let (mut server, _) = serve(&e);
        let hello = local(&e, "server");
        e.trk(&e.root, &["server", "stop"]);
        assert!(server.0.wait().unwrap().success());

        let home = e.root.join("tracker");
        if !restarted {
            for suffix in ["", "-wal", "-shm"] {
                let old = home.join(format!("trk.db{suffix}"));
                if old.exists() {
                    fs::rename(old, home.join(format!("retired.db{suffix}"))).unwrap();
                }
            }
            let replacement = rusqlite::Connection::open(home.join("trk.db")).unwrap();
            replacement
                .execute_batch("PRAGMA journal_mode = WAL; PRAGMA user_version = 999; CREATE TABLE private_data (id INTEGER);")
                .unwrap();
        }

        let dir = home.join("server");
        let alias = tempfile::tempdir_in(".").unwrap();
        symlink(&dir, alias.path().join("s")).unwrap();
        let path = alias
            .path()
            .strip_prefix(std::env::current_dir().unwrap())
            .unwrap_or(alias.path())
            .join("s/api.sock");
        let listener = UnixListener::bind(path).unwrap();
        let lock = fs::File::open(&dir).unwrap();
        lock.try_lock().unwrap();

        let child = e
            .command(env!("CARGO_BIN_EXE_trk"), &e.root)
            .args(["--format", "pretty", "server", "stop"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let exchange = |expected: &str, body: &Value| {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut stream = BufReader::new(stream);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert_ne!(stream.read_line(&mut headers).unwrap(), 0);
            }
            assert!(headers.starts_with(expected), "{headers}");
            if expected.starts_with("POST") {
                assert!(headers.contains(&format!("If-Match: {}\r\n", hello["instance"])));
            } else if !restarted {
                assert!(!home.join("trk.db-wal").exists());
                assert!(!home.join("trk.db-shm").exists());
            }
            write!(stream.get_mut(), "HTTP/1.0 200 OK\r\n\r\n{body}").unwrap();
        };
        exchange("GET /api/v1/server ", &hello);
        exchange("POST /api/v1/server/stop ", &hello["instance"]);
        let mut next = hello.clone();
        if restarted {
            next["instance"] = json!(uuid::Uuid::new_v4());
        } else {
            next["shutdown"] =
                json!({"pid":1,"force":false,"requests":0,"jobs":0,"worker":null,"gates":[]});
        }
        exchange("GET /api/v1/server ", &next);
        if !restarted {
            drop(lock);
        }
        let output = child.wait_with_output().unwrap();
        if restarted {
            assert!(!output.status.success(), "{output:?}");
            assert_eq!(output.stdout, [] as [u8; 0]);
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(
                stderr.contains("server instance changed during shutdown"),
                "{stderr}"
            );
            listener.set_nonblocking(true).unwrap();
            assert!(
                matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
            );
        } else {
            assert!(output.status.success(), "{output:?}");
            assert_eq!(output.stdout, b"Server stopped\n");
            assert!(!home.join("trk.db-wal").exists());
            assert!(!home.join("trk.db-shm").exists());
        }
    }
}

#[test]
fn offline_maintenance_and_version_errors_do_not_boot_or_migrate() {
    let e = Fixture::new();
    let home = e.root.join("tracker");
    let db = home.join("trk.db");
    assert_eq!(e.trk(&e.root, &["whoami"])["home"], home.to_str().unwrap());
    e.trk(&e.root, &["backup", "copy.db"]);
    assert!(e.root.join("copy.db").is_file());
    e.trk(&e.root, &["upgrade"]);
    assert!(!home.join("server").exists());
    fs::write(home.join("home-version"), "99\n").unwrap();
    assert!(
        e.fail(&["server", "start"], "not_installed")["hint"]
            .as_str()
            .unwrap()
            .contains("trk backup")
    );
    assert_eq!(fs::read(home.join("home-version")).unwrap(), b"99\n");
    fs::write(home.join("home-version"), "1\n").unwrap();
    for (v, error) in [(29, "unsupported_database"), (999, "newer_database")] {
        rusqlite::Connection::open(&db)
            .unwrap()
            .pragma_update(None, "user_version", v)
            .unwrap();
        let before = fs::read(&db).unwrap();
        for action in ["run", "start", "status"] {
            let refusal = e.fail(&["server", action], error);
            assert!(refusal["hint"].as_str().unwrap().contains("trk backup"));
            assert_eq!(refusal["database_version"], v);
        }
        assert_eq!(fs::read(&db).unwrap(), before);
        assert!(!home.join("server").exists());
    }
}
