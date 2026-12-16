use super::*;
use std::io::Write;
use writes::request;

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

fn pair(cmd: &mut Command, code: &str, status: u16) -> Value {
    let mut child = cmd
        .args(["--json", "@-", "-w", "\n%{http_code}"])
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

fn serve_pid(e: &Fixture) -> i32 {
    fs::read_to_string(e.root.join("pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

fn stopped(e: &Fixture) {
    assert!(!e.root.join("tracker/tailscale/api.sock").exists());
    let pid = serve_pid(e);
    for _ in 0..100 {
        // SAFETY: signal 0 only checks this fixture child's existence.
        if unsafe { libc::kill(pid, 0) } == -1 {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("Serve process still alive");
}

#[test]
fn same_home_different_origins_credentials_and_permissions() {
    let e = writes::setup();
    install(&e);
    let (_local, origin) = serve(&e);
    let (mut owner, target) = start_remote(&e);
    let out = cli(&e).output().unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        format!("{ORIGIN}/")
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("--tailscale --no-open"));
    assert!(!stderr.contains("One-use pairing code"));
    let bootstrap = response(
        curl(&e, "http://localhost", "bootstrap").args([
            "--unix-socket",
            "tracker/tailscale/api.sock",
            "-X",
            "POST",
        ]),
        200,
    );
    assert_eq!(bootstrap["origin"], ORIGIN);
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
    let reader = pair(session().args(["-H", &from]), secret, 200);
    let reader = reader["token"].as_str().unwrap();
    pair(session().args(["-H", &from]), secret, 401);
    assert_eq!(
        request(&mut session(), reader, 200),
        json!({"kind":"reader"})
    );
    assert_eq!(
        request(&mut curl(&e, &origin, "session"), human, 200)["kind"],
        "human"
    );
    request(&mut session(), human, 401);
    request(&mut curl(&e, &origin, "session"), reader, 401);
    request(&mut curl(&e, "http://localhost", "session"), reader, 401);
    request(
        curl(&e, &target, "dashboard").args([
            "-H",
            &format!("X-Forwarded-Host: {HOST}"),
            "-H",
            "X-Forwarded-Proto: https",
        ]),
        reader,
        403,
    );
    request(
        remote(&e, &target, "dashboard").args(["-H", "Origin: https://other.ts.net"]),
        reader,
        403,
    );
    for path in ["dashboard", "issues/00001", "events"] {
        response(&mut remote(&e, &target, path), 401);
    }
    assert_eq!(
        request(&mut remote(&e, &target, "issues/00001"), reader, 200)["title"],
        "Assigned"
    );
    for path in [
        "bootstrap",
        "catalog",
        "preview",
        "operations",
        "agent-sessions/00001",
    ] {
        let method = if path.starts_with("agent") {
            "DELETE"
        } else {
            "POST"
        };
        request(
            remote(&e, &target, path).args(["-H", &from, "-X", method]),
            reader,
            404,
        );
    }
    let note = json!({"note":{"issue":"00001","body":"denied"}}).to_string();
    let key = format!("Idempotency-Key: {}", uuid::Uuid::new_v4());
    request(
        curl(&e, "http://localhost", "operations").args(["-H", &key, "--json", &note]),
        reader,
        401,
    );
    request(
        remote(&e, &target, "operations").args(["-H", &from, "-H", &key, "--json", &note]),
        human,
        401,
    );
    assert_eq!(local(&e, "issues/00001")["notes"], json!([]));
    // SAFETY: our live, unreaped owner process.
    assert_eq!(unsafe { libc::kill(owner.0.id() as i32, libc::SIGTERM) }, 0);
    assert!(owner.0.wait().unwrap().success());
    stopped(&e);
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
    // SAFETY: the foreground process reported by this private fixture.
    assert_eq!(unsafe { libc::kill(serve_pid(&e), libc::SIGTERM) }, 0);
    assert!(!owner.0.wait().unwrap().success());
    stopped(&e);
}
