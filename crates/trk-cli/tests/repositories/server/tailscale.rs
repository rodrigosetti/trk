use super::*;
use writes::{OWNER, request};

const HOST: &str = "phone.fixture.ts.net:8444";
const ORIGIN: &str = "https://phone.fixture.ts.net:8444";

fn cli(e: &Fixture) -> Command {
    let mut cmd = e.command(env!("CARGO_BIN_EXE_trk"), &e.root);
    cmd.env("PATH", &e.root)
        .env("SERVE_FIXTURE", &e.root)
        .args(["dashboard", "--tailscale", "--no-open"]);
    cmd
}

fn install(e: &Fixture) {
    let exe = e.root.join("tailscale");
    fs::write(&exe, include_str!("tailscale.sh")).unwrap();
    fs::set_permissions(exe, fs::Permissions::from_mode(0o700)).unwrap();
}

fn start_remote(e: &Fixture) -> (Process, String) {
    let mut child = Process(
        cli(e)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut url = String::new();
    BufReader::new(child.0.stdout.take().unwrap())
        .read_line(&mut url)
        .unwrap();
    assert_eq!(url.trim(), format!("{ORIGIN}/"));
    let target = fs::read_to_string(e.root.join("target")).unwrap();
    (child, target.trim().into())
}

fn remote(e: &Fixture, target: &str, path: &str) -> Command {
    let mut cmd = curl(e, target, path);
    cmd.args(["-H", &format!("Host: {HOST}")]);
    cmd
}

fn bootstrap(e: &Fixture) -> Value {
    let pairing = response(
        curl(e, "http://localhost", "bootstrap").args([
            "--unix-socket",
            "tracker/tailscale/api.sock",
            "-X",
            "POST",
        ]),
        200,
    );
    assert_eq!(pairing["origin"], ORIGIN);
    pairing
}

fn serve_pid(e: &Fixture) -> Pid {
    let raw = fs::read_to_string(e.root.join("pid")).unwrap();
    let id = raw.trim().parse::<i32>().unwrap();
    assert!(id > 1);
    Pid::from_raw(id).unwrap()
}

fn stop(e: &Fixture, mut owner: Process) {
    kill_process(Pid::from_child(&owner.0), Signal::TERM).unwrap();
    assert!(owner.0.wait().unwrap().success());
    stopped(e);
}

fn stopped(e: &Fixture) {
    assert!(!e.root.join("tracker/tailscale/api.sock").exists());
    let pid = serve_pid(e);
    for _ in 0..100 {
        if rustix::process::test_kill_process(pid) == Err(rustix::io::Errno::SRCH) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("Serve process still alive");
}

#[test]
fn only_the_local_listener_resumes_the_enabled_queue() {
    let e = writes::setup();
    install(&e);
    e.trk(&e.root, &["queue", "start", "--no-gc"]);
    e.trk(&e.root, &["server", "stop"]);
    let (remote, _) = start_remote(&e);
    let status = || e.trk(&e.root, &["queue", "status"]);
    assert_eq!(status()["status"], "down");
    let (local, _) = serve(&e);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let state = status();
        if state["runner"]["pid"] == local.0.id() {
            assert_eq!(state["supervisor"]["pid"], local.0.id());
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{state}");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    stop(&e, remote);
    assert_eq!(status()["runner"]["pid"], local.0.id());
    e.trk(&e.root, &["queue", "stop"]);
    assert_eq!(status()["status"], "stopped");
}

#[test]
fn queued_tailnet_resume_starts_local_scheduler_and_preserves_receipt_on_start_failure() {
    for block_start in [false, true] {
        let (e, mut store) = writes::sessions::full_worker();
        install(&e);
        let (owner, target) = start_remote(&e);
        let from = format!("Origin: {ORIGIN}");
        let session = pair(
            remote(&e, &target, "session").args(["-H", &from]),
            bootstrap(&e)["code"].as_str().unwrap(),
            200,
        );
        let token = session["token"].as_str().unwrap();
        let history = request(&mut remote(&e, &target, "issues/00001/runs"), token, 200);
        let current = &history["current"];
        let body = json!({"resume": {
            "issue":"00001", "run_id":current["run_id"], "generation":current["generation"],
            "wait_id":current["wait_id"], "message":"Continue after review"
        }})
        .to_string();
        let key = format!("Idempotency-Key: {}", uuid::Uuid::new_v4());
        let submit = || {
            request(
                remote(&e, &target, "session-actions")
                    .args(["-H", &from, "-H", &key])
                    .args(json_body(&body)),
                token,
                200,
            )
        };
        let status = || e.trk(&e.root, &["server", "status"]);
        assert_eq!(status()["running"], false);
        if block_start {
            // A directory in place of the private start lock refuses startup.
            let dir = e.root.join("tracker/server");
            fs::create_dir_all(dir.join("start.lock")).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let receipt = submit();
        assert_eq!(
            receipt,
            json!({"run_id":current["run_id"],"outcome":"queued","delivered":false})
        );
        assert_eq!(submit(), receipt);
        assert_eq!(status()["running"], !block_start);
        let pending = store
            .read(None, |c| c.resumption("00001"))
            .unwrap()
            .unwrap();
        assert_eq!(pending.actor, OWNER);
        assert_eq!(pending.wait_id, current["wait_id"]);
        stop(&e, owner);
        if !block_start {
            store
                .write("agent:omp:running", false, |c| {
                    c.release_claim("00002", false, Some("Capacity available"))
                })
                .unwrap();
            // Read the local socket directly: a CLI show could start a missing listener.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let issue = local(&e, "issues/00001");
                if issue["claim"]["authority_generation"] == 2 {
                    assert_eq!(issue["claim"]["run_id"], current["run_id"]);
                    break;
                }
                assert!(std::time::Instant::now() < deadline, "{issue}");
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            e.trk(&e.root, &["server", "stop"]);
        }
    }
}

#[test]
fn same_operator_separate_origins_and_credentials() {
    let e = writes::setup();
    install(&e);
    let (_local, origin) = serve(&e);
    let (owner, target) = start_remote(&e);
    let out = cli(&e).output().unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        format!("{ORIGIN}/")
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("--tailscale --no-open"));
    assert!(!stderr.contains("One-use pairing code"));
    assert!(stderr.contains("code execution") && stderr.contains(OWNER));
    let bootstrap = bootstrap(&e);
    let secret = bootstrap["code"].as_str().unwrap();
    let local_code = code(&e, &origin);
    let from = format!("Origin: {ORIGIN}");
    let local_from = format!("Origin: {origin}");
    let session = || remote(&e, &target, "session");
    pair(&mut session(), secret, 403);
    pair(
        session().args(["-H", &local_from, "-H", "X-Forwarded-Proto: https"]),
        secret,
        403,
    );
    pair(session().args(["-H", &from, "-H", &from]), secret, 400);
    pair(session().args(["-H", &from]), &local_code, 401);
    pair(
        curl(&e, &origin, "session").args(["-H", &local_from]),
        secret,
        401,
    );
    pair(&mut curl(&e, "http://localhost", "session"), secret, 401);
    let human = pair(
        curl(&e, &origin, "session").args(["-H", &local_from]),
        &local_code,
        200,
    );
    let human = human["token"].as_str().unwrap();
    let operator = pair(
        session().args([
            "-H",
            &from,
            "-H",
            "Tailscale-User-Login: someone@example.org",
        ]),
        secret,
        200,
    );
    let operator = operator["token"].as_str().unwrap();
    writes::sessions::terminal::remote(&target, HOST, ORIGIN, operator, &origin);
    pair(session().args(["-H", &from]), secret, 401);
    assert_eq!(
        request(&mut session(), operator, 200),
        json!({"kind":"human","actor":OWNER})
    );
    assert_eq!(
        request(&mut curl(&e, &origin, "session"), human, 200)["kind"],
        "human"
    );
    request(&mut session(), human, 401);
    request(&mut curl(&e, &origin, "session"), operator, 401);
    request(&mut curl(&e, "http://localhost", "session"), operator, 401);
    let activity = || remote(&e, &target, "session/activity");
    request(
        activity().args(["-X", "POST", "-H", &local_from]),
        operator,
        403,
    );
    request(activity().args(["-X", "POST", "-H", &from]), human, 401);
    request(activity().args(["-X", "POST", "-H", &from]), operator, 204);
    request(
        curl(&e, &target, "dashboard").args([
            "-H",
            &format!("X-Forwarded-Host: {HOST}"),
            "-H",
            "X-Forwarded-Proto: https",
        ]),
        operator,
        403,
    );
    request(
        remote(&e, &target, "dashboard").args(["-H", "Origin: https://other.ts.net"]),
        operator,
        403,
    );
    for path in [
        "dashboard",
        "issues/00001",
        "events",
        "activity",
        "openapi.json",
    ] {
        response(&mut remote(&e, &target, path), 401);
    }
    assert_eq!(
        request(&mut remote(&e, &target, "issues/00001"), operator, 200)["title"],
        "Assigned"
    );
    for path in ["activity", "openapi.json"] {
        assert_eq!(
            request(&mut remote(&e, &target, path), operator, 200),
            local(&e, path)
        );
    }
    request(
        remote(&e, &target, "bootstrap").args(["-H", &from, "-X", "POST"]),
        operator,
        404,
    );
    request(
        curl(&e, "http://localhost", "dashboard")
            .args(["--unix-socket", "tracker/tailscale/api.sock"]),
        operator,
        404,
    );
    let note = json!({"note":{"issue":"00001","body":"Only once"}}).to_string();
    let key = format!("Idempotency-Key: {}", uuid::Uuid::new_v4());
    request(
        curl(&e, "http://localhost", "operations")
            .args(["-H", &key])
            .args(json_body(&note)),
        operator,
        401,
    );
    request(
        remote(&e, &target, "operations")
            .args(["-H", &from, "-H", &key])
            .args(json_body(&note)),
        human,
        401,
    );
    for headers in [
        vec![],
        vec!["Origin: null"],
        vec![&local_from],
        vec!["Origin: http://phone.fixture.ts.net:8444"],
        vec![&from, "Sec-Fetch-Site: cross-site"],
    ] {
        let mut cmd = remote(&e, &target, "operations");
        for header in headers {
            cmd.args(["-H", header]);
        }
        request(cmd.args(["-H", &key]).args(json_body(&note)), operator, 403);
    }
    assert_eq!(local(&e, "issues/00001")["notes"], json!([]));
    for _ in 0..2 {
        request(
            remote(&e, &target, "operations")
                .args(["-H", &from, "-H", &key])
                .args(json_body(&note)),
            operator,
            200,
        );
    }
    let saved = local(&e, "issues/00001");
    assert_eq!(saved["notes"].as_array().unwrap().len(), 1);
    assert_eq!(saved["notes"][0]["actor"], OWNER);
    request(session().args(["-H", &from, "-X", "DELETE"]), operator, 204);
    request(&mut session(), operator, 401);
    stop(&e, owner);
    let calls = fs::read_to_string(e.root.join("calls")).unwrap();
    assert_eq!(
        calls
            .lines()
            .filter(|line| *line != "serve status --json" && !line.starts_with("status "))
            .collect::<Vec<_>>(),
        [format!("serve --https=8444 {target}")]
    );
    request(&mut curl(&e, &origin, "session"), human, 200);
}

#[test]
fn managed_grants_stay_scoped_to_the_issuing_server() {
    let e = writes::setup();
    let (_store, run) = writes::managed(&e);
    install(&e);
    let (_local, origin) = serve(&e);
    let (owner, target) = start_remote(&e);
    let from = format!("Origin: {ORIGIN}");
    let pairing = bootstrap(&e);
    let session = pair(
        remote(&e, &target, "session").args(["-H", &from]),
        pairing["code"].as_str().unwrap(),
        200,
    );
    let operator = session["token"].as_str().unwrap();
    let id = uuid::Uuid::new_v4();
    let grant = json!({"delegate":{"run_id":run,"generation":1}}).to_string();
    let delegate = |token: &str, status| {
        request(
            remote(&e, &target, "operations")
                .args(["-H", &from, "-H", &format!("Idempotency-Key: {id}")])
                .args(json_body(&grant)),
            token,
            status,
        )
    };
    let issued = delegate(operator, 200);
    let agent = issued["token"].as_str().unwrap();
    assert_eq!(delegate(operator, 409)["error"]["code"], "outcome_unknown");
    delegate(agent, 403);
    request(&mut curl(&e, &origin, "session"), agent, 401);
    assert_eq!(
        request(&mut remote(&e, &target, "session"), agent, 200)["issue"],
        "00001"
    );
    let revoke = format!("agent-sessions/{id}");
    for (token, status) in [(agent, 403), (operator, 204)] {
        request(
            remote(&e, &target, &revoke).args(["-H", &from, "-X", "DELETE"]),
            token,
            status,
        );
    }
    request(&mut remote(&e, &target, "session"), agent, 401);
    stop(&e, owner);
}

#[test]
fn changed_identity_requires_restart_and_never_upgrades_a_reader() {
    let e = writes::setup();
    install(&e);
    let config = e.root.join("tracker/config.toml");
    let configured = fs::read(&config).unwrap();
    fs::write(
        &config,
        "schema = 2\nuse = \"std.compositions.local\"\n[imports]\nstd = \"builtin:standard@1\"\n",
    )
    .unwrap();
    let (owner, target) = start_remote(&e);
    let from = format!("Origin: {ORIGIN}");
    let session = || remote(&e, &target, "session");
    let exchange = |code: &Value| {
        pair(
            session().args(["-H", &from]),
            code["code"].as_str().unwrap(),
            200,
        )
    };
    let first = exchange(&bootstrap(&e));
    let pending = bootstrap(&e);
    fs::write(&config, configured).unwrap();
    let refused = cli(&e).output().unwrap();
    assert!(!refused.status.success() && refused.stdout.is_empty());
    assert!(
        String::from_utf8(refused.stderr)
            .unwrap()
            .contains("stop the foreground server")
    );
    let second = exchange(&pending);
    for credential in [&first, &second] {
        let reader = credential["token"].as_str().unwrap();
        assert_eq!(
            request(&mut session(), reader, 200),
            json!({"kind":"reader"})
        );
        request(
            remote(&e, &target, "session/activity").args(["-X", "POST", "-H", &from]),
            reader,
            204,
        );
        let issue = request(&mut remote(&e, &target, "issues/00001"), reader, 200);
        for path in ["sessions", "issues/00001/runs", "issues/00001/gates"] {
            request(&mut remote(&e, &target, path), reader, 403);
        }
        for (path, body) in [
            ("run-preview", json!({"issue":"00001"})),
            ("session-actions", json!({})),
            ("catalog", json!({})),
            (
                "preview",
                json!({"claim":{"issue":"00001","revision":issue["revision"]}}),
            ),
            (
                "operations",
                json!({"note":{"issue":"00001","body":"denied"}}),
            ),
            (
                "operations",
                json!({"create_epic":{"name":"denied","description":"denied"}}),
            ),
            (
                "operations",
                json!({"edit_epic":{"name":"denied","revision":"unused","new_name":"other","description":""}}),
            ),
            (
                "operations",
                json!({"archive_epic":{"name":"denied","revision":"unused"}}),
            ),
        ] {
            request(
                remote(&e, &target, path)
                    .args([
                        "-H",
                        &from,
                        "-H",
                        "Tailscale-User-Login: owner@example.org",
                        "-H",
                        &format!("Idempotency-Key: {}", uuid::Uuid::new_v4()),
                    ])
                    .args(json_body(&body.to_string())),
                reader,
                403,
            );
        }
    }
    let issue = e.trk(&e.root, &["show", "00001", "--with", "notes"]);
    assert_eq!(issue["notes"], json!([]));
    assert_eq!(issue["state"], "open");
    assert_eq!(e.trk(&e.root, &["epic", "list"]), json!([]));
    stop(&e, owner);
    fs::remove_file(e.root.join("target")).unwrap();
    let (owner, restarted) = start_remote(&e);
    request(
        &mut remote(&e, &restarted, "session"),
        first["token"].as_str().unwrap(),
        401,
    );
    assert_eq!(bootstrap(&e)["tailnet_actor"], OWNER);
    stop(&e, owner);
}

#[test]
fn rejects_unavailable_unsafe_and_conflicting_serve_without_printing_secrets() {
    let e = Fixture::new();
    let check = |mode: &str, hint: &str| {
        let out = cli(&e).env("FAILURE", mode).output().unwrap();
        assert!(!out.status.success() && out.stdout.is_empty(), "{mode}");
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(err.contains(hint), "{mode}: {err}");
        assert!(!err.contains("private CLI diagnostic") && !err.contains("pairing code"));
        assert!(!e.root.join("tracker/tailscale/api.sock").exists());
    };
    check("missing", "PATH");
    install(&e);
    for mode in ["offline", "denied", "invalid"] {
        check(mode, "tailscale status");
    }
    check("name", "MagicDNS");
    check("unknown", "serve status");
    for mode in ["conflict", "funnel", "foreground"] {
        check(mode, "8444");
    }
    assert!(
        !fs::read_to_string(e.root.join("calls"))
            .unwrap()
            .contains("--https")
    );
    check("permission", "permissions");
    for mode in ["wrong", "public"] {
        check(mode, "8444");
        stopped(&e);
        fs::remove_file(e.root.join("target")).unwrap();
    }
}

#[test]
fn losing_serve_ends_the_dashboard() {
    let e = Fixture::new();
    install(&e);
    let (mut owner, _) = start_remote(&e);
    kill_process(serve_pid(&e), Signal::TERM).unwrap();
    assert!(!owner.0.wait().unwrap().success());
    stopped(&e);
}
