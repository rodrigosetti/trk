//! Operator transport contract tests. The fixture is NOT a production sandbox:
//! real isolation and broker policy must be independently provisioned by operators.
#![allow(
    clippy::unwrap_used,
    reason = "Integration fixture setup and assertions fail the test on unexpected input or I/O"
)]

use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use trk_core::ops::ClaimOpts;
use trk_core::{Store, StoreOpts};

const ACTOR: &str = "human:production-gate@example.test";
const NOW: &str = "2026-12-08T00:00:00Z";
const LATER: &str = "2026-12-08T00:05:01Z";
const CONFIG: &str = r#"
schema = 2
[imports]
std = "builtin:standard@1"
[issues]
default_type = "ops"
[skill]
path = ""
[types.ops]
repository = "optional"
fields = []
[routes.ops]
agent = "agents.operator"
workflow = "workflows.observation"
[agents.operator]
tools = { mode = "unrestricted" }
[workflows.observation]
workspace = "session_directory"
deliverable = "notes"
gates = ["std.gates.production-check"]
[gate_execution."std.gates.production-check"]
enabled = true
workflows = ["workflows.observation"]
context = "fixture"
[gate_executors.fixture]
enabled = true
argv = ["./executor"]
policy_id = "readonly-v1"
image_digest = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
target = "approved-snapshot"
audience = "observation-broker"
read_scopes = ["metrics:read"]
egress = "observation-broker-only"
audit_identity = "operator-audit"
isolation = { disposable = true, unprivileged = true, no_host_access = true, readonly_image = true, bounded_resources = true, broker_only_egress = true, readonly_broker = true, workload_identity = true, secret_free = true }
limits = { cpu_ms = 1000, memory_bytes = 67108864, scratch_bytes = 1048576, processes = 8, requests = 4 }
[compute]
default = "compute.default"
[compute.profiles.default]
harness = "harnesses.native"
[harnesses.native]
command = "/never-execute"
args = ["{{ briefing }}"]
tool_policy = { unrestricted = [] }
briefing = "arg"
[launcher.profiles.fixture]
start = ["/usr/bin/true"]
exists = ["/usr/bin/true", "{name}"]
send = ["/usr/bin/true", "{name}", "{text}"]
send_retries = 1
send_retry_delay = 0
send_delay = 0
"#;

// Stand-in for the trusted operator transport, not for guest isolation. Responses
// exercise identity, read-only denial and durable-receipt handling at the trk boundary.
const EXECUTOR: &str = r"#!/usr/bin/env python3
import json, os, pathlib, sys, time
r = json.load(sys.stdin)
p = pathlib.Path('.')
assert r['protocol'] == 'script-executor-v1'
assert not any(k in os.environ for k in ['TRK_HOME', 'TRK_DIR', 'TRK_ACTOR', 'TRK_RUN_ID', 'HOME', 'TEST_SECRET_TOKEN'])
assert r['execution']['timeout_ms'] <= 30000
assert 'argv' not in r['context']['profile']
assert r['context']['profile']['limits']['requests'] == 4
with open('requests.jsonl', 'a') as f: f.write(json.dumps(r) + '\n')
e = r['execution']
receipt = p / (e['attempt_id'] + '.json')
if e['recovery']:
    assert r['script'] is None
    if not receipt.exists(): sys.exit(4)
    print(receipt.read_text())
    sys.exit(0)
with open('executions', 'a') as f: f.write(e['attempt_id'] + '\n')
mode = (p / 'mode').read_text()
if mode == 'overlap':
    deadline = time.monotonic() + 6
    while len((p / 'executions').read_text().splitlines()) < 2:
        if time.monotonic() >= deadline: sys.exit('second probe never entered')
        time.sleep(0.02)
if mode == 'timeout': time.sleep(5)
if mode == 'overflow': print('x' * 17000); sys.exit(0)
if mode == 'revoked': sys.exit(3)
s = r['script']
code = 75 if mode == 'pending' else 1 if mode == 'mutation' else 0
summary = 'Mutation denied by observation broker' if code == 1 else 'healthy snapshot; residual-secret-token\x1b[31m'
out = dict(protocol='script-executor-v1', wait_id=e['wait_id'], revision=e['revision'], attempt_id=e['attempt_id'], script_sha256=s['sha256'], policy_id=r['context']['profile']['policy_id'], target=r['context']['profile']['target'], exit_code=code, summary=summary)
if mode == 'wrong_attempt': out['attempt_id'] = 'other-attempt'
if mode == 'wrong_target': out['target'] = 'unapproved-target'
if mode == 'summary': out['summary'] = 'x' * 2049
receipt.write_text(json.dumps(out))
print(json.dumps(out))
";

