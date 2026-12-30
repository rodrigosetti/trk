use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::{Duration, Instant};

use super::*;

#[test]
fn cold_and_running_clients_preserve_identity_input_history_and_exclusive_claims() {
    let e = writes::setup();
    let cold = e.trk(&e.root, &["show", "00001"]);
    assert_eq!(cold["title"], "Assigned");
    let identity = e.trk(&e.root, &["whoami", "--compact"]);
    assert!(!e.root.join("tracker/server/api.sock").exists());
    let (_server, _) = serve(&e);
    assert_eq!(e.trk(&e.root, &["show", "00001"]), cold);
    assert_eq!(e.trk(&e.root, &["whoami", "--compact"]), identity);
    let mut note = e
        .cli(&e.root)
        .args(["note", "00001", "-"])
        .env("TRK_ACTOR", "human:reader@example.org")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let text = "αβ\n".repeat(16000) + "end";
    note.stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    let receipt = data(&note.wait_with_output().unwrap());
    let output = e
        .command(env!("CARGO_BIN_EXE_trk"), &e.root)
        .args(["log", "00001", "--format", "jsonl"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let events = output
        .stdout
        .as_slice()
        .lines()
        .map(|line| serde_json::from_str::<Value>(&line.unwrap()).unwrap())
        .collect::<Vec<_>>();
    let last = events.last().unwrap();
    assert_eq!(last["actor"], "human:reader@example.org");
    assert_eq!(last["seq"], receipt["seq"]);
    assert_eq!(
        e.trk(&e.root, &["show", "00001", "--with", "notes"])["notes"][0]["body"],
        text
    );
    let [first, second] = ["agent:omp:left", "agent:omp:right"].map(|actor| {
        e.cli(&e.root)
            .args(["claim", "00002", "--as", actor])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    });
    let mut results = [first, second].map(|child| child.wait_with_output().unwrap());
    results.sort_by_key(|o| o.status.code());
    let [won, rejected] = results;
    assert_eq!(rejected.status.code(), Some(5), "{rejected:?}");
    assert_eq!(envelope(&rejected)["error"]["code"], "claimed_by_other");
    let winner = data(&won);
    assert_eq!(
        winner["claim"]["actor"],
        e.trk(&e.root, &["show", "00002"])["claim"]["actor"]
    );
}

#[test]
fn managed_cli_follows_a_wake_but_rejects_stale_and_reused_grants() {
    let e = writes::setup();
    let (_store, run) = writes::managed(&e);
    let (_server, _) = serve(&e);
    let actor = "agent:omp:managed";
    let agent = || {
        let mut cmd = e.cli(&e.root);
        cmd.env("TRK_ACTOR", actor).env("TRK_RUN_ID", &run);
        cmd
    };
    let renewal = ["renew", "00001", "--lease", "45m"];
    let first = data(&agent().args(renewal).output().unwrap());
    assert_eq!(first["authority_generation"], 1);
    let instance = format!("If-Match: {}", local(&e, "server")["instance"]);
    let body = json!({"actor": actor, "authority": {"run_id":run}}).to_string();
    let session = || curl(&e, "http://localhost", "tracking/session");
    response(
        session()
            .args(["-H", "If-Match: \"stale\""])
            .args(json_body(&body)),
        412,
    );
    let grant = response(
        session().args(["-H", &instance]).args(json_body(&body)),
        200,
    );
    assert_eq!(grant["generation"], 1);
    let wait = data(
        &agent()
            .args(["wait", "00001", "--reason", "Which option?"])
            .output()
            .unwrap(),
    );
    assert_eq!(wait["state"], "waiting");
    let resumed = data(
        &agent()
            .args(["resume", "00001", "--chat-reply", "--message", "Option A"])
            .output()
            .unwrap(),
    );
    assert_eq!(resumed["resumed_from"], first["id"]);
    let key = format!("Idempotency-Key: {}", uuid::Uuid::new_v4());
    let change =
        json!({"change":{"lifecycle":{"renew":{"id":"00001"}}},"dry_run":false}).to_string();
    let old = |status| {
        writes::request(
            curl(&e, "http://localhost", "tracking/write")
                .args(["-H", &instance, "-H", &key])
                .args(json_body(&change)),
            grant["token"].as_str().unwrap(),
            status,
        )
    };
    assert_eq!(old(200)["Err"]["code"], "not_permitted");
    old(401);
    let denied = agent()
        .env("TRK_AUTHORITY_GENERATION", "1")
        .args(renewal)
        .output()
        .unwrap();
    assert_eq!(denied.status.code(), Some(5));
    assert_eq!(envelope(&denied)["error"]["code"], "not_permitted");
    let second = data(&agent().args(renewal).output().unwrap());
    assert_eq!(second["authority_generation"], 2);
    assert_eq!(second["id"], resumed["claim"]);
    assert_eq!(
        data(
            &agent()
                .args(["release", "00001", "-m", "Finished trial"])
                .output()
                .unwrap()
        )["state"],
        "open"
    );
}

#[test]
fn managed_tracking_does_not_wait_for_dashboard_probes() {
    let e = writes::setup();
    managed_fixture(&e, "exit 0");
    let home = e.root.join("tracker");
    let config = home.join("config.toml");
    fs::write(
        &config,
        fs::read_to_string(&config)
            .unwrap()
            .replace("exists = [\"true\"]", "exists = [\"sh\", \"hold-probe\"]"),
    )
    .unwrap();
    fs::write(
        home.join("hold-probe"),
        "touch probe-entered\nfor i in $(seq 300); do\n  test ! -f probe-released || exit 0\n  sleep 0.025\ndone\nexit 1\n",
    )
    .unwrap();
    e.create(
        &e.root.join("one"),
        ".",
        "Slow terminal probe",
        &["--id", "00003"],
    );
    let (mut store, run) = writes::managed(&e);
    store
        .write("agent:omp:slow-probe", false, |c| {
            c.claim(
                "00003",
                trk_core::ops::ClaimOpts {
                    host: trk_core::system::hostname().map(str::to_owned),
                    terminal: Some("slow".into()),
                    launcher: Some("shell".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let (_server, _) = serve(&e);
    let mut dashboard = curl(&e, "http://localhost", "dashboard")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !home.join("probe-entered").exists() {
        assert!(
            Instant::now() < deadline,
            "dashboard did not start its terminal probe"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let commands: [&[&str]; 4] = [
        &["show", "00001"],
        &["note", "00001", "Only once under Reader contention"],
        &["run", "00002", "--dry-run", "--full"],
        &["renew", "00001", "--lease", "45m"],
    ];
    let children = commands.map(|args| {
        let mut cmd = e.cli(&e.root);
        cmd.env("TRK_ACTOR", "agent:omp:managed")
            .env("TRK_RUN_ID", &run);
        if args[0] == "renew" {
            cmd.env("TRK_AUTHORITY_GENERATION", "99");
        }
        cmd.args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    });
    let [read, write, preview, stale] = children.map(|cmd| cmd.wait_with_output().unwrap());
    assert!(
        dashboard.try_wait().unwrap().is_none(),
        "Reader probe ended early"
    );
    fs::write(home.join("probe-released"), "").unwrap();
    assert!(dashboard.wait().unwrap().success());
    assert_eq!(data(&read)["claim"]["authority_generation"], 1);
    assert!(data(&write)["seq"].is_number());
    assert_eq!(data(&preview)["issue"]["id"], "00002");
    assert_eq!(stale.status.code(), Some(5));
    assert_eq!(envelope(&stale)["error"]["code"], "not_permitted");
    let issue = e.trk(&e.root, &["show", "00001", "--with", "notes"]);
    assert_eq!(issue["notes"].as_array().unwrap().len(), 1);
    assert_eq!(issue["notes"][0]["seq"], data(&write)["seq"]);
    assert_eq!(e.trk(&e.root, &["runs", "00002"]), json!([]));
}

#[test]
fn shutdown_keeps_control_available_during_a_background_stream_refresh() {
    let e = writes::setup();
    managed_fixture(&e, "exit 0");
    let home = e.root.join("tracker");
    let config = home.join("config.toml");
    fs::write(
        &config,
        fs::read_to_string(&config)
            .unwrap()
            .replace("exists = [\"true\"]", "exists = [\"sh\", \"hold-refresh\"]"),
    )
    .unwrap();
    fs::write(
        home.join("hold-refresh"),
        "test -f hold-refresh-now || exit 0\n\
         touch refresh-entered\n\
         for i in $(seq 300); do\n\
           test ! -f refresh-released || exit 0\n\
           sleep 0.025\n\
         done\nexit 1\n",
    )
    .unwrap();
    let (mut store, _) = writes::managed(&e);
    store
        .write("agent:omp:slow-refresh", false, |c| {
            c.claim(
                "00002",
                trk_core::ops::ClaimOpts {
                    host: trk_core::system::hostname().map(str::to_owned),
                    terminal: Some("slow".into()),
                    launcher: Some("shell".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let (mut server, origin) = serve(&e);
    let session = exchange(&e, &origin, &origin, &code(&e, &origin), 200);
    let auth = format!(
        "Authorization: Bearer {}",
        session["token"].as_str().unwrap()
    );
    let mut stream = Stream::subscribe(&e, &origin, &auth, "");
    stream.event("resync");
    fs::write(home.join("hold-refresh-now"), "").unwrap();
    e.trk(
        &e.root,
        &["note", "00001", "Trigger a background stream refresh"],
    );
    until_shutdown(&mut || home.join("refresh-entered").exists());
    let mut stop = e
        .cli(&e.root)
        .args(["server", "stop"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    until_shutdown(&mut || {
        let status = e.trk(&e.root, &["server", "status"]);
        status["shutdown"]["requests"] == 0 && status["shutdown"]["store_jobs"] == 1
    });
    assert!(stream.1.0.wait().unwrap().success());
    assert!(stop.try_wait().unwrap().is_none());
    let configured = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("{configured}\n[user]\nemail = \"new@example.org\"\n"),
    )
    .unwrap();
    let status = e.trk(&e.root, &["server", "status"]);
    assert_eq!(status["running"], true);
    assert_eq!(status["origin"], origin);
    assert_eq!(status["shutdown"]["store_jobs"], 1);
    assert!(
        e.fail(&["show", "00001"], "invalid_state")["message"]
            .as_str()
            .unwrap()
            .contains("configured user changed")
    );
    let mut force = e
        .cli(&e.root)
        .args(["server", "stop", "--force"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    until_shutdown(&mut || e.trk(&e.root, &["server", "status"])["shutdown"]["force"] == true);
    assert!(force.try_wait().unwrap().is_none());
    fs::write(home.join("refresh-released"), "").unwrap();
    assert_eq!(
        data(&stop.wait_with_output().unwrap()),
        json!({"running": false})
    );
    assert_eq!(
        data(&force.wait_with_output().unwrap()),
        json!({"running": false})
    );
    assert!(server.0.wait().unwrap().success());
}

#[test]
fn shutdown_drains_non_runtime_runs_probes() {
    let e = Fixture::new();
    let repo = e.init("api", "main");
    worker_catalog(&e, &[&repo], 1);
    let config = repo.join(".trk/config.toml");
    let binary = env!("CARGO_BIN_EXE_trk");
    fs::write(&config, fs::read_to_string(&config).unwrap().replace(
        "touch probed",
        &format!("test -f probe-arm || exit 0; touch probe-entered; \
                 for i in $(seq 300); do if [ -f probe-release ]; then \
                 '{binary}' --json show 00001 > run-probe.json; exit $?; fi; sleep 0.02; done; exit 1"),
    )).unwrap();
    e.create(&repo, ".", "Live run", &["--id", "00001"]);
    let (mut server, _) = serve(&e);
    let run = e.trk(&e.root, &["run", "00001"]);
    fs::write(repo.join("probe-arm"), "").unwrap();
    let runs = e
        .cli(&e.root)
        .args(["runs", "00001"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    until_shutdown(&mut || repo.join("probe-entered").exists());
    let mut stop = e
        .cli(&e.root)
        .args(["server", "stop"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    until_shutdown(&mut || {
        let status = e.trk(&e.root, &["server", "status"]);
        status["shutdown"]["store_jobs"] == 1
    });
    assert!(stop.try_wait().unwrap().is_none());
    fs::write(repo.join("probe-release"), "").unwrap();
    let status = data(&runs.wait_with_output().unwrap());
    assert_eq!(status[0]["id"], run["run_id"]);
    assert_eq!(status[0]["terminal_presence"], true);
    assert_eq!(
        data(&stop.wait_with_output().unwrap()),
        json!({"running":false})
    );
    assert!(server.0.wait().unwrap().success());
}

#[test]
fn shutdown_drains_admitted_queue_and_worker_start_requests() {
    let e = Fixture::new();
    let repo = e.init("api", "main");
    worker_catalog(&e, &[&repo], 1);
    e.create(
        &repo,
        ".",
        "Must not dispatch during drain",
        &["--id", "00001"],
    );
    let (mut server, _) = serve(&e);
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(e.root.join("tracker/queue-control.lock"))
        .unwrap();
    lock.lock().unwrap();
    let [queue, worker] = [
        &["queue", "start", "--no-gc"][..],
        &["worker", "start", "default"],
    ]
    .map(|args| {
        e.cli(&e.root)
            .args(args)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    });

    // Both request executors already belong to this listener and are held
    // behind the control lock before saving any new automation settings.
    let pid = server.0.id().to_string();
    until_shutdown(&mut || {
        let output = Command::new("ps")
            .args(["-ax", "-o", "ppid=,command="])
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| {
                line.split_whitespace().next() == Some(pid.as_str())
                    && line.ends_with(" server request")
            })
            .count()
            == 2
    });
    let mut stop = e
        .cli(&e.root)
        .args(["server", "stop"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    until_shutdown(&mut || {
        let status = e.trk(&e.root, &["server", "status"]);
        status["shutdown"]["store_jobs"] == 2 && status["shutdown"]["force"] == false
    });
    assert!(stop.try_wait().unwrap().is_none());
    // Model a probe that held the observation thread past its heartbeat
    // expiry, without adding a 30-second wait to the fixture.
    fs::File::open(e.root.join("tracker/server/workers"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(120))
        .unwrap();
    drop(lock);
    let queue = data(&queue.wait_with_output().unwrap());
    let worker = data(&worker.wait_with_output().unwrap());
    assert_eq!(queue["enabled"], true);
    assert_eq!(queue["deferred"], true);
    assert_eq!(worker["workers"][0]["enabled"], true);
    assert_eq!(worker["deferred"], true);
    assert_eq!(
        data(&stop.wait_with_output().unwrap()),
        json!({"running":false})
    );
    assert!(server.0.wait().unwrap().success());
    let status = e.trk(&e.root, &["server", "status"]);
    assert_eq!(status["running"], false);
    assert_eq!(status["automation"]["queue"]["enabled"], true);
    assert_eq!(status["automation"]["workers_enabled"], 1);
    assert!(!repo.join("launches").exists());
}

fn until_shutdown(condition: &mut dyn FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn managed_full_preview_reads_committed_state_during_wal_write() {
    let e = writes::setup();
    let (store, run) = writes::managed(&e);
    let (_server, _) = serve(&e);
    let writer = rusqlite::Connection::open(e.root.join("tracker/trk.db")).unwrap();
    writer
        .execute_batch(
            "BEGIN IMMEDIATE;
             UPDATE issue SET title = 'Uncommitted title' WHERE id = '00002';",
        )
        .unwrap();

    let preview = e
        .cli(&e.root)
        .env("TRK_ACTOR", "agent:omp:managed")
        .env("TRK_RUN_ID", &run)
        .args(["run", "00002", "--dry-run", "--full"])
        .output()
        .unwrap();
    assert_eq!(data(&preview)["issue"]["title"], "Unrelated");

    writer.execute_batch("ROLLBACK").unwrap();
    assert_eq!(e.trk(&e.root, &["runs", "00002"]), json!([]));
    assert_eq!(e.trk(&e.root, &["show", "00002"])["state"], "open");
    store
        .read(None, |c| {
            assert_eq!(
                c.executions()?,
                Vec::<trk_core::execution::Execution>::new()
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn client_recovers_a_lost_commit_response_without_a_second_note() {
    let e = writes::setup();
    let (_server, _) = serve(&e);
    let receipt = lose_first_reply(&e, e.cli(&e.root).args(["note", "00001", "Only once"]));
    let notes = e.trk(&e.root, &["show", "00001", "--with", "notes"]);
    assert_eq!(notes["notes"].as_array().unwrap().len(), 1);
    assert_eq!(notes["notes"][0]["seq"], receipt["seq"]);
}

#[test]
fn private_transport_diagnostics_distinguish_timeout_and_disconnect() {
    let e = writes::setup();
    let (_store, run) = writes::managed(&e);
    let (_server, _) = serve(&e);
    let (_alias, listener, original) = intercept(&e);
    let start = || {
        e.cli(&e.root)
            .env("TRK_ACTOR", "agent:omp:managed")
            .env("TRK_RUN_ID", &run)
            .args(["note", "00001", "Private request body"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let accept = || {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match listener.accept() {
                Ok((client, _)) => break read_request(client),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "expected a private API request");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("{e}"),
            }
        }
    };
    let relay = |route: &str| {
        let (mut client, headers, body) = accept();
        assert!(
            headers
                .lines()
                .next()
                .unwrap()
                .contains(&format!(" /api/v1/{route} "))
        );
        client
            .write_all(&forward(&original, &headers, &body))
            .unwrap();
    };
    let lost_hello = start();
    let (client, headers, _) = accept();
    assert!(headers.starts_with("GET /api/v1/server "));
    drop(client);
    let lost_hello = lost_hello.wait_with_output().unwrap();
    let error = &envelope(&lost_hello)["error"];
    assert_eq!(lost_hello.status.code(), Some(5));
    assert_eq!(error["code"], "busy");
    assert_eq!(error["route"], "server");
    assert_eq!(error["io_kind"], "UnexpectedEof");

    let timeout = start();
    relay("server");
    let (held, headers, _) = accept();
    assert!(headers.starts_with("POST /api/v1/tracking/session "));
    let timed_out = timeout.wait_with_output().unwrap();
    drop(held);
    let error = &envelope(&timed_out)["error"];
    assert_eq!(timed_out.status.code(), Some(5));
    assert_eq!(error["code"], "busy");
    assert_eq!(error["route"], "tracking/session");
    assert_eq!(error["operation"], "read");
    assert!(matches!(
        error["io_kind"].as_str(),
        Some("WouldBlock" | "TimedOut")
    ));
    assert!(error["message"].as_str().unwrap().contains("timed out"));

    let disconnect = start();
    relay("server");
    let mut tokens = Vec::new();
    for _ in 0..2 {
        relay("tracking/session");
        let (client, headers, _) = accept();
        assert!(headers.starts_with("POST /api/v1/tracking/write "));
        tokens.push(
            header(&headers, "Authorization: Bearer ")
                .unwrap()
                .to_owned(),
        );
        drop(client);
    }
    let disconnected = disconnect.wait_with_output().unwrap();
    assert_eq!(disconnected.status.code(), Some(5));
    let error = &envelope(&disconnected)["error"];
    assert_eq!(error["code"], "busy");
    assert_eq!(error["route"], "tracking/write");
    assert_eq!(error["operation"], "read");
    assert_eq!(error["io_kind"], "UnexpectedEof");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("lost connection")
    );

    for output in [&timed_out, &disconnected] {
        for channel in [&output.stdout, &output.stderr] {
            let text = String::from_utf8_lossy(channel);
            for secret in tokens.iter().map(String::as_str).chain([
                run.as_str(),
                "agent:omp:managed",
                "Private request body",
            ]) {
                assert!(!text.contains(secret), "credential or request data leaked");
            }
        }
    }
}

fn intercept(e: &Fixture) -> (tempfile::TempDir, UnixListener, PathBuf) {
    let dir = e.root.join("tracker/server");
    let alias = tempfile::tempdir_in(".").unwrap();
    symlink(&dir, alias.path().join("s")).unwrap();
    let path = alias
        .path()
        .strip_prefix(std::env::current_dir().unwrap())
        .unwrap_or(alias.path())
        .join("s");
    let socket = path.join("api.sock");
    let original = path.join("owner.sock");
    fs::rename(&socket, &original).unwrap();
    let listener = UnixListener::bind(&socket).unwrap();
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
    listener.set_nonblocking(true).unwrap();
    (alias, listener, original)
}

fn accept_private(listener: &UnixListener) -> (UnixStream, String, Vec<u8>) {
    let mut stream = None;
    until_shutdown(&mut || match listener.accept() {
        Ok((client, _)) => {
            stream = Some(client);
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => false,
        Err(e) => panic!("{e}"),
    });
    read_request(stream.unwrap())
}

#[test]
fn worker_start_rechecks_drain_after_saving_intent() {
    let e = Fixture::new();
    worker_catalog(&e, &[], 1);
    let (mut server, _) = serve(&e);
    let (_alias, listener, original) = intercept(&e);
    let start = e
        .cli(&e.root)
        .args(["worker", "start", "default"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut probe, headers, body) = accept_private(&listener);
    let hello = forward(&original, &headers, &body);
    probe.write_all(&hello).unwrap();
    drop(probe);
    let (mut session, headers, body) = accept_private(&listener);
    assert!(headers.starts_with("POST /api/v1/tracking/session "));
    session
        .write_all(&forward(&original, &headers, &body))
        .unwrap();
    drop(session);

    let (mut command, headers, body) = accept_private(&listener);
    assert!(headers.starts_with("POST /api/v1/tracking/write "));
    std::thread::scope(|scope| {
        let upstream = &original;
        scope.spawn(move || {
            command
                .write_all(&forward(upstream, &headers, &body))
                .unwrap();
        });
        let (mut owner_check, headers, body) = accept_private(&listener);
        assert!(headers.starts_with("GET /api/v1/server "));
        let before = forward(&original, &headers, &body);
        let (_, payload) = std::str::from_utf8(&before)
            .unwrap()
            .split_once("\r\n\r\n")
            .unwrap();
        let status: Value = serde_json::from_str(payload).unwrap();
        assert!(status["shutdown"].is_null());
        let instance = status["instance"].as_str().unwrap();
        let receipt = forward(
            &original,
            &format!(
                "POST /api/v1/server/stop HTTP/1.0\r\nHost: localhost\r\nIf-Match: \"{instance}\"\r\nContent-Length: 0\r\n\r\n"
            ),
            &[],
        );
        assert!(receipt.starts_with(b"HTTP/1.0 200 "));
        // A CLI that passed preflight just before shutdown must still get
        // the drain hint from the real listener's rejection of its session.
        let read = e
            .cli(&e.root)
            .args(["show", "00001"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (mut hello, headers, _) = accept_private(&listener);
        assert!(headers.starts_with("GET /api/v1/server "));
        hello.write_all(&before).unwrap();
        drop(hello);
        let (mut session, headers, body) = accept_private(&listener);
        assert!(headers.starts_with("POST /api/v1/tracking/session "));
        session
            .write_all(&forward(&original, &headers, &body))
            .unwrap();
        drop(session);
        let result = read.wait_with_output().unwrap();
        let error = &envelope(&result)["error"];
        assert_eq!(error["code"], "busy");
        assert!(error["hint"].as_str().unwrap().contains("shutdown"));
        owner_check.write_all(&before).unwrap();
        drop(owner_check);

        let (mut final_check, headers, body) = accept_private(&listener);
        assert!(headers.starts_with("GET /api/v1/server "));
        final_check
            .write_all(&forward(&original, &headers, &body))
            .unwrap();
        drop(final_check);
    });
    let output = data(&start.wait_with_output().unwrap());
    assert_eq!(output["workers"][0]["enabled"], true);
    assert_eq!(output["deferred"], true);
    assert_eq!(output["supervisor_pid"], Value::Null);
    assert!(server.0.wait().unwrap().success());
}

#[test]
fn cold_worker_start_does_not_report_a_retired_listener_pid() {
    let e = Fixture::new();
    worker_catalog(&e, &[], 1);
    let server = e.root.join("tracker/server");
    fs::create_dir(&server).unwrap();
    fs::set_permissions(&server, fs::Permissions::from_mode(0o700)).unwrap();
    let start_lock = fs::File::create(server.join("start.lock")).unwrap();
    fs::set_permissions(server.join("start.lock"), fs::Permissions::from_mode(0o600)).unwrap();
    start_lock.lock().unwrap();

    let start = e
        .cli(&e.root)
        .args(["worker", "start", "default"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let control = e.root.join("tracker/queue-control.lock");
    until_shutdown(&mut || match fs::File::open(&control) {
        Ok(file) => match file.try_lock_shared() {
            Ok(()) => false,
            Err(fs::TryLockError::WouldBlock) => true,
            Err(e) => panic!("{e}"),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => panic!("{e}"),
    });
    // The cold executor has reserved the dispatch and taken the control lock.
    // Prevent it from saving intent until its newly started listener retires.
    let writer = rusqlite::Connection::open(e.root.join("tracker/trk.db")).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    start_lock.unlock().unwrap();
    until_shutdown(&mut || e.trk(&e.root, &["server", "status"])["running"] == true);
    // Only the cold worker can have started this listener. Its release of
    // start.lock proves it finished negotiating with that exact instance.
    until_shutdown(&mut || match start_lock.try_lock() {
        Ok(()) => true,
        Err(fs::TryLockError::WouldBlock) => false,
        Err(e) => panic!("{e}"),
    });
    drop(start_lock);
    assert_eq!(
        e.trk(&e.root, &["server", "stop"]),
        json!({"running": false})
    );
    let (_replacement, origin) = serve(&e);
    writer.execute_batch("ROLLBACK").unwrap();

    let receipt = data(&start.wait_with_output().unwrap());
    assert_eq!(receipt["workers"][0]["enabled"], true);
    assert_eq!(receipt["deferred"], true);
    assert_eq!(receipt["supervisor_pid"], Value::Null);
    let status = e.trk(&e.root, &["server", "status"]);
    assert_eq!(status["origin"], origin);
    assert_eq!(status["automation"]["workers_enabled"], 1);
}

#[test]
fn private_busy_is_not_always_a_shutdown() {
    let e = writes::setup();
    let (_server, _) = serve(&e);
    let (_alias, listener, original) = intercept(&e);
    for (header, expected) in [("", false), ("Trk-Draining: 1\r\n", true)] {
        let child = e
            .cli(&e.root)
            .args(["show", "00001"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (mut probe, headers, body) = accept_private(&listener);
        probe
            .write_all(&forward(&original, &headers, &body))
            .unwrap();
        drop(probe);
        let (mut request, headers, _) = accept_private(&listener);
        assert!(headers.starts_with("POST /api/v1/tracking/session "));
        write!(request, "HTTP/1.0 503 Service Unavailable\r\n{header}\r\n").unwrap();
        drop(request);
        let result = child.wait_with_output().unwrap();
        let error = &envelope(&result)["error"];
        assert_eq!(error["code"], "busy");
        assert_eq!(
            error["hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("shutdown")),
            expected
        );
    }
}

#[test]
fn stop_observes_retirement_after_losing_initial_hello() {
    let e = Fixture::new();
    let (mut server, _) = serve(&e);
    let (_alias, listener, _) = intercept(&e);
    let lock = fs::File::open(e.root.join("tracker/server")).unwrap();
    server.0.kill().unwrap();
    server.0.wait().unwrap();
    lock.try_lock().unwrap();
    let mut stop = e
        .cli(&e.root)
        .args(["server", "stop", "--force"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (client, headers, _) = accept_private(&listener);
    assert!(headers.starts_with("GET /api/v1/server "));
    drop(client);
    std::thread::sleep(Duration::from_millis(250));
    assert!(
        stop.try_wait().unwrap().is_none(),
        "stop returned before ownership was released"
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    drop(lock);
    assert_eq!(
        data(&stop.wait_with_output().unwrap()),
        json!({"running":false})
    );
}

#[test]
fn stop_observes_drain_after_receipt_timeout() {
    let e = Fixture::new();
    let (mut server, _) = serve(&e);
    let (_alias, listener, original) = intercept(&e);
    let mut stop = e
        .cli(&e.root)
        .args(["server", "stop", "--force"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut probe, headers, body) = accept_private(&listener);
    let hello = forward(&original, &headers, &body);
    probe.write_all(&hello).unwrap();
    drop(probe);
    let (receipt, headers, _) = accept_private(&listener);
    assert!(headers.starts_with("POST /api/v1/server/stop/force "));
    // Hold the receipt connection open while the CLI observes the shutdown
    // state of the same still-owning instance through the status route.
    let (_, payload) = std::str::from_utf8(&hello)
        .unwrap()
        .split_once("\r\n\r\n")
        .unwrap();
    let mut status: Value = serde_json::from_str(payload).unwrap();
    status["shutdown"] =
        json!({"pid":server.0.id(),"force":true,"requests":0,"jobs":1,"worker":null});
    let first = Instant::now();
    while first.elapsed() < Duration::from_secs(5) {
        let (mut client, headers, _) = accept_private(&listener);
        assert!(headers.starts_with("GET /api/v1/server "));
        write!(client, "HTTP/1.0 200 OK\r\n\r\n{status}").unwrap();
    }
    assert!(stop.try_wait().unwrap().is_none());
    server.0.kill().unwrap();
    server.0.wait().unwrap();
    drop(receipt);
    // The last status connection can race the release; closing the proxy
    // gives it EOF without introducing a replacement instance.
    drop(listener);
    assert_eq!(
        data(&stop.wait_with_output().unwrap()),
        json!({"running":false})
    );
}

fn header<'a>(headers: &'a str, prefix: &str) -> Option<&'a str> {
    headers.lines().find_map(|line| line.strip_prefix(prefix))
}

fn read_request(client: UnixStream) -> (UnixStream, String, Vec<u8>) {
    client.set_nonblocking(false).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(client);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut headers).unwrap(), 0);
    }
    let mut body = vec![
        0;
        header(&headers, "Content-Length: ")
            .unwrap()
            .parse()
            .unwrap()
    ];
    reader.read_exact(&mut body).unwrap();
    (reader.into_inner(), headers, body)
}

fn forward(original: &Path, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut upstream = UnixStream::connect(original).unwrap();
    upstream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    upstream.write_all(headers.as_bytes()).unwrap();
    upstream.write_all(body).unwrap();
    let mut response = Vec::new();
    upstream.read_to_end(&mut response).unwrap();
    response
}

fn lose_first_reply(e: &Fixture, command: &mut Command) -> Value {
    let (_alias, listener, original) = intercept(e);
    let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
    let timeout = Duration::from_secs(5);
    let deadline = Instant::now() + timeout;
    let mut keys = Vec::new();
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline);
        let (client, _) = match listener.accept() {
            Ok(socket) => socket,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            Err(e) => panic!("{e}"),
        };
        let (mut client, headers, body) = read_request(client);
        let response = forward(&original, &headers, &body);
        if let Some(key) = header(&headers, "Idempotency-Key: ") {
            keys.push(key.to_owned());
            if keys.len() == 1 {
                assert!(response.starts_with(b"HTTP/1.0 200"));
                continue;
            }
        }
        client.write_all(&response).unwrap();
    }
    let receipt = data(&child.wait_with_output().unwrap());
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0], keys[1]);
    fs::rename(&original, original.with_file_name("api.sock")).unwrap();
    receipt
}

#[test]
fn runtime_retries_a_lost_send_receipt_without_delivering_twice() {
    let e = Fixture::new();
    let repo = e.init("api", "main");
    worker_catalog(&e, &[&repo], 1);
    e.create(&repo, ".", "Deliver once", &["--id", "00001"]);
    let (_server, _) = serve(&e);
    let run = e.trk(&e.root, &["run", "00001"]);
    assert_eq!(run["terminal"], "same-terminal");
    let receipt = lose_first_reply(&e, e.cli(&e.root).args(["send", "00001", "Only once"]));
    assert_eq!(receipt["terminal"], run["terminal"]);
    let deliveries = fs::read_to_string(repo.join("deliveries")).unwrap();
    assert_eq!(deliveries.matches("Only once").count(), 1, "{deliveries}");
    assert!(deliveries.contains("source=trk-send actor=\"human:fixture@example.com\""));
}

#[test]
fn shutdown_keeps_an_admitted_send_and_its_dependent_cli_alive() {
    let e = Fixture::new();
    let repo = e.init("api", "main");
    worker_catalog(&e, &[&repo], 1);
    let config = repo.join(".trk/config.toml");
    fs::write(&config, fs::read_to_string(&config).unwrap().replace(
        r#"echo "$1" >> deliveries"#,
        &format!(
            r#"touch send-entered; for i in $(seq 500); do if [ -f send-release ]; then {binary} --json show 00001 > dependent.json && echo "$1" >> deliveries; exit $?; fi; sleep 0.02; done; exit 1"#,
            binary = env!("CARGO_BIN_EXE_trk"),
        ),
    )).unwrap();
    e.create(&repo, ".", "Durable send", &["--id", "00001"]);
    let (mut server, _) = serve(&e);
    let run = e.trk(&e.root, &["run", "00001"]);
    let send = e
        .cli(&e.root)
        .args(["send", "00001", "Exactly one delivery during drain"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    until_shutdown(&mut || repo.join("send-entered").exists());
    let mut stop = e
        .cli(&e.root)
        .args(["server", "stop", "--force"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    until_shutdown(&mut || {
        let status = e.trk(&e.root, &["server", "status"]);
        status["shutdown"]["force"] == true && status["shutdown"]["store_jobs"] == 1
    });
    assert!(stop.try_wait().unwrap().is_none());
    assert!(server.0.try_wait().unwrap().is_none());
    assert!(!repo.join("deliveries").exists());
    let unrelated = e
        .cli(&e.root)
        .env(
            "_TRK_SERVER_CONTINUATION",
            "954c3d56-4e4c-4012-8cd4-87a764f7506e",
        )
        .args(["show", "00001"])
        .output()
        .unwrap();
    assert!(!unrelated.status.success());
    assert_eq!(envelope(&unrelated)["error"]["code"], "busy");
    fs::write(repo.join("send-release"), "").unwrap();
    assert_eq!(
        data(&send.wait_with_output().unwrap())["terminal"],
        run["terminal"]
    );
    assert_eq!(
        data(&stop.wait_with_output().unwrap()),
        json!({"running": false})
    );
    assert!(server.0.wait().unwrap().success());
    assert!(!e.root.join("tracker/server/api.sock").exists());
    let dependent: Value =
        serde_json::from_slice(&fs::read(repo.join("dependent.json")).unwrap()).unwrap();
    assert_eq!(dependent["data"]["id"], "00001");

    e.trk(&e.root, &["server", "start"]);
    assert_eq!(
        e.trk(&e.root, &["show", "00001"])["claim"]["run_id"],
        run["run_id"]
    );
    let deliveries = fs::read_to_string(repo.join("deliveries")).unwrap();
    assert_eq!(
        deliveries
            .matches("Exactly one delivery during drain")
            .count(),
        1
    );
    e.trk(&e.root, &["server", "stop"]);
}

#[test]
fn explicit_start_refuses_a_drain_that_begins_after_its_preflight() {
    let e = Fixture::new();
    let (server, _) = serve(&e);
    let mut draining = local(&e, "server");
    draining["shutdown"] = json!({
        "pid": server.0.id(), "force": false, "requests": 1, "jobs": 1, "worker": null,
    });
    let (_alias, listener, original) = intercept(&e);
    let start = e
        .cli(&e.root)
        .args(["server", "start"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    for (expected, inject_drain) in [
        ("GET /api/v1/server ", false),
        ("POST /api/v1/tracking/session ", false),
        ("POST /api/v1/tracking/read ", false),
        ("GET /api/v1/server ", true),
    ] {
        let mut client = None;
        until_shutdown(&mut || {
            if let Ok((stream, _)) = listener.accept() {
                client = Some(stream);
            }
            client.is_some()
        });
        let (mut client, headers, body) = read_request(client.unwrap());
        assert!(headers.starts_with(expected), "{headers}");
        if inject_drain {
            // The preflight already succeeded. This is the hello for the
            // actual startup negotiation, which must refuse the same owner.
            write!(client, "HTTP/1.0 200 OK\r\n\r\n{draining}").unwrap();
        } else {
            client
                .write_all(&forward(&original, &headers, &body))
                .unwrap();
        }
    }
    drop(listener);
    let output = start.wait_with_output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(envelope(&output)["error"]["code"], "busy");
    fs::rename(&original, original.with_file_name("api.sock")).unwrap();
}

#[test]
fn stop_waits_for_owner_release_after_a_lost_stop_acknowledgement() {
    let e = Fixture::new();
    let (mut owner, _) = serve(&e);
    let hello = local(&e, "server");
    e.trk(&e.root, &["server", "stop"]);
    assert!(owner.0.wait().unwrap().success());
    let dir = e.root.join("tracker/server");
    let lock = fs::File::open(&dir).unwrap();
    lock.try_lock().unwrap();
    let alias = tempfile::tempdir_in(".").unwrap();
    symlink(&dir, alias.path().join("s")).unwrap();
    let path = alias
        .path()
        .strip_prefix(std::env::current_dir().unwrap())
        .unwrap_or(alias.path())
        .join("s/api.sock");
    let listener = UnixListener::bind(path).unwrap();
    let mut stop = e
        .cli(&e.root)
        .args(["server", "stop", "--force"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut client, headers, _) = read_request(listener.accept().unwrap().0);
    assert!(headers.starts_with("GET /api/v1/server "));
    write!(client, "HTTP/1.0 200 OK\r\n\r\n{hello}").unwrap();
    drop(client);
    let (client, headers, _) = read_request(listener.accept().unwrap().0);
    assert!(headers.starts_with("POST /api/v1/server/stop/force "));
    assert_eq!(
        header(&headers, "If-Match: "),
        Some(hello["instance"].to_string().as_str())
    );
    // Lose the stop receipt and close the listener while ownership is still held.
    drop(listener);
    drop(client);
    std::thread::sleep(Duration::from_millis(300));
    assert!(stop.try_wait().unwrap().is_none());
    drop(lock);
    assert_eq!(
        data(&stop.wait_with_output().unwrap()),
        json!({"running":false})
    );
}

#[test]
fn override_launch_replay_returns_receipt_after_issue_is_claimed() {
    let e = Fixture::new();
    let repo = e.init("api", "main");
    worker_catalog(&e, &[&repo], 1);
    e.create(&repo, ".", "Launch once", &["--id", "00001"]);
    let (_server, _) = serve(&e);
    let run = lose_first_reply(
        &e,
        e.cli(&e.root)
            .args(["run", "00001", "--harness", "harnesses.local"]),
    );
    assert_eq!(run["terminal"], "same-terminal");
    assert_eq!(
        e.trk(&e.root, &["show", "00001"])["claim"]["run_id"],
        run["run_id"]
    );
    assert_eq!(
        fs::read_to_string(repo.join("launches"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn runtime_uses_the_callers_checkout_and_protects_only_the_callers_terminal() {
    let e = Fixture::new();
    let repo = e.init("api", "main");
    worker_catalog(&e, &[&repo], 1);
    let mut config = fs::OpenOptions::new()
        .append(true)
        .open(repo.join(".trk/config.toml"))
        .unwrap();
    writeln!(config, "close = ['true']").unwrap();
    e.create(&repo, ".", "Protect caller", &["--id", "00001"]);
    let status = ["worker", "status", "default", "--repo", "."];
    let cold = e.trk(&repo, &status);
    assert_eq!(cold["selection"]["issues"], json!(["00001"]));
    let run = e.trk(&repo, &["run", "00001", "--full"]);
    let workspace = Path::new(run["plan"]["workspace"]["cwd"].as_str().unwrap());
    assert!(!e.root.join("tracker/server/api.sock").exists());

    let (_server, _) = serve(&e);
    assert_eq!(e.trk(&repo, &status)["selection"]["issues"], json!([]));
    assert_eq!(e.trk(&e.root, &["sessions"])[0]["issue"], "00001");
    e.trk(&e.root, &["close", "00001", "--force"]);
    let plan = |cwd: &Path, terminal: &str| {
        data(
            &e.cli(cwd)
                .env("HC_TERMINAL_ID", terminal)
                .args(["gc", "00001", "--dry-run"])
                .output()
                .unwrap(),
        )["issues"][0]
            .take()
    };
    let own = plan(workspace, "same-terminal");
    assert_eq!(own["worktree"]["status"], "skipped", "{own}");
    assert_eq!(own["session"]["status"], "skipped", "{own}");
    let other = plan(&repo, "other-terminal");
    assert_eq!(other["worktree"]["status"], "removed", "{other}");
    assert_eq!(other["session"]["status"], "removed", "{other}");
    assert!(workspace.is_dir());
}

#[test]
fn runtime_wire_rejects_environment_maps_and_shell_commands() {
    let e = Fixture::new();
    let (_server, _) = serve(&e);
    let instance = format!("If-Match: {}", local(&e, "server")["instance"]);
    let session = |context: Value, status| {
        let caller = json!({"actor":"human:fixture@example.com","context":context});
        response(
            curl(&e, "http://localhost", "tracking/session")
                .args(["-H", &instance])
                .args(json_body(&caller.to_string())),
            status,
        )
    };
    session(json!({"cwd":e.root,"env":{"PATH":"/untrusted"}}), 422);
    let call = |route, body: Value, status| {
        let grant = session(json!({"cwd":e.root}), 200);
        let key = format!("Idempotency-Key: {}", uuid::Uuid::new_v4());
        writes::request(
            curl(&e, "http://localhost", route)
                .args(["-H", &instance, "-H", &key])
                .args(json_body(&body.to_string())),
            grant["token"].as_str().unwrap(),
            status,
        )
    };
    let sessions = call("tracking/read", json!({"runtime":{"sessions":{}}}), 200);
    assert_eq!(sessions["Ok"]["data"], json!([]), "{sessions}");
    for action in [
        json!({"shell":{"command":"false"}}),
        json!({"send":{"id":"00001","text":"message","command":"false"}}),
    ] {
        call(
            "tracking/write",
            json!({"change":{"runtime":action},"dry_run":false}),
            422,
        );
    }
}

#[test]
fn incompatible_owner_cannot_be_bypassed_by_tracking_clients() {
    let e = writes::setup();
    let (server, _) = serve(&e);
    let config = e.root.join("tracker/config.toml");
    let original = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        original.replace("owner@example.org", "changed@example.org"),
    )
    .unwrap();
    for args in [
        &["show", "00001"][..],
        &["note", "00001", "must not commit"],
        &["sessions"],
        &["run", "00001", "--dry-run"],
        &["run", "00001", "--print"],
        &["queue", "status"],
    ] {
        let error = e.fail(args, "invalid_state");
        assert!(error["hint"].as_str().unwrap().contains("trk server stop"));
    }
    drop(server);
    let issue = e.trk(&e.root, &["show", "00001", "--with", "notes"]);
    assert_eq!(issue["notes"], json!([]));
    assert_eq!(issue["state"], "open");
    assert_eq!(e.trk(&e.root, &["runs", "00001"]), json!([]));
}
