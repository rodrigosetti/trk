use super::*;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use trk_core::ops::{ClaimOpts, NewIssue};
use trk_core::run::RunOpts;
use trk_core::{Store, StoreOpts};

const ACTOR: &str = "agent:omp:11111111-1111-4111-8111-111111111111";
const CONVERSATION: &str = "22222222-2222-4222-8222-222222222222";
const INSTANCE: &str = "33333333-3333-4333-8333-333333333333";
const BLOCK: &str = "block:44444444-4444-4444-8444-444444444444";
const SESSION: &str = "session:55555555-5555-4555-8555-555555555555";

struct Bound {
    e: Env,
    context: PathBuf,
    bin: PathBuf,
    issue: String,
    probe: Arc<Mutex<Value>>,
    socket_dir: tempfile::TempDir,
    stop: Arc<AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
}

impl Bound {
    fn new() -> Self {
        Self::with_clock(None)
    }

    fn with_clock(now: Option<jiff::Timestamp>) -> Self {
        let e = Env::with_install(true);
        std::fs::create_dir_all(e.user_dir()).unwrap();
        let project = e.trk_dir().canonicalize().unwrap();
        let cwd = e.repo().canonicalize().unwrap();
        let mut store = Store::open(
            &project.join("trk.db"),
            StoreOpts {
                now,
                ..Default::default()
            },
        )
        .unwrap();
        let issue = store
            .write("human:test@example.com", false, |c| {
                c.create(NewIssue {
                    title: "Bound omp command".into(),
                    ..Default::default()
                })
            })
            .unwrap();
        let run = store
            .write(ACTOR, false, |c| {
                let claim = c.claim(
                    &issue,
                    ClaimOpts {
                        launcher: Some("local-rex".into()),
                        ..Default::default()
                    },
                )?;
                let run = c.prepare_run(claim.id, RunOpts::default())?;
                c.run_phase(&run.id, "launching")?;
                c.prepare_omp(
                    &run.id,
                    project.to_str().unwrap(),
                    CONVERSATION,
                    cwd.to_str().unwrap(),
                )?;
                c.rex_reserve_binding("unix:///fixture/rex.sock", "host", "server", &run.id)?;
                c.rex_bind_session(&run.id, SESSION)?;
                c.rex_prepare(&run.id, &c.rex_binding()?.unwrap(), cwd.to_str().unwrap())?;
                c.rex_register(&run.id, BLOCK)?;
                Ok(run)
            })
            .unwrap();
        let directory = project.join("omp").join(&run.id);
        std::fs::create_dir_all(&directory).unwrap();
        let context = directory.join("context.json");
        std::fs::write(&context, serde_json::to_vec(&json!({
            "dir": project, "actor": ACTOR, "run_id": run.id, "conversation_id": CONVERSATION,
            "cwd": cwd, "trk_binary": assert_cmd::cargo::cargo_bin("trk").canonicalize().unwrap(),
            "user_dir": e.user_dir().canonicalize().unwrap()
        })).unwrap()).unwrap();
        let session_file = directory.join("session.jsonl");
        std::fs::write(&session_file, "{}\n").unwrap();
        std::fs::write(directory.join("extension.ts"), "").unwrap();
        let socket_dir = tempfile::Builder::new()
            .prefix("trk-omp-test-")
            .tempdir_in("/tmp")
            .unwrap();
        let socket = socket_dir
            .path()
            .canonicalize()
            .unwrap()
            .join("control.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let probe = Arc::new(Mutex::new(json!({
            "conversation": CONVERSATION, "file": session_file, "cwd": cwd,
            "block": BLOCK, "instance": INSTANCE, "ready": true
        })));
        let live_probe = Arc::clone(&probe);
        let server = std::thread::spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                let (mut stream, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                        continue;
                    }
                    Err(error) => panic!("{error}"),
                };
                let mut line = String::new();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                    .unwrap();
                if BufReader::new(&stream).read_line(&mut line).unwrap_or(0) == 0 {
                    continue;
                }
                let response = live_probe.lock().unwrap().to_string() + "\n";
                let _ = stream.write_all(response.as_bytes());
            }
        });
        store
            .register_omp(
                ACTOR,
                &run.id,
                CONVERSATION,
                session_file.to_str().unwrap(),
                cwd.to_str().unwrap(),
                BLOCK,
                "server",
                INSTANCE,
                socket.to_str().unwrap(),
            )
            .unwrap();
        let bin = e.dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let rex = bin.join("rex");
        std::fs::write(&rex, format!(r#"#!/usr/bin/env python3
import json,os,sys
from pathlib import Path
mode=Path(os.environ['OMP_TEST_MODE']).read_text()
if mode=='unavailable': sys.exit(4)
if 'whoami' in sys.argv:
 print(json.dumps({{'endpoint':'unix:///fixture/rex.sock','api_revision':31,'host_id':'other' if mode=='changed' else 'host','instance_id':'replacement' if mode=='restored' else 'server','principal':{{'kind':'peer','transport':'unix'}}}}))
elif 'inspect' in sys.argv:
 if mode=='gone': sys.exit(3)
 print(json.dumps({{'session_id':'{SESSION}'}}))
elif 'program_resume_records' in sys.argv:
 context=Path(os.environ['OMP_TEST_CONTEXT'])
 manifest=json.loads(context.read_text())
 print(json.dumps({{'records':[{{'chosen':True,'trusted':True,'cwd':manifest['cwd'],'command':['omp','--restore',str(context.parent/'session.jsonl'),'--extension',str(context.parent/'extension.ts')]}}]}}))
else: sys.exit(2)
"#)).unwrap();
        std::fs::set_permissions(rex, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(e.dir.path().join("mode"), "ready").unwrap();
        Self {
            e,
            context,
            bin,
            issue,
            probe,
            socket_dir,
            stop,
            server: Some(server),
        }
    }

    fn base_command(&self) -> StdCommand {
        let mut command = self.e.std_cmd();
        command
            .env_remove("TRK_NOW")
            .env_remove("TRK_ACTOR")
            .env(
                "PATH",
                format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap()),
            )
            .env("OMP_TEST_MODE", self.e.dir.path().join("mode"))
            .env("OMP_TEST_CONTEXT", &self.context);
        command
    }

    fn command(&self, instance: &str) -> StdCommand {
        let mut command = self.base_command();
        command
            .args(["--json", "--omp-context"])
            .arg(&self.context)
            .args(["--omp-instance", instance]);
        command
    }

    fn register(&self) -> Value {
        let probe = self.probe.lock().unwrap().clone();
        let output = self
            .base_command()
            .args(["--json", "--as", ACTOR, "--dir"])
            .arg(self.e.trk_dir())
            .args(["session", "omp-register", "--context"])
            .arg(&self.context)
            .args([
                "--conversation",
                probe["conversation"].as_str().unwrap(),
                "--file",
                probe["file"].as_str().unwrap(),
                "--cwd",
                probe["cwd"].as_str().unwrap(),
                "--block",
                probe["block"].as_str().unwrap(),
                "--instance",
                probe["instance"].as_str().unwrap(),
                "--socket",
            ])
            .arg(
                self.socket_dir
                    .path()
                    .canonicalize()
                    .unwrap()
                    .join("control.sock"),
            )
            .output()
            .unwrap();
        let response: Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
        assert_eq!(
            output.status.success(),
            response["ok"] == true,
            "{response:#}"
        );
        response
    }

    fn result(&self, actor: bool, project: &Path, argv: &[&str]) -> Value {
        let mut command = self.command(INSTANCE);
        command.arg("--dir").arg(project);
        if actor {
            command.args(["--as", ACTOR]);
        }
        let output = command.args(argv).output().unwrap();
        let response: Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
        assert_eq!(
            output.status.success(),
            response["ok"] == true,
            "{response:#}"
        );
        response
    }
}

