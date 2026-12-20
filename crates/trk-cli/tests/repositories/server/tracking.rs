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
        session().args(["-H", "If-Match: \"stale\"", "--json", &body]),
        412,
    );
    let grant = response(session().args(["-H", &instance, "--json", &body]), 200);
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
    let auth = format!("Authorization: Bearer {}", grant["token"].as_str().unwrap());
    let change =
        json!({"change":{"lifecycle":{"renew":{"id":"00001"}}},"dry_run":false}).to_string();
    let old = |status| {
        response(
            curl(&e, "http://localhost", "tracking/write")
                .args(["-H", &instance, "-H", &auth, "-H", &key, "--json", &change]),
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
fn client_recovers_a_lost_commit_response_without_a_second_note() {
    let e = writes::setup();
    let (_server, _) = serve(&e);
    let receipt = lose_first_reply(&e, e.cli(&e.root).args(["note", "00001", "Only once"]));
    let notes = e.trk(&e.root, &["show", "00001", "--with", "notes"]);
    assert_eq!(notes["notes"].as_array().unwrap().len(), 1);
    assert_eq!(notes["notes"][0]["seq"], receipt["seq"]);
}

fn lose_first_reply(e: &Fixture, command: &mut Command) -> Value {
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
        client.set_nonblocking(false).unwrap();
        client.set_read_timeout(Some(timeout)).unwrap();
        let mut reader = BufReader::new(client);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut headers).unwrap(), 0);
        }
        let header = |name| headers.lines().find_map(|line| line.strip_prefix(name));
        let mut body = vec![0; header("Content-Length: ").unwrap().parse().unwrap()];
        reader.read_exact(&mut body).unwrap();
        let mut upstream = UnixStream::connect(&original).unwrap();
        upstream.set_read_timeout(Some(timeout)).unwrap();
        upstream.write_all(headers.as_bytes()).unwrap();
        upstream.write_all(&body).unwrap();
        let mut response = Vec::new();
        upstream.read_to_end(&mut response).unwrap();
        if let Some(key) = header("Idempotency-Key: ") {
            keys.push(key.to_owned());
            if keys.len() == 1 {
                assert!(response.starts_with(b"HTTP/1.0 200"));
                continue;
            }
        }
        reader.get_mut().write_all(&response).unwrap();
    }
    let receipt = data(&child.wait_with_output().unwrap());
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0], keys[1]);
    fs::rename(original, socket).unwrap();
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
            curl(&e, "http://localhost", "tracking/session").args([
                "-H",
                &instance,
                "--json",
                &caller.to_string(),
            ]),
            status,
        )
    };
    session(json!({"cwd":e.root,"env":{"PATH":"/untrusted"}}), 422);
    let call = |route, body: Value, status| {
        let grant = session(json!({"cwd":e.root}), 200);
        let key = format!("Idempotency-Key: {}", uuid::Uuid::new_v4());
        writes::request(
            curl(&e, "http://localhost", route).args([
                "-H",
                &instance,
                "-H",
                &key,
                "--json",
                &body.to_string(),
            ]),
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
