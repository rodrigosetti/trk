use rustix::process::{Pid, Signal, kill_process};
use std::io::{BufRead, BufReader, Read, Write as _};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::process::{Child, ChildStdout};

use super::*;

#[path = "server/lifecycle.rs"]
mod lifecycle;
#[path = "server/tailscale.rs"]
mod tailscale;
#[path = "server/tracking.rs"]
mod tracking;
#[path = "server/writes.rs"]
mod writes;

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(e: &Fixture) -> Process {
    Process(
        e.cli(&e.root)
            .args(["server", "run"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    )
}

fn startup(child: &mut Process) -> Value {
    Value::deserialize(&mut serde_json::Deserializer::from_reader(
        child.0.stdout.as_mut().unwrap(),
    ))
    .unwrap()
}

fn serve(e: &Fixture) -> (Process, String) {
    let mut server = start(e);
    let ready = startup(&mut server);
    assert_eq!(ready["ok"], true, "{ready}");
    assert_eq!(
        ready["data"]["socket"],
        e.root.join("tracker/server/api.sock").to_str().unwrap()
    );
    (server, ready["data"]["origin"].as_str().unwrap().into())
}

use serde::Deserialize;

fn curl(e: &Fixture, origin: &str, path: &str) -> Command {
    let mut cmd = e.command("curl", &e.root);
    cmd.args(["-q", "-sS", "--noproxy", "*", "--max-time", "8"]);
    if origin == "http://localhost" {
        cmd.args(["--unix-socket", "tracker/server/api.sock"]);
    }
    cmd.arg(format!("{origin}/api/v1/{path}"));
    cmd
}

// Ubuntu 22.04 ships curl 7.81, before --json. Keep @- for pairing secrets.
fn json_body(body: &str) -> [&str; 6] {
    [
        "-H",
        "Content-Type: application/json",
        "-H",
        "Accept: application/json",
        "--data-binary",
        body,
    ]
}

fn response(cmd: &mut Command, expected: u16) -> Value {
    let out = cmd.args(["-w", "\n%{http_code}"]).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = String::from_utf8(out.stdout).unwrap();
    let (body, status) = raw.rsplit_once('\n').unwrap();
    assert_eq!(status, expected.to_string());
    if expected == 200 {
        serde_json::from_str(body).unwrap()
    } else {
        Value::Null
    }
}

fn local(e: &Fixture, path: &str) -> Value {
    response(&mut curl(e, "http://localhost", path), 200)
}

#[test]
fn singleton_stale_recovery_private_permissions_and_independent_homes() {
    let e = Fixture::new();
    let other = Fixture::new();
    let mut a = start(&e);
    let mut b = start(&e);
    let first = startup(&mut a);
    let second = startup(&mut b);
    assert_ne!(first["ok"], second["ok"], "{first} {second}");
    let (mut active, mut refused) = if first["ok"] == true { (a, b) } else { (b, a) };
    assert!(!refused.0.wait().unwrap().success());
    let (_second, origin) = serve(&other);
    assert!(origin.starts_with("http://127.0.0.1:"));
    let repo = e.init("api", "main");
    e.create(&repo, ".", "Only here", &[]);
    assert_eq!(local(&e, "dashboard")["issues"][0]["title"], "Only here");
    assert_eq!(local(&other, "dashboard")["issues"], json!([]));
    let socket = e.root.join("tracker/server/api.sock");
    assert_eq!(
        fs::metadata(socket.parent().unwrap()).unwrap().mode() & 0o777,
        0o700
    );
    let meta = fs::metadata(&socket).unwrap();
    assert_eq!(meta.mode() & 0o777, 0o600);
    active.0.kill().unwrap();
    active.0.wait().unwrap();
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(startup(&mut start(&e))["ok"], false);
    e.fail(&["dashboard"], "internal");
    assert_eq!(fs::metadata(&socket).unwrap().ino(), meta.ino());
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
    let (mut restarted, _) = serve(&e);
    assert_eq!(local(&e, "dashboard")["issues"][0]["title"], "Only here");
    kill_process(Pid::from_child(&restarted.0), Signal::TERM).unwrap();
    assert!(restarted.0.wait().unwrap().success());
    let mut notice = String::new();
    restarted
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut notice)
        .unwrap();
    assert!(
        notice.contains("Draining server") && notice.contains("trk server stop --force"),
        "{notice}"
    );
    assert!(!socket.exists());
    symlink(e.root.join("tracker/trk.db"), &socket).unwrap();
    assert_eq!(startup(&mut start(&e))["ok"], false);
    // A machine dashboard is an API client too. An unsafe endpoint is not
    // a stopped service: refuse it without following or replacing the link.
    e.fail(&["dashboard"], "internal");
    assert!(socket.is_symlink());
    assert_eq!(
        fs::read_link(&socket).unwrap(),
        e.root.join("tracker/trk.db")
    );
    fs::remove_file(&socket).unwrap();
    assert_eq!(
        e.trk(&e.root, &["dashboard"])["issues"][0]["title"],
        "Only here"
    );
    assert!(!socket.exists());
}

#[test]
fn exact_detail_filtered_edges_and_cli_content_tokens() {
    let e = Fixture::new();
    let left = e.init("web", "main");
    let right = e.init("api", "main");
    e.create(&right, ".", "External", &["--id", "api-004kq"]);
    let item = e.create(
        &left,
        ".",
        "Dependent",
        &["--id", "00001", "--blocked-by", "api-004kq"],
    );
    let (_server, _) = serve(&e);
    let route = format!(
        "dashboard?repo={}",
        item["repository"]["id"].as_str().unwrap()
    );
    let before = local(&e, &route);
    assert_eq!(before["issues"].as_array().unwrap().len(), 1);
    assert_eq!(before["issues"][0]["group"], "blocked");
    assert_eq!(before["issues"][0]["blocked_by"][0]["id"], "api-004kq");
    assert_eq!(
        before["etag"],
        e.trk(&left, &["dashboard", "--repo", "."])["etag"]
    );
    let tag = format!("If-None-Match: W/\"{}\"", before["etag"].as_str().unwrap());
    response(curl(&e, "http://localhost", &route).args(["-H", &tag]), 304);
    e.trk(&right, &["close", "api-004kq", "-m", "done"]);
    let after = response(curl(&e, "http://localhost", &route).args(["-H", &tag]), 200);
    assert_eq!(after["issues"][0]["group"], "ready");
    assert_ne!(before["etag"], after["etag"]);
    e.trk(&left, &["note", "00001", "</pre><script>alert(1)</script>"]);
    let detail = local(&e, "issues/00001");
    assert_eq!(detail["id"], "00001");
    assert_eq!(
        detail["notes"][0]["body"],
        "</pre><script>alert(1)</script>"
    );
    assert_eq!(detail["events"], local(&e, "activity?issue=00001"));
    assert_eq!(detail["events"], e.trk(&left, &["log", "00001"]));
    e.trk(&left, &["note", "api-004kq", "See (#00001)."]);
    e.trk(
        &left,
        &["note", "00001", "π (#api-004kq); #004kq #Api-004kq"],
    );
    let external = local(&e, "issues/api-004kq");
    assert_eq!(external["id"], "api-004kq");
    assert_eq!(external["references"][0]["id"], "00001");
    assert_eq!(external["references"][0]["resolved"], true);
    let resolved = json!({"start": 4, "end": 14, "id": "api-004kq", "resolved": true});
    assert_eq!(local(&e, "issues/00001")["references"], json!([resolved]));
    let cli = e.trk(&left, &["show", "00001", "--mentions"]);
    assert_eq!(
        cli["mentions"]["notes"].as_array().unwrap().last().unwrap()["mentions"],
        json!([resolved, {"start": 17, "end": 23, "id": "004kq", "resolved": false}])
    );
    e.fail(&["show", "004kq"], "not_found");
    e.fail(&["dep", "add", "004kq", "--blocks", "00001"], "not_found");
    assert_eq!(
        local(&e, "activity"),
        e.trk(&right, &["dashboard"])["activity"]
    );
    for path in [
        "issues/1",
        "issues/api-004KQ",
        "issues/api-004k",
        "issues/004kq",
        "activity?issue=0001",
        "dashboard?repo=missing",
    ] {
        response(&mut curl(&e, "http://localhost", path), 404);
    }
}

fn code(e: &Fixture, origin: &str) -> String {
    let bootstrap = response(
        curl(e, "http://localhost", "bootstrap").args(["-X", "POST"]),
        200,
    );
    assert_eq!(bootstrap["origin"], origin);
    bootstrap["code"].as_str().unwrap().into()
}

fn pair(cmd: &mut Command, code: &str, status: u16) -> Value {
    let mut child = cmd
        .args(json_body("@-"))
        .args(["-w", "\n%{http_code}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    write!(child.stdin.take().unwrap(), "{}", json!({"code":code})).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let raw = String::from_utf8(out.stdout).unwrap();
    let (body, actual) = raw.rsplit_once('\n').unwrap();
    assert_eq!(actual, status.to_string());
    assert!(!body.contains(code));
    serde_json::from_str(body).unwrap()
}

fn exchange(e: &Fixture, origin: &str, from: &str, code: &str, expected: u16) -> Value {
    pair(
        curl(e, origin, "session").args(["-H", &format!("Origin: {from}")]),
        code,
        expected,
    )
}

#[test]
fn headless_dashboard_reuses_the_home_without_putting_credentials_in_urls() {
    let e = Fixture::new();
    let repo = e.init("console", "main");
    let created = e.create(&repo, ".", "Show here", &[]);
    let (_server, origin) = serve(&e);
    let out = e
        .command(env!("CARGO_BIN_EXE_trk"), &repo)
        .args(["dashboard", "--no-open", "--repo", "."])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        format!(
            "{origin}/#repo={}",
            created["repository"]["id"].as_str().unwrap()
        )
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(!stderr.contains("One-use pairing code"));
    let fresh = code(&e, &origin);
    exchange(&e, &origin, &origin, &fresh, 200);
    exchange(&e, &origin, &origin, &fresh, 401);
}

#[test]
fn web_launch_refuses_old_storage_without_migration_or_server_start() {
    let e = Fixture::new();
    let db = e.root.join("tracker/trk.db");
    rusqlite::Connection::open(&db)
        .unwrap()
        .pragma_update(None, "user_version", 29)
        .unwrap();
    let before = fs::read(&db).unwrap();
    let out = e
        .command(env!("CARGO_BIN_EXE_trk"), &e.root)
        .args(["dashboard", "--no-open"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(fs::read(&db).unwrap(), before);
    assert!(!e.root.join("tracker/server").exists());
}

#[test]
fn pairing_is_single_use_same_origin_and_home_bound() {
    let e = Fixture::new();
    let (mut server, origin) = serve(&e);
    let other = Fixture::new();
    let (_server, other_origin) = serve(&other);
    for path in [
        "dashboard",
        "scheduler",
        "issues/00001",
        "activity",
        "events",
        "openapi.json",
        "bootstrap",
    ] {
        response(&mut curl(&e, &origin, path), 401);
    }
    let code = code(&e, &origin);
    exchange(&e, &origin, "http://evil.test", &code, 403);
    exchange(&e, &origin, "null", &code, 403);
    exchange(&other, &other_origin, &other_origin, &code, 401);
    let session = exchange(&e, &origin, &origin, &code, 200);
    exchange(&e, &origin, &origin, &code, 401);
    let token = session["token"].as_str().unwrap();
    let auth = format!("Authorization: Bearer {token}");
    response(
        curl(&other, &other_origin, "dashboard").args(["-H", &auth]),
        401,
    );
    response(
        &mut curl(&e, &origin, &format!("dashboard?token={token}")),
        401,
    );
    for header in [
        "Host: evil.test",
        "Origin: http://evil.test",
        "Sec-Fetch-Site: same-site",
    ] {
        response(
            curl(&e, &origin, "dashboard").args(["-H", &auth, "-H", header]),
            403,
        );
    }
    let schema = response(curl(&e, &origin, "openapi.json").args(["-H", &auth]), 200);
    assert_eq!(schema["openapi"], "3.1.0");
    assert_eq!(
        schema["components"]["schemas"]["Issue"]["properties"]["id"]["type"],
        "string"
    );
    let read = curl(&e, &origin, "dashboard")
        .args(["-i", "-H", &auth])
        .output()
        .unwrap();
    let body = String::from_utf8(read.stdout).unwrap().to_lowercase();
    assert!(body.contains("200 ok") && body.contains("content-type: application/json"));
    assert!(body.contains("cache-control: no-store") && body.contains("nosniff"));
    assert!(
        body.contains("frame-ancestors 'none'") && body.contains("referrer-policy: no-referrer")
    );
    assert!(!body.contains("set-cookie:") && !body.contains("access-control-allow-origin:"));
    server.0.kill().unwrap();
    server.0.wait().unwrap();
    let mut logs = String::new();
    server
        .0
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut logs)
        .unwrap();
    server
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut logs)
        .unwrap();
    for secret in [token, &code] {
        assert!(!body.contains(secret) && !origin.contains(secret) && !logs.contains(secret));
    }
}

struct Stream(BufReader<ChildStdout>, Process);

impl Stream {
    fn subscribe(e: &Fixture, origin: &str, auth: &str, last: &str) -> Self {
        let mut child = curl(e, origin, "events")
            .args(["-N", "-H", auth, "-H", &format!("Last-Event-ID: {last}")])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self(BufReader::new(child.stdout.take().unwrap()), Process(child))
    }

    fn event(&mut self, kind: &str) -> String {
        let mut event = String::new();
        while !event.ends_with("\n\n") {
            assert!(
                self.0.read_line(&mut event).unwrap() > 0,
                "stream ended: {:?}",
                self.1.0.try_wait()
            );
        }
        assert!(event.contains(&format!("event: {kind}\n")), "{event}");
        let data = event
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .unwrap();
        assert!(event.contains(&format!("id: {data}\n")));
        data.into()
    }
}

#[test]
fn streams_follow_writes_and_liveness_then_resync_after_a_gap() {
    let e = Fixture::new();
    let repo = e.init("web", "main");
    let store = trk_core::Store::open(
        &e.root.join("tracker/trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    let mut runner = Process(e.command("sleep", &e.root).arg("60").spawn().unwrap());
    store
        .read(None, |c| {
            c.check_watch_register(runner.0.id().into(), trk_core::system::hostname())
        })
        .unwrap();
    let (_server, origin) = serve(&e);
    let session = exchange(&e, &origin, &origin, &code(&e, &origin), 200);
    let auth = format!(
        "Authorization: Bearer {}",
        session["token"].as_str().unwrap()
    );
    let mut a = Stream::subscribe(&e, &origin, &auth, "unknown");
    let mut b = Stream::subscribe(&e, &origin, &auth, "");
    let first = a.event("resync");
    assert_eq!(first, b.event("resync"));
    assert_eq!(first, local(&e, "dashboard")["etag"]);
    store
        .read(None, |c| {
            c.check_watch_heartbeat(runner.0.id().into(), trk_core::system::hostname())
        })
        .unwrap();
    assert_eq!(local(&e, "dashboard")["etag"], first);
    let issue = e.create(&repo, ".", "CLI write", &[]);
    let written = a.event("invalidate");
    assert_ne!(first, written);
    assert_eq!(written, b.event("invalidate"));
    drop(b);
    assert_eq!(local(&e, "dashboard")["queue_runner"]["pid"], runner.0.id());
    let version = trk_app::data_version(&store).unwrap();
    runner.0.kill().unwrap();
    runner.0.wait().unwrap();
    let dead = a.event("invalidate");
    assert_ne!(dead, written);
    assert_eq!(version, trk_app::data_version(&store).unwrap());
    assert!(local(&e, "dashboard")["queue_runner"].is_null());
    drop(a);
    e.trk(
        &repo,
        &["note", issue["id"].as_str().unwrap(), "while disconnected"],
    );
    let mut resumed = Stream::subscribe(&e, &origin, &auth, &written);
    let current = resumed.event("resync");
    assert_ne!(current, dead);
    assert_eq!(current, e.trk(&repo, &["dashboard"])["etag"]);
}