struct Fixture {
    dir: tempfile::TempDir,
    id: String,
}
impl Fixture {
    fn new() -> Self {
        let mut f = Self {
            dir: tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap(),
            id: String::new(),
        };
        // Keep installation and readonly Git discovery inside this fixture,
        // rather than inheriting the repository enclosing CARGO_MANIFEST_DIR.
        f.git(&["init", "-q", "-b", "main"]);
        f.ok(&["install", "--minimal"]);
        f.write("config.toml", CONFIG);
        f.write("executor", EXECUTOR);
        std::fs::set_permissions(f.path("executor"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
        f.write("script", "observe count --metric unhealthy_replicas\n");
        f.write("mode", "healthy");
        f.id = f.ok(&["create", "Observe health"])["id"]
            .as_str()
            .unwrap()
            .into();
        f.store()
            .write(ACTOR, false, |c| {
                c.claim(
                    &f.id,
                    ClaimOpts {
                        terminal: Some("fixture-terminal".into()),
                        host: trk_core::system::hostname().map(str::to_owned),
                        launcher: Some("fixture".into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        f
    }
    fn path(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join(".trk").join(name)
    }
    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.path(name), text).unwrap();
    }
    fn store(&self) -> Store {
        Store::open(
            &self.path("trk.db"),
            StoreOpts {
                now: Some(NOW.parse().unwrap()),
                ..Default::default()
            },
        )
        .unwrap()
    }
    fn isolate_git(&self, command: &mut Command) {
        for (name, _) in std::env::vars_os() {
            if name.as_encoded_bytes().starts_with(b"GIT_") {
                command.env_remove(name);
            }
        }
        command
            .env(
                "GIT_CEILING_DIRECTORIES",
                self.dir.path().canonicalize().unwrap(),
            )
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
    }
    fn git(&self, args: &[&str]) -> String {
        let mut command = Command::new("git");
        self.isolate_git(&mut command);
        let output = command
            .current_dir(self.dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().into()
    }
    fn command(&self, now: &str) -> Command {
        let mut c = Command::new(assert_cmd::cargo::cargo_bin("trk"));
        self.isolate_git(&mut c);
        c.current_dir(self.dir.path())
            .env("TRK_USER_DIR", self.dir.path().join("user"))
            .env_remove("TRK_DIR")
            .env("HOME", self.dir.path().join("home"))
            .env("TRK_HOME", self.path(""))
            .env("TRK_ACTOR", ACTOR)
            .env("TRK_NOW", now)
            .env("TEST_SECRET_TOKEN", "residual-secret-token")
            .env_remove("TRK_RUN_ID")
            .env_remove("TRK_AUTHORITY_GENERATION")
            .env_remove("TRK_FORMAT");
        c
    }
    fn at(&self, now: &str, args: &[&str]) -> Value {
        let out = self.command(now).arg("--json").args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["data"].clone()
    }
    fn ok(&self, args: &[&str]) -> Value {
        self.at(NOW, args)
    }
    fn accept(&self) -> Value {
        self.ok(&[
            "wait",
            &self.id,
            "--gate",
            "production-check",
            "--script-file",
            self.path("script").to_str().unwrap(),
            "--reason",
            "Inspect healthy snapshot and record findings",
        ])
    }
    fn run(&self, now: &str) -> Value {
        self.at(now, &["queue", "run", &self.id, "--no-gc"])
    }
    fn executions(&self) -> String {
        std::fs::read_to_string(self.path("executions")).unwrap_or_default()
    }
    fn wait_id(&self) -> String {
        self.store()
            .read(None, |c| Ok(c.accepted_wait(&self.id)?.unwrap().wait_id))
            .unwrap()
    }
    fn result(&self, wait: &str) -> Value {
        self.store()
            .read(None, |c| {
                Ok(serde_json::to_value(c.latest_gate_result(wait)?.unwrap())?)
            })
            .unwrap()
    }
}

#[test]
fn installation_keeps_shared_skills_out_of_the_disposable_repository_excludes() {
    let f = Fixture::new();
    let root = f.dir.path().canonicalize().unwrap();
    let common = f.git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]);
    assert_eq!(
        std::path::Path::new(&common).canonicalize().unwrap(),
        root.join(".git")
    );
    f.write(
        "config.toml",
        &CONFIG.replace("path = \"\"", "path = \"fixture-skill\""),
    );
    let exclude = root.join(".git/info/exclude");
    let before = std::fs::read(&exclude).unwrap();
    f.ok(&["install"]);
    assert!(root.join("home/fixture-skill/SKILL.md").is_file());
    assert!(!root.join("fixture-skill").exists());
    assert_eq!(std::fs::read(exclude).unwrap(), before);
}

#[test]
fn opt_in_immutable_readonly_observation_wakes_once_without_credentials() {
    let f = Fixture::new();
    let accepted = f.accept();
    let original = accepted["waiting"]["inputs"]["script"].clone();
    f.write("script", "touch /must-never-run-in-tracker\n");
    let wait = f.wait_id();
    f.ok(&["queue", "run", &f.id, "--dry-run"]);
    assert_eq!(f.executions(), "");
    assert_eq!(f.run(NOW)["results"][0]["result"], "pass_woken");
    let requests = std::fs::read_to_string(f.path("requests.jsonl")).unwrap();
    let request: Value = serde_json::from_str(requests.lines().next().unwrap()).unwrap();
    assert_eq!(request["script"], original);
    assert!(request["context"].get("worktree").is_none());
    let result = f.result(&wait);
    assert_eq!(result["evidence"]["observation"]["outcome"], "satisfied");
    assert_eq!(
        result["evidence"]["observation"]["facts"]["exit_code"]["value"],
        0
    );
    assert!(!result.to_string().contains("residual-secret-token"));
    assert!(
        result["evidence"]["observation"]["summary"]
            .as_str()
            .unwrap()
            .contains("[REDACTED]")
    );
    assert!(!result.to_string().contains("\\u001b"));
    assert_eq!(f.ok(&["show", &f.id])["state"], "claimed");
    assert_eq!(f.ok(&["queue", "run", "--no-gc"])["results"], json!([]));
    assert_eq!(f.executions().lines().count(), 1);
}

#[test]
fn isolated_probes_overlap_with_distinct_receipts_and_wakes() {
    let mut f = Fixture::new();
    f.write("mode", "overlap");
    f.accept();
    let first = f.wait_id();
    f.id = f.ok(&["create", "Other probe"])["id"]
        .as_str()
        .unwrap()
        .into();
    f.store()
        .write(ACTOR, false, |c| {
            c.claim(
                &f.id,
                ClaimOpts {
                    terminal: Some("other-probe".into()),
                    host: trk_core::system::hostname().map(str::to_owned),
                    launcher: Some("fixture".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    f.accept();
    let second = f.wait_id();
    let pass = f.ok(&["queue", "run", "--no-gc"]);
    let results = pass["results"].as_array().unwrap();
    assert_eq!(results.len(), 2, "{pass}");
    assert!(
        results.iter().all(|r| r["result"] == "pass_woken"),
        "{pass}"
    );
    let calls = f.executions();
    assert_eq!(calls.lines().count(), 2);
    for wait in [first, second] {
        let attempt = f.result(&wait)["attempt_id"].as_str().unwrap().to_owned();
        let receipt: Value =
            serde_json::from_slice(&std::fs::read(f.path(&format!("{attempt}.json"))).unwrap())
                .unwrap();
        assert_eq!(receipt["wait_id"], wait);
        assert_eq!(receipt["attempt_id"], attempt);
    }
}

#[test]
fn pending_authorizes_only_scheduled_new_attempt_with_new_identity() {
    let f = Fixture::new();
    f.write("mode", "pending");
    f.accept();
    let wait = f.wait_id();
    assert_eq!(f.run(NOW)["results"][0]["result"], "retry");
    let shown = f.ok(&["show", &f.id]);
    let exact = f.result(&wait);
    assert_eq!(shown["waiting"]["result"], exact);
    let output = f
        .command(NOW)
        .args(["--format", "pretty", "--no-color", "show", &f.id])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    for expected in [
        "production-check",
        "pending",
        "Script SHA-256",
        "Executor policy",
        "readonly-v1",
        "Observation target",
        "approved-snapshot",
        "Script exit",
        "last check",
        NOW,
    ] {
        assert!(text.contains(expected), "missing {expected:?}: {text}");
    }
    assert!(!text.contains("residual-secret-token"), "{text}");
    assert_eq!(f.run(NOW)["results"], json!([]));
    for flag in [&*f.id, "--all"] {
        assert_eq!(
            f.ok(&["queue", "run", flag, "--dry-run", "--no-gc"])["results"],
            json!([])
        );
    }
    assert_eq!(
        f.ok(&["queue", "run", "--all", "--no-gc"])["results"],
        json!([])
    );
    f.write("mode", "healthy");
    assert_eq!(f.run(LATER)["results"][0]["result"], "pass_woken");
    let calls = f.executions();
    let calls: Vec<_> = calls.lines().collect();
    assert_eq!(calls.len(), 2);
    assert_ne!(calls[0], calls[1]);
    assert_eq!(
        f.result(&wait)["evidence"]["observation"]["outcome"],
        "satisfied"
    );
}

#[test]
fn missing_disabled_or_revoked_authority_never_runs_an_executor() {
    for (from, to) in [
        ("enabled = true", "enabled = false"),
        ("readonly_broker = true", "readonly_broker = false"),
        ("no_host_access = true", "no_host_access = false"),
        ("target = \"approved-snapshot\"", "target = \"\""),
        ("read_scopes = [\"metrics:read\"]", "read_scopes = []"),
        ("workflows = [\"workflows.observation\"]", "workflows = []"),
    ] {
        for later in [false, true] {
            let f = Fixture::new();
            if later {
                f.accept();
            }
            f.write("config.toml", &CONFIG.replace(from, to));
            if later {
                assert_eq!(f.run(NOW)["results"][0]["result"], "woken", "{from}");
            } else {
                let out = f
                    .command(NOW)
                    .args([
                        "wait",
                        &f.id,
                        "--gate",
                        "production-check",
                        "--script-file",
                        f.path("script").to_str().unwrap(),
                        "--reason",
                        "Inspect findings",
                        "--json",
                    ])
                    .output()
                    .unwrap();
                assert!(!out.status.success(), "{from}");
                assert_eq!(f.ok(&["show", &f.id])["state"], "claimed");
            }
            assert!(f.executions().is_empty(), "{from}");
        }
    }
}

#[test]
fn mutation_denial_is_attention_and_transport_limits_never_succeed() {
    for mode in [
        "mutation",
        "timeout",
        "overflow",
        "wrong_attempt",
        "wrong_target",
        "summary",
        "revoked",
    ] {
        let f = Fixture::new();
        if mode == "timeout" {
            f.write(
                "config.toml",
                &format!("{CONFIG}\n[queue]\ntimeout = \"1s\"\n"),
            );
        }
        f.write("mode", mode);
        f.accept();
        let wait = f.wait_id();
        assert_eq!(f.run(NOW)["results"][0]["result"], "woken", "{mode}");
        let result = f.result(&wait);
        if mode == "mutation" {
            assert_eq!(
                result["evidence"]["observation"]["outcome"],
                "needs_attention"
            );
            assert!(
                result["evidence"]["observation"]["summary"]
                    .as_str()
                    .unwrap()
                    .contains("Mutation denied")
            );
        } else {
            assert_eq!(
                result["evidence"]["kind"], "runner_error",
                "{mode}: {result}"
            );
        }
        assert_eq!(f.executions().lines().count(), 1);
    }
}

#[test]
fn recovery_only_queries_exact_attempt_receipt_and_never_reexecutes_script() {
    for receipt_exists in [false, true] {
        let f = Fixture::new();
        f.accept();
        let wait = f.wait_id();
        let (attempt, script_digest) = f
            .store()
            .write(ACTOR, false, |c| {
                let (attempt, _, _) = c.begin_gate_attempt(&f.id, &wait)?.unwrap();
                let accepted = c.accepted_wait(&f.id)?.unwrap();
                let trk_core::waits::WaitPayload::Gated { gate } = accepted.payload else {
                    unreachable!()
                };
                Ok((attempt, gate.inputs["script"]["sha256"].clone()))
            })
            .unwrap();
        if receipt_exists {
            f.write(&format!("{attempt}.json"), &json!({"protocol":"script-executor-v1", "wait_id":wait, "revision":f.store().read(None, |c| c.issue_revision(&f.id)).unwrap(), "attempt_id":attempt, "script_sha256":script_digest, "policy_id":"readonly-v1", "target":"approved-snapshot", "exit_code":0, "summary":"Recovered durable observation"}).to_string());
        }
        assert_eq!(
            f.run(NOW)["results"][0]["result"],
            if receipt_exists {
                "pass_woken"
            } else {
                "woken"
            }
        );
        assert_eq!(f.executions(), "");
        let request: Value = serde_json::from_str(
            std::fs::read_to_string(f.path("requests.jsonl"))
                .unwrap()
                .lines()
                .next()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(request["execution"]["recovery"], true);
        assert!(request["script"].is_null());
        assert_eq!(request["execution"]["attempt_id"], attempt);
    }
}