impl Drop for Bound {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = UnixStream::connect(self.socket_dir.path().join("control.sock"));
        if let Some(server) = self.server.take() {
            server.join().unwrap();
        }
    }
}

#[test]
fn omp_managed_cli_rejects_absent_actor_wrong_project_and_stale_instance_before_writing() {
    let bound = Bound::new();
    let wrong = Env::with_install(true);
    let before = std::fs::read(wrong.trk_dir().join("trk.db")).unwrap();
    let original_before = std::fs::read(bound.e.trk_dir().join("trk.db")).unwrap();
    for (actor, project) in [(false, bound.e.trk_dir()), (true, wrong.trk_dir())] {
        let output = bound.result(actor, &project, &["create", "must not be created"]);
        assert_eq!(output["ok"], false, "{output:#}");
        assert_eq!(output["error"]["code"], "not_permitted");
        assert!(
            output["error"]["hint"]
                .as_str()
                .unwrap()
                .contains("trk tool")
        );
    }
    assert_eq!(
        std::fs::read(wrong.trk_dir().join("trk.db")).unwrap(),
        before
    );
    assert_eq!(
        std::fs::read(bound.e.trk_dir().join("trk.db")).unwrap(),
        original_before
    );
    let output = bound.result(
        true,
        &bound.e.trk_dir(),
        &["note", &bound.issue, "bound invocation"],
    );
    assert_eq!(output["ok"], true, "{output:#}");
    let shown = bound.e.ok(&["show", &bound.issue]);
    assert_eq!(
        shown["notes"].as_array().unwrap().last().unwrap()["actor"],
        ACTOR
    );
    let output = bound
        .e
        .std_cmd()
        .env_remove("TRK_NOW")
        .env("TRK_ACTOR", ACTOR)
        .args(["--json", "renew", &bound.issue])
        .output()
        .unwrap();
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(!output.status.success(), "{response:#}");
    assert_eq!(response["error"]["code"], "not_permitted");
    let output = bound
        .command("66666666-6666-4666-8666-666666666666")
        .args(["--as", ACTOR, "--dir"])
        .arg(bound.e.trk_dir())
        .args(["renew", &bound.issue])
        .output()
        .unwrap();
    assert!(!output.status.success());
    // Ordinary manual commands do not acquire or need managed instance authority.
    bound.e.ok(&["note", &bound.issue, "human maintenance"]);
    let shown = bound.e.ok(&["show", &bound.issue]);
    assert!(
        shown["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note["actor"] == "human:alice@example.com")
    );
}

#[test]
fn omp_managed_cli_requires_reachable_original_server_and_live_socket() {
    let bound = Bound::new();
    let before = std::fs::read(bound.e.trk_dir().join("trk.db")).unwrap();
    for mode in ["changed", "unavailable", "gone", "restored"] {
        std::fs::write(bound.e.dir.path().join("mode"), mode).unwrap();
        let response = bound.result(true, &bound.e.trk_dir(), &["renew", &bound.issue]);
        assert_eq!(response["ok"], false, "{mode}: {response:#}");
    }
    std::fs::write(bound.e.dir.path().join("mode"), "ready").unwrap();
    std::fs::remove_file(bound.socket_dir.path().join("control.sock")).unwrap();
    let response = bound.result(true, &bound.e.trk_dir(), &["renew", &bound.issue]);
    assert_eq!(response["ok"], false, "{response:#}");
    assert_eq!(
        std::fs::read(bound.e.trk_dir().join("trk.db")).unwrap(),
        before
    );
}

#[test]
fn omp_probe_must_match_every_live_identity_field() {
    let bound = Bound::new();
    let original = bound.probe.lock().unwrap().clone();
    let before = std::fs::read(bound.e.trk_dir().join("trk.db")).unwrap();
    for (field, value) in [
        (
            "conversation",
            json!("66666666-6666-4666-8666-666666666666"),
        ),
        ("instance", json!("77777777-7777-4777-8777-777777777777")),
        ("file", json!("/tmp/different-conversation.jsonl")),
        ("cwd", json!("/tmp")),
        ("block", json!("block:88888888-8888-4888-8888-888888888888")),
        ("ready", json!(false)),
    ] {
        let mut changed = original.clone();
        changed[field] = value;
        *bound.probe.lock().unwrap() = changed;
        let response = bound.result(true, &bound.e.trk_dir(), &["note", &bound.issue, "refused"]);
        assert_eq!(
            response["error"]["code"], "not_permitted",
            "{field}: {response:#}"
        );
    }
    assert_eq!(
        std::fs::read(bound.e.trk_dir().join("trk.db")).unwrap(),
        before
    );
}

#[test]
fn omp_registration_restores_only_original_conversation_and_fences_previous_instance() {
    let bound = Bound::new();
    let before = std::fs::read(bound.e.trk_dir().join("trk.db")).unwrap();
    let replacement = "66666666-6666-4666-8666-666666666666";
    // A prospective native restore record is not evidence of a new process.
    bound.probe.lock().unwrap()["instance"] = json!(replacement);
    let refused = bound.register();
    assert_eq!(refused["ok"], false, "{refused:#}");
    std::fs::write(bound.e.dir.path().join("mode"), "restored").unwrap();
    bound.probe.lock().unwrap()["conversation"] = json!("77777777-7777-4777-8777-777777777777");
    let refused = bound.register();
    assert_eq!(refused["error"]["code"], "not_permitted", "{refused:#}");
    bound.probe.lock().unwrap()["conversation"] = json!(CONVERSATION);
    assert_eq!(
        std::fs::read(bound.e.trk_dir().join("trk.db")).unwrap(),
        before
    );
    let restored = bound.register();
    assert_eq!(restored["ok"], true, "{restored:#}");
    assert_eq!(restored["data"]["binding"]["instance"], replacement);
    // An exact current callback is idempotent, not another restore.
    let repeated = bound.register();
    assert_eq!(repeated["ok"], true, "{repeated:#}");
    let output = bound
        .command(replacement)
        .args(["--as", ACTOR, "--dir"])
        .arg(bound.e.trk_dir())
        .args(["note", &bound.issue, "restored main conversation"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stale = bound.result(true, &bound.e.trk_dir(), &["renew", &bound.issue]);
    assert_eq!(stale["error"]["code"], "not_permitted", "{stale:#}");
    bound.probe.lock().unwrap()["instance"] = json!(INSTANCE);
    let replay = bound.register();
    assert_eq!(replay["ok"], false, "{replay:#}");
}

#[test]
fn omp_expired_context_refuses_install_before_project_writes() {
    let bound = Bound::with_clock(Some("2000-01-01T00:00:00Z".parse().unwrap()));
    let database = bound.e.trk_dir().join("trk.db");
    let config = bound.e.trk_dir().join("config.toml");
    let before_database = std::fs::read(&database).unwrap();
    let before_config = std::fs::read(&config).unwrap();
    let response = bound.result(
        true,
        &bound.e.trk_dir(),
        &["install", "--force", "--minimal"],
    );
    assert_eq!(response["error"]["code"], "not_permitted", "{response:#}");
    assert_eq!(std::fs::read(database).unwrap(), before_database);
    assert_eq!(std::fs::read(config).unwrap(), before_config);
}
