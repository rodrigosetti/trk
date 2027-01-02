//! Named handlers are real subprocesses; test durable consumer behavior.
#![allow(
    clippy::panic,
    clippy::unwrap_used,
    reason = "Integration fixture setup and assertions fail the test on unexpected input or I/O"
)]

use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use trk_core::ops::ClaimOpts;
use trk_core::{Store, StoreOpts};

const ACTOR: &str = "human:gates@example.com";
const CONFIG: &str = r#"
schema = 2
[issues]
default_type = "change"
[skill]
path = ""
[types.change]
repository = "optional"
fields = []
[routes.change]
agent = "agents.worker"
workflow = "workflows.notes"
[agents.worker]
tools = { mode = "unrestricted" }
[workflows.notes]
workspace = "session_directory"
deliverable = "notes"
gates = ["gates.report"]
[gates.report]
description = "Observe a report"
parameters = { report = { type = "string", required = true, description = "Report", max_bytes = 64 } }
purpose = "prerequisite"
permissions = []
interval = "5m"
timeout = "2s"
handler = { kind = "executable", argv = ["./handler"], protocol = "gate-v1", context = { tenant = "trusted" } }
display = { fields = [{ key = "ready", label = "Ready", type = "boolean" }], link_hosts = ["reports.example.org"] }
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

const HANDLER: &str = r#"#!/bin/sh
printf 'called\n' >> calls
cat > request.json
case "$(cat mode)" in
 timeout) sleep 5 ;;
 overflow) yes x | head -c 17000 ; exit 0 ;;
 changed) printf '\n' >> handler ;;
 revoked) cat revoked.toml > config.toml ;;
 stale) TRK_ACTOR=human:gates@example.com "$TEST_TRK_BINARY" wait "$TEST_ISSUE" --reason replacement --json > replaced.json ;;
esac
cat response.json
[ "$(cat mode)" != error ] || exit 7
"#;

struct Fixture {
    dir: tempfile::TempDir,
    id: String,
}
impl Fixture {
    fn new() -> Self {
        let mut f = Self {
            dir: tempfile::tempdir().unwrap(),
            id: String::new(),
        };
        f.ok(&["install", "--minimal"]);
        f.write("config.toml", CONFIG);
        f.write("handler", HANDLER);
        std::fs::set_permissions(
            f.dir.path().join(".trk/handler"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        f.write("mode", "normal");
        f.response("pending");
        f.id = f.ok(&["create", "Inspect report"])["id"]
            .as_str()
            .unwrap()
            .into();
        let mut store = f.store();
        store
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
    fn store(&self) -> Store {
        Store::open(&self.dir.path().join(".trk/trk.db"), StoreOpts::default()).unwrap()
    }
    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.dir.path().join(".trk").join(name), text).unwrap();
    }
    fn response(&self, outcome: &str) {
        self.write("response.json", &json!({"protocol":"gate-v1","outcome":outcome,"summary":"Report checked", "primary_link":{"label":"Report", "url":"https://reports.example.org/r/42"},"facts":{"ready":{"type":"boolean","value":true}}}).to_string());
    }
    fn command(&self) -> Command {
        let binary = assert_cmd::cargo::cargo_bin("trk");
        let mut command = Command::new(&binary);
        command
            .current_dir(self.dir.path())
            .env("TRK_USER_DIR", self.dir.path().join("user"))
            .env("TRK_ACTOR", ACTOR)
            .env_remove("TRK_DIR")
            .env("HOME", self.dir.path().join("home"))
            .env("TRK_HOME", self.dir.path().join(".trk"))
            .env("TEST_TRK_BINARY", binary)
            .env("TEST_ISSUE", &self.id)
            .env_remove("TRK_RUN_ID")
            .env_remove("TRK_AUTHORITY_GENERATION")
            .env_remove("TRK_NOW")
            .env_remove("TRK_FORMAT");
        command
    }
    fn ok(&self, args: &[&str]) -> Value {
        let output = self.command().arg("--json").args(args).output().unwrap();
        let value: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
            panic!("{args:?}: {e}; {}", String::from_utf8_lossy(&output.stderr))
        });
        assert!(
            output.status.success(),
            "{args:?}: {value:#}; {}",
            String::from_utf8_lossy(&output.stderr)
        );
        value["data"].clone()
    }
    fn accept(&self) {
        self.ok(&[
            "wait",
            &self.id,
            "--gate",
            "report",
            "--param",
            "report=\"rpt-42\"",
            "--reason",
            "Read report",
        ]);
    }
    fn run(&self) -> Value {
        self.ok(&["queue", "run", &self.id, "--no-gc"])["results"][0].clone()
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
    fn calls(&self) -> String {
        std::fs::read_to_string(self.dir.path().join(".trk/calls")).unwrap_or_default()
    }
}

#[test]
fn preview_and_execution_keep_the_accepted_resource_and_pool_across_edits() {
    let f = Fixture::new();
    let config = CONFIG.replace(
        "[gates.report]",
        "[gates.report]\nlocks = ['resource:orders']\npool = 'build'",
    );
    f.write("config.toml", &config);
    f.accept();
    let preview = || f.ok(&["queue", "run", &f.id, "--dry-run"])["results"][0].clone();
    let first = preview();
    assert_eq!(first["pool"], "build");
    assert_eq!(first["pool_capacity"], 2);
    let locks = first["locks"].as_array().unwrap();
    assert!(locks.contains(&json!("resource:orders")));
    assert!(locks.contains(&json!("session:fixture-terminal")));
    assert!(locks.contains(&json!(format!("wait:{}", f.wait_id()))));
    f.write(
        "config.toml",
        &format!("{config}\n[queue.pools]\nbuild = 1\n"),
    );
    let reduced = preview();
    assert_eq!(reduced["pool_capacity"], 1);
    assert!(reduced["problem"].is_null(), "{reduced}");
    assert_eq!(f.run()["result"], "retry");
    f.write("config.toml", CONFIG);
    let changed = preview();
    assert_eq!(changed["locks"], first["locks"]);
    assert_eq!(changed["pool"], "build");
    assert!(
        changed["problem"].as_str().unwrap().contains("changed"),
        "{changed}"
    );
    f.write("config.toml", &config);
    f.write("handler", &format!("{HANDLER}\n# edited\n"));
    let replaced = preview();
    assert_eq!(replaced["locks"], first["locks"]);
    assert!(
        replaced["problem"].as_str().unwrap().contains("executable"),
        "{replaced}"
    );
    assert_eq!(f.run()["result"], "woken");
    assert_eq!(f.calls(), "called\n");
}

#[test]
fn missing_git_locks_are_diagnosed_before_claim_release() {
    let f = Fixture::new();
    for key in ["repository", "worktree", "base"] {
        f.write(
            "config.toml",
            &CONFIG.replace(
                "[gates.report]",
                &format!("[gates.report]\nlocks = ['{key}']"),
            ),
        );
        let gate = &f.ok(&["gates", "--issue", &f.id])["gates"][0];
        let reason = gate["disabled_reason"].as_str().unwrap();
        assert!(
            reason.contains("gates.report.locks") && reason.contains(key),
            "{reason}"
        );
        let result = f
            .command()
            .args([
                "wait",
                &f.id,
                "--gate",
                "report",
                "--reason",
                "observe",
                "--param",
                "report=\"x\"",
                "--json",
            ])
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert_eq!(f.ok(&["show", &f.id])["state"], "claimed");
    }
    assert_eq!(f.calls(), "");
}

// Persist a real gate in the previous snapshot shape through the store's
// acceptance boundary, without editing the database or invoking another CLI.
fn historical_wait(f: &Fixture, prior_fingerprint: Option<&str>, pre_lock: bool) {
    f.store()
        .write(ACTOR, false, |c| {
            let wait = c.accepted_wait(&f.id)?.unwrap();
            let trk_core::waits::WaitPayload::Gated { mut gate } = wait.payload else {
                unreachable!()
            };
            gate.obligations = wait.obligations;
            if pre_lock {
                gate.obligations
                    .as_object_mut()
                    .unwrap()
                    .remove("requirements");
            }
            if let Some(previous) = prior_fingerprint {
                previous.clone_into(&mut gate.definition_fingerprint);
                gate.context["definition_fingerprint"] = json!(previous);
            }
            c.wait_gated(&f.id, &wait.pending_work, *gate)
        })
        .unwrap();
}

#[test]
fn pre_lock_standard_timer_keeps_its_deadline_and_handler_across_upgrade() {
    use trk_core::config_v2::{
        catalog::Catalog,
        gate_discovery::{GateWorkspace, discover},
        graph::ImportGraph,
        resources::PreLockResources,
    };
    let f = timer_fixture();
    let graph =
        ImportGraph::load(&f.dir.path().join(".trk/config.toml"), &PreLockResources).unwrap();
    let catalog = Catalog::resolve(None, &graph).unwrap();
    let prior = discover(
        &catalog,
        &f.id,
        &catalog.types["change"].route.value.workflow,
        None,
        &GateWorkspace::default(),
    )
    .unwrap();
    let digest = &prior.select("timer").unwrap().definition_fingerprint;
    f.ok(&[
        "wait",
        &f.id,
        "--gate",
        "timer",
        "--reason",
        "inspect later",
        "--param",
        "after=\"1h\"",
    ]);
    historical_wait(&f, Some(digest), true);
    let preview = &f.ok(&["queue", "run", &f.id, "--dry-run"])["results"][0];
    assert!(preview["problem"].is_null(), "{preview}");
    assert!(
        !preview["locks"]
            .as_array()
            .unwrap()
            .contains(&json!("global"))
    );
    assert_eq!(f.run()["result"], "retry");
    assert_eq!(
        f.ok(&["show", &f.id])["waiting"]["definition_fingerprint"],
        *digest
    );
}

#[test]
fn standard_300_unmanaged_timer_retains_its_lane_and_honors_revocation() {
    let f = timer_fixture();
    f.ok(&[
        "wait",
        &f.id,
        "--gate",
        "timer",
        "--reason",
        "later",
        "--param",
        "after=\"1h\"",
    ]);
    // Actual 3.0.0 timer fingerprint with lock requirements, no selected plan.
    let digest = "sha256:83f3183bd2fdcc806966e63d86827a2e1d0507c891dcc98f3b68edbef278ce1d";
    historical_wait(&f, Some(digest), false);
    let config = std::fs::read_to_string(f.dir.path().join(".trk/config.toml")).unwrap();
    f.write(
        "config.toml",
        &format!("{config}\n[exports.gates]\nready = 'std.gates.blockers-satisfied'\n"),
    );
    let preview = &f.ok(&["queue", "run", &f.id, "--dry-run"])["results"][0];
    assert!(preview["problem"].is_null(), "{preview}");
    assert!(
        !preview["locks"]
            .as_array()
            .unwrap()
            .contains(&json!("global"))
    );
    assert_eq!(f.run()["result"], "retry");
    assert_eq!(
        f.ok(&["show", &f.id])["waiting"]["definition_fingerprint"],
        digest
    );
    f.write("config.toml", CONFIG);
    assert!(f.ok(&["queue", "run", &f.id, "--dry-run"])["results"][0]["problem"].is_string());
}

#[test]
fn custom_pending_then_satisfied_has_exact_evidence_and_pass_wakes_once() {
    let f = Fixture::new();
    f.accept();
    let wait = f.wait_id();
    assert_eq!(
        f.ok(&["queue", "run", &f.id, "--dry-run"])["results"][0]["result"],
        "would_run"
    );
    assert_eq!(f.calls(), "");
    assert_eq!(f.ok(&["queue", "schedule"])["stalled"][0]["issue"], f.id);
    assert_eq!(f.ok(&["list", "due"])[0]["id"], f.id);
    assert_eq!(f.run()["result"], "retry");
    let pending = f.result(&wait);
    assert_eq!(pending["evidence"]["kind"], "observation");
    assert_eq!(pending["evidence"]["observation"]["outcome"], "pending");
    assert_eq!(f.ok(&["list", "due"]), json!([]));
    assert_eq!(
        pending["evidence"]["observation"]["facts"]["ready"]["value"],
        true
    );
    let request: Value =
        serde_json::from_slice(&std::fs::read(f.dir.path().join(".trk/request.json")).unwrap())
            .unwrap();
    assert_eq!(request["inputs"], json!({"report":"rpt-42"}));
    assert_eq!(request["context"]["tenant"], "trusted");
    assert_eq!(request["context"]["issue"], f.id);
    assert!(request["inputs"].get("tenant").is_none());
    assert_eq!(request["execution"]["wait_id"], wait);
    assert_eq!(request["execution"]["started_at"], pending["started_at"]);
    assert!(
        request["execution"]["timeout_ms"]
            .as_u64()
            .is_some_and(|timeout| timeout > 0 && timeout <= 2000)
    );
    f.response("satisfied");
    assert_eq!(f.run()["result"], "pass_woken");
    assert_eq!(f.ok(&["show", &f.id])["state"], "claimed");
    let final_result = f.result(&wait);
    assert_eq!(
        final_result["evidence"]["observation"]["outcome"],
        "satisfied"
    );
    assert_eq!(final_result["wake"]["status"], "delivered");
    assert_ne!(pending["result_id"], final_result["result_id"]);
    assert_eq!(f.calls(), "called\ncalled\n");
    let rejected = f
        .command()
        .args([
            "wait",
            &f.id,
            "--gate",
            "report",
            "--param",
            "report=\"rpt-42\"",
            "--reason",
            "loop",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert_eq!(f.ok(&["show", &f.id])["state"], "claimed");
}

#[test]
fn imported_bundle_controls_unknown_gate_provider_policy_and_display() {
    // Both projects use the same binary and root config. Only bundle-owned
    // resources choose the provider, blocking policy and presentation contract.
    for (provider, policy, label, expected) in [
        ("atlas", "pending", "Atlas readiness", "retry"),
        ("beacon", "needs_attention", "Beacon approval", "woken"),
    ] {
        let f = Fixture::new();
        let bundle_dir = f.dir.path().join(".trk/vendor");
        std::fs::create_dir(&bundle_dir).unwrap();
        f.write(
            "config.toml",
            &format!(
                "{}\n[imports]\nvendor = \"vendor/bundle.toml\"\n",
                CONFIG.replace(
                    "gates = [\"gates.report\"]",
                    "gates = [\"vendor.gates.release\"]"
                )
            ),
        );
        f.write(
            "vendor/bundle.toml",
            &format!(
                r#"schema = 2
[exports.gates]
release = "gates.delivery"
[gates.delivery]
description = "Observe a private deployment service"
purpose = "prerequisite"
permissions = []
parameters = {{ report = {{ type = "string", required = true, description = "Immutable release report identifier", max_bytes = 64 }} }}
interval = "5m"
timeout = "2s"
handler = {{ kind = "executable", argv = ["./{provider}"], protocol = "gate-v1", context = {{ blocked_outcome = "{policy}" }} }}
display = {{ fields = [{{ key = "status", label = "{label}", type = "string" }}, {{ key = "reviewers", label = "Available reviewers", type = "integer" }}], link_hosts = ["{provider}.example.org"] }}
"#
            ),
        );
        let handler = bundle_dir.join(provider);
        std::fs::write(
            &handler,
            format!(
                r"#!/usr/bin/env python3
import json, pathlib, sys
r = json.load(sys.stdin)
assert r['inputs'] == {{'report': 'release-42'}}
pathlib.Path('calls').write_text('observed')
print(json.dumps({{'protocol': 'gate-v1', 'outcome': r['context']['blocked_outcome'],
    'summary': '{provider} release blocked',
    'primary_link': {{'label': 'Release 42', 'url': 'https://{provider}.example.org/releases/42'}},
    'facts': {{'status': {{'type': 'string', 'value': 'blocked'}},
              'reviewers': {{'type': 'integer', 'value': None, 'unknown_reason': 'service unavailable'}}}}}}))
"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&handler, std::fs::Permissions::from_mode(0o700)).unwrap();
        let discovery = f.ok(&["gates", "--issue", &f.id]);
        let gate = &discovery["gates"][0];
        assert_eq!(gate["reference"], "vendor.gates.release");
        assert_eq!(gate["parameters"]["report"]["type"], "string");
        assert_eq!(gate["display"]["fields"][0]["label"], label);
        assert!(gate["origins"].to_string().contains("bundle.toml"));
        assert!(!bundle_dir.join("calls").exists());
        f.ok(&[
            "wait",
            &f.id,
            "--gate",
            "vendor.gates.release",
            "--param",
            "report=\"release-42\"",
            "--reason",
            "Await private deployment",
        ]);
        assert!(!bundle_dir.join("calls").exists());
        let log = f
            .command()
            .args(["--format", "pretty", "--no-color", "log", &f.id])
            .output()
            .unwrap();
        assert!(log.status.success());
        let log = String::from_utf8(log.stdout).unwrap();
        assert!(
            log.contains("waiting on gate vendor.gates.release"),
            "{log}"
        );
        assert!(!log.contains("no condition, a human decides"), "{log}");
        let wait = f.wait_id();
        assert_eq!(f.run()["result"], expected);
        assert_eq!(
            std::fs::read_to_string(bundle_dir.join("calls")).unwrap(),
            "observed"
        );
        let result = f.result(&wait);
        let observation = &result["evidence"]["observation"];
        assert_eq!(observation["outcome"], policy);
        assert_eq!(
            observation["summary"],
            format!("{provider} release blocked")
        );
        assert_eq!(
            observation["primary_link"]["url"],
            format!("https://{provider}.example.org/releases/42")
        );
        assert_eq!(observation["facts"]["reviewers"]["value"], Value::Null);
        assert_eq!(result["accepted"]["display"]["fields"][0]["label"], label);
        let shown = f.ok(&["show", &f.id]);
        assert_eq!(
            if policy == "pending" {
                &shown["waiting"]["result"]
            } else {
                &shown["gate_result"]
            },
            &result
        );
        for args in [vec!["list"], vec!["dashboard"], vec!["queue", "list"]] {
            let data = f.ok(&args);
            let rows = if data.is_array() {
                &data
            } else {
                &data["issues"]
            };
            let issue = rows
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == f.id);
            // Queue membership ends when attention restores the claim.
            if policy == "pending" || args[0] != "queue" {
                let issue = issue.unwrap();
                assert_eq!(
                    if policy == "pending" {
                        &issue["waiting"]["result"]
                    } else {
                        &issue["gate_result"]
                    },
                    &result,
                    "{args:?}"
                );
            }
        }
        let output = f
            .command()
            .args(["--format", "pretty", "--no-color", "show", &f.id])
            .output()
            .unwrap();
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        for expected in [
            observation["summary"].as_str().unwrap(),
            observation["primary_link"]["url"].as_str().unwrap(),
            label,
            "blocked",
            "Available reviewers",
            "unknown: service unavailable",
            "last check",
            result["last_checked_at"].as_str().unwrap(),
        ] {
            assert!(text.contains(expected), "missing {expected:?}: {text}");
        }
        if policy == "pending" {
            let output = f
                .command()
                .args(["--format", "pretty", "--no-color", "list"])
                .output()
                .unwrap();
            assert!(output.status.success());
            let text = String::from_utf8(output.stdout).unwrap();
            assert!(text.contains("gated"), "{text}");
            assert!(text.contains("pending"), "{text}");
            assert!(text.contains("atlas release blocked"), "{text}");
        }
    }
}

#[test]
fn attention_and_invalid_or_failed_handlers_cannot_become_successful_observations() {
    for mode in [
        "attention",
        "invalid",
        "error",
        "timeout",
        "overflow",
        "changed",
        "revoked",
        "wrong_fact",
        "duplicate",
        "summary",
    ] {
        let f = Fixture::new();
        if mode == "timeout" {
            f.write(
                "config.toml",
                &CONFIG.replace("timeout = \"2s\"", "timeout = \"100ms\""),
            );
        }
        if mode == "attention" {
            f.response("needs_attention");
        }
        if mode == "invalid" {
            f.write("response.json", "not JSON");
        }
        if mode == "wrong_fact" {
            f.write("response.json", r#"{"protocol":"gate-v1","outcome":"satisfied","summary":"ok","facts":{"ready":{"type":"boolean","value":"true"}}}"#);
        }
        if mode == "duplicate" {
            f.write("response.json", r#"{"protocol":"gate-v1","outcome":"pending","outcome":"satisfied","summary":"ok","facts":{"ready":{"type":"boolean","value":true}}}"#);
        }
        if mode == "summary" {
            f.write("response.json", &json!({"protocol":"gate-v1","outcome":"satisfied","summary":"x".repeat(2049),"facts":{"ready":{"type":"boolean","value":true}}}).to_string());
        }
        if mode == "error" {
            f.response("satisfied");
        }
        f.write("mode", mode);
        f.write(
            "revoked.toml",
            &CONFIG.replace("gates = [\"gates.report\"]", "gates = []"),
        );
        f.accept();
        let wait = f.wait_id();
        let run = f.run();
        assert_eq!(run["result"], "woken", "{mode}: {run:#}");
        let result = f.result(&wait);
        if mode == "attention" {
            assert_eq!(
                result["evidence"]["observation"]["outcome"], "needs_attention",
                "{mode}: {result:#}"
            );
        } else {
            assert_eq!(
                result["evidence"]["kind"], "runner_error",
                "{mode}: {result:#}"
            );
            assert!(
                result["evidence"].get("observation").is_none(),
                "{mode}: {result:#}"
            );
        }
        assert_eq!(f.ok(&["show", &f.id])["state"], "claimed", "{mode}");
        let calls = f.calls();
        if mode == "timeout" {
            assert_eq!(result["evidence"]["error"]["code"], "timeout", "{result:#}");
            assert_eq!(run["timed_out"], true, "{mode}: {run:#}");
            assert_eq!(result["wake"]["status"], "delivered", "{mode}: {result:#}");
            // The deadline may expire before the handler gets CPU time. Any
            // recorded invocation must still be unique.
            if !calls.is_empty() {
                assert_eq!(calls, "called\n", "{mode}");
            }
        } else {
            assert_eq!(calls, "called\n", "{mode}");
        }
    }
}

#[test]
fn queue_presents_observations_and_runner_errors_without_process_exit_inference() {
    for (mode, outcome, label, exit) in [
        ("normal", "pending", "pending → waiting", json!(75)),
        ("normal", "needs_attention", "needs_attention", json!(1)),
        ("error", "satisfied", "runner error", Value::Null),
    ] {
        let f = Fixture::new();
        let sender = f.dir.path().join(".trk/capture-wake");
        f.write(
            "capture-wake",
            "#!/bin/sh\nprintf '%s' \"$1\" > \"$(dirname \"$0\")/wake-message\"\n",
        );
        std::fs::set_permissions(&sender, std::fs::Permissions::from_mode(0o700)).unwrap();
        f.write(
            "config.toml",
            &CONFIG.replace(
                r#"send = ["/usr/bin/true", "{name}", "{text}"]"#,
                &format!("send = {}", json!([sender, "{text}"])),
            ),
        );
        f.response(outcome);
        f.write("mode", mode);
        f.accept();
        let wait = f.wait_id();
        let output = f
            .command()
            .args(["--format", "pretty", "queue", "run", &f.id, "--no-gc"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains(label), "{mode}/{outcome}: {text}");
        assert!(!text.contains("(exit "), "{text}");
        let journal = f.ok(&["dashboard"])["condition_runs"][0].clone();
        assert_eq!(journal["exit"], exit);
        let result = f.result(&wait);
        if mode == "error" {
            assert_eq!(result["evidence"]["kind"], "runner_error");
            assert_eq!(result["evidence"]["error"]["code"], "nonzero_exit");
            assert!(journal["output"].as_str().unwrap().contains('7'));
        } else {
            assert_eq!(result["evidence"]["observation"]["outcome"], outcome);
            assert_eq!(journal["output"], "Report checked");
        }
        if outcome != "pending" {
            let message = std::fs::read_to_string(f.dir.path().join(".trk/wake-message")).unwrap();
            assert!(message.contains("Summary/diagnostic:"), "{message}");
            if mode == "error" {
                assert!(message.contains("Runner error"), "{message}");
                assert!(message.contains("nonzero_exit"), "{message}");
                assert!(!message.contains("Gate observation:"), "{message}");
            } else {
                assert!(
                    message.contains("Gate observation: needs_attention"),
                    "{message}"
                );
            }
        }
    }
}

#[test]
fn revoked_before_execution_and_manual_waits_never_execute() {
    for change in ["policy", "bytes"] {
        let f = Fixture::new();
        f.accept();
        let wait = f.wait_id();
        f.ok(&["edit", &f.id, "-t", "Renamed before revocation"]);
        if change == "policy" {
            f.write(
                "config.toml",
                &CONFIG.replace("gates = [\"gates.report\"]", "gates = []"),
            );
        } else {
            f.write("handler", &format!("{HANDLER}\n"));
        }
        let run = f.run();
        assert_eq!(run["result"], "woken", "{run:#}");
        assert_eq!(
            f.result(&wait)["evidence"]["error"]["code"],
            "handler_revoked"
        );
        assert_eq!(f.calls(), "");
    }
    let f = Fixture::new();
    f.ok(&["wait", &f.id, "--reason", "Human decision"]);
    assert_eq!(f.ok(&["queue", "run", "--no-gc"])["results"], json!([]));
    assert_eq!(f.calls(), "");
}

#[test]
fn stale_wait_during_handler_keeps_replacement_untouched() {
    let f = Fixture::new();
    f.write("mode", "stale");
    f.accept();
    let old = f.wait_id();
    let run = f.run();
    assert_eq!(run["result"], "skipped", "{run:#}");
    let show = f.ok(&["show", &f.id]);
    assert_eq!(show["waiting"]["kind"], "manual");
    assert_ne!(f.wait_id(), old);
    assert!(
        f.store()
            .read(None, |c| c.latest_gate_result(&old))
            .unwrap()
            .is_none()
    );
    assert_eq!(f.calls(), "called\n");
}

#[test]
fn restart_after_reserved_attempt_never_reexecutes_and_unapplied_observation_is_reused() {
    for observed in [false, true] {
        let f = Fixture::new();
        f.accept();
        let wait = f.wait_id();
        let mut store = f.store();
        store.write(ACTOR, false, |c| {
            let (attempt, started, _) = c.begin_gate_attempt(&f.id, &wait)?.unwrap();
            if observed {
                let accepted = c.accepted_wait(&f.id)?.unwrap();
                let trk_core::waits::WaitPayload::Gated { gate } = accepted.payload else { unreachable!() };
                let observation = trk_core::gate::GateObservation::from_bytes(&gate.display, &serde_json::to_vec(&json!({"protocol":"gate-v1", "outcome":"satisfied", "summary":"already observed", "facts":{"ready":{"type":"boolean","value":true}}}))?).unwrap();
                c.record_gate_result(&f.id, &wait, &attempt, &started, trk_core::waits::GateEvidence::Observation { observation })?;
            }
            Ok(())
        }).unwrap();
        drop(store);
        f.ok(&["edit", &f.id, "-t", "Renamed before recovery"]);
        assert_eq!(
            f.run()["result"],
            if observed { "pass_woken" } else { "woken" }
        );
        assert_eq!(f.calls(), "");
        if !observed {
            assert_eq!(
                f.result(&wait)["evidence"]["error"]["code"],
                "interrupted_attempt"
            );
        }
    }
}

#[test]
fn interrupted_live_handler_is_not_duplicated_on_restart() {
    let f = Fixture::new();
    f.write("mode", "timeout");
    f.write(
        "config.toml",
        &CONFIG.replace("timeout = \"2s\"", "timeout = \"5s\""),
    );
    f.accept();
    let wait = f.wait_id();
    let mut child = f
        .command()
        .args(["queue", "run", &f.id, "--no-gc", "--json"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while f.calls().is_empty() {
        assert!(start.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(5));
    }
    // Graceful runner interruption must stop its group but preserve reservation.
    rustix::process::kill_process(
        rustix::process::Pid::from_child(&child),
        rustix::process::Signal::TERM,
    )
    .unwrap();
    assert!(!child.wait().unwrap().success());
    assert_eq!(f.run()["result"], "woken");
    assert_eq!(
        f.result(&wait)["evidence"]["error"]["code"],
        "interrupted_attempt"
    );
    assert_eq!(f.calls(), "called\n");
}

#[test]
fn wake_cap_and_delivery_failure_reopen_without_completion() {
    for mode in ["cap", "delivery", "missing"] {
        let f = Fixture::new();
        if mode == "cap" {
            f.write(
                "config.toml",
                &format!("{CONFIG}\n[queue]\nmax_wakes = 0\n"),
            );
            f.response("needs_attention");
        } else if mode == "delivery" {
            f.write(
                "config.toml",
                &CONFIG.replace(
                    "send = [\"/usr/bin/true\", \"{name}\", \"{text}\"]",
                    "send = [\"/usr/bin/false\", \"{name}\", \"{text}\"]",
                ),
            );
            f.response("satisfied");
        } else {
            f.write(
                "config.toml",
                &CONFIG.replace(
                    "exists = [\"/usr/bin/true\", \"{name}\"]",
                    "exists = [\"/usr/bin/false\", \"{name}\"]",
                ),
            );
            f.response("satisfied");
        }
        f.accept();
        let wait = f.wait_id();
        assert_eq!(
            f.run()["result"],
            if mode == "cap" {
                "failed"
            } else {
                "pass_reopened"
            },
            "{mode}"
        );
        let shown = f.ok(&["show", &f.id]);
        assert_eq!(shown["state"], "open");
        assert_eq!(shown["close_reason"], Value::Null);
        assert!(shown["claim"].is_null());
        let exact = f.result(&wait);
        assert_eq!(shown["gate_result"], exact);
        for args in [vec!["list"], vec!["dashboard"]] {
            let data = f.ok(&args);
            let rows = if data.is_array() {
                &data
            } else {
                &data["issues"]
            };
            let issue = rows
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == f.id)
                .unwrap();
            assert_eq!(issue["gate_result"], exact, "{mode}: {args:?}");
        }
        if mode == "cap" {
            assert_eq!(
                exact["evidence"]["observation"]["outcome"],
                "needs_attention"
            );
        } else {
            assert_eq!(exact["evidence"]["observation"]["outcome"], "satisfied");
        }
        // A new manual wait must not inherit the previous gate's evidence.
        f.ok(&["claim", &f.id]);
        f.ok(&[
            "wait",
            &f.id,
            "--reason",
            "Human decision after delivery failure",
        ]);
        let manual = f.ok(&["show", &f.id]);
        assert_eq!(manual["waiting"]["kind"], "manual");
        assert!(manual["gate_result"].is_null());
        assert!(manual["waiting"].get("result").is_none());
        assert_eq!(f.ok(&["queue", "run", "--no-gc"])["results"], json!([]));
    }
}

fn blocker_fixture() -> Fixture {
    let f = Fixture::new();
    f.write(
        "config.toml",
        &format!(
            "{}\n[imports]\nstd = \"builtin:standard@1\"\n",
            CONFIG.replace(
                "gates = [\"gates.report\"]",
                "gates = [\"std.gates.blockers-satisfied\"]"
            )
        ),
    );
    f
}

fn blocker_wait(f: &Fixture) {
    f.ok(&[
        "wait",
        &f.id,
        "--gate",
        "blockers-satisfied",
        "--reason",
        "Need the foundation",
    ]);
}

fn blocker_result(f: &Fixture, outcome: &str) -> Value {
    let shown = f.ok(&["show", &f.id]);
    assert_eq!(shown["state"], "waiting");
    assert_eq!(shown["derived"]["ready"], false);
    let waiting = &shown["waiting"];
    assert_eq!(waiting["due"], outcome != "pending");
    assert_eq!(waiting["next_run_at"].is_null(), outcome == "pending");
    assert_eq!(
        waiting["result"]["evidence"]["observation"]["outcome"],
        outcome
    );
    waiting["result"]["result_id"].clone()
}

#[test]
fn blockers_satisfied_is_parameterless_wake_only_and_empty_is_immediate() {
    let f = blocker_fixture();
    let gates = f.ok(&["gates", "--issue", &f.id]);
    let gate = &gates["gates"][0];
    assert_eq!(gate["name"], "blockers-satisfied");
    assert_eq!(gate["parameters"], json!({}));
    assert_eq!(gate["purpose"], "prerequisite");
    assert_eq!(gate["default_on_pass"], "wake");
    for options in [
        ["--param", "id=\"other\""],
        ["--every", "1m"],
        ["--on-pass", "close"],
    ] {
        let output = f
            .command()
            .args([
                "wait",
                &f.id,
                "--gate",
                "blockers-satisfied",
                "-r",
                "Continue",
                "--json",
            ])
            .args(options)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert_eq!(f.ok(&["show", &f.id])["state"], "claimed");
    }
    blocker_wait(&f);
    let result = blocker_result(&f, "satisfied");
    assert_eq!(f.run()["result"], "pass_woken");
    let shown = f.ok(&["show", &f.id]);
    assert_eq!(shown["state"], "claimed");
    assert_eq!(shown["gate_result"]["result_id"], result);
    assert!(shown["close_reason"].is_null());
    assert_eq!(f.calls(), "");
}

#[test]
fn blockers_satisfied_tracks_live_modes_abandonment_and_reopening_without_polling() {
    let f = blocker_fixture();
    let a = f.ok(&["create", "First", "--blocks", &f.id]);
    let a = a["id"].as_str().unwrap();
    blocker_wait(&f);
    let wait_id = f.wait_id();
    let initial = blocker_result(&f, "pending");
    f.store()
        .read(None, |c| {
            assert!(c.check_delay()?.is_none());
            assert_eq!(c.check_queue(false)?, [] as [trk_core::model::Issue; 0]);
            Ok(())
        })
        .unwrap();
    assert_eq!(f.ok(&["list", "due"]), json!([]));
    assert_eq!(
        f.ok(&["queue", "run", "--all", "--no-gc"])["results"],
        json!([])
    );
    assert_eq!(
        timer_at(&f, "2030-01-01T00:00:00Z", &["queue", "run", "--no-gc"])["results"],
        json!([])
    );
    assert_eq!(blocker_result(&f, "pending"), initial);
    f.ok(&["close", a, "--abandoned"]);
    blocker_result(&f, "needs_attention");
    let b = f.ok(&["create", "Alternative", "--blocks", &f.id]);
    let b = b["id"].as_str().unwrap();
    blocker_result(&f, "needs_attention");
    f.ok(&["edit", &f.id, "--blocker-mode", "any"]);
    blocker_result(&f, "pending");
    f.ok(&["close", b]);
    let stale = blocker_result(&f, "satisfied");
    f.ok(&["reopen", b]);
    blocker_result(&f, "pending");
    f.store()
        .write(ACTOR, false, |c| {
            let disposition = |result: &Value| {
                c.gate_result(result.as_str().unwrap())
                    .unwrap()
                    .disposition
                    .unwrap()
            };
            assert_eq!(disposition(&initial)["disposition"], "retry");
            assert_eq!(disposition(&stale)["disposition"], "superseded");
            assert_eq!(
                c.restore_gate_result(&f.id, stale.as_str().unwrap(), None)?,
                trk_core::ops::CheckResult::Skipped
            );
            Ok(())
        })
        .unwrap();
    f.ok(&["close", b, "--abandoned"]);
    blocker_result(&f, "needs_attention");
    f.ok(&["reopen", a]);
    blocker_result(&f, "pending");
    f.ok(&["edit", &f.id, "--blocker-mode", "all"]);
    blocker_result(&f, "needs_attention");
    assert_eq!(f.wait_id(), wait_id);
    assert_eq!(f.run()["result"], "woken");
    let shown = f.ok(&["show", &f.id]);
    assert_eq!(shown["wake_count"], 1);
    assert_eq!(shown["state"], "claimed");
}

#[test]
fn blockers_satisfied_concurrent_closes_and_repeated_recovery_deliver_once() {
    let f = blocker_fixture();
    let create = |title| {
        f.ok(&["create", title, "--blocks", &f.id])["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let a = create("First");
    let b = create("Second");
    blocker_wait(&f);
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for id in [&a, &b] {
            let barrier = &barrier;
            let mut store = f.store();
            scope.spawn(move || {
                barrier.wait();
                store
                    .write(ACTOR, false, |c| c.close(id, "done", None, false))
                    .unwrap();
            });
        }
    });
    let result = blocker_result(&f, "satisfied");
    for _ in 0..2 {
        f.store()
            .write(ACTOR, false, |c| {
                let pid = i64::from(std::process::id());
                c.check_watch_register(pid, None)?;
                c.check_watch_release(pid, None)
            })
            .unwrap();
        assert_eq!(blocker_result(&f, "satisfied"), result);
    }
    assert_eq!(f.run()["result"], "pass_woken");
    assert_eq!(f.ok(&["queue", "run", "--no-gc"])["results"], json!([]));
    let shown = f.ok(&["show", &f.id, "--with", "claims"]);
    assert_eq!(shown["claims"].as_array().unwrap().len(), 2);
    assert_eq!(shown["gate_result"]["result_id"], result);
}

#[test]
fn blockers_satisfied_cannot_bypass_revocation_or_failed_delivery() {
    for revoked in [true, false] {
        let f = blocker_fixture();
        if !revoked {
            let path = f.dir.path().join(".trk/config.toml");
            f.write(
                "config.toml",
                &std::fs::read_to_string(path)
                    .unwrap()
                    .replace("send = [\"/usr/bin/true\"", "send = [\"/usr/bin/false\""),
            );
        }
        blocker_wait(&f);
        if revoked {
            f.write("config.toml", CONFIG);
            assert_eq!(f.run()["result"], "woken");
            assert_eq!(
                f.ok(&["show", &f.id])["gate_result"]["evidence"]["error"]["code"],
                "handler_revoked"
            );
        } else {
            f.run();
            let shown = f.ok(&["show", &f.id]);
            assert_eq!(shown["state"], "open");
            assert!(shown["claim"].is_null());
            assert_eq!(shown["gate_result"]["wake"]["status"], "failed");
        }
    }
}

fn timer_fixture() -> Fixture {
    let f = Fixture::new();
    f.write(
        "config.toml",
        &format!(
            "{}\n[imports]\nstd = \"builtin:standard@1\"\n",
            CONFIG.replace(
                "gates = [\"gates.report\"]",
                "gates = [\"std.gates.timer\"]"
            )
        ),
    );
    f
}

fn timer_at(f: &Fixture, now: &str, args: &[&str]) -> Value {
    let output = f
        .command()
        .env("TRK_NOW", now)
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|e| panic!("{args:?}: {e}; {}", String::from_utf8_lossy(&output.stderr)));
    assert!(
        output.status.success(),
        "{args:?}: {value:#}; {}",
        String::from_utf8_lossy(&output.stderr)
    );
    value["data"].clone()
}

#[test]
fn overdue_timer_keeps_its_lane_and_warning_during_unrelated_work() {
    let f = timer_fixture();
    timer_at(
        &f,
        "2026-12-01T00:00:00Z",
        &[
            "wait",
            &f.id,
            "--gate",
            "timer",
            "--param",
            "after=\"1s\"",
            "--reason",
            "Resume",
        ],
    );
    let mut store = f.store();
    store.opts.now = Some("2026-12-01T00:05:00Z".parse().unwrap());
    store.opts.queue.concurrency = 2;
    let pid = i64::from(std::process::id());
    store.write(ACTOR, false, |c| {
        let id = "bv11d";
        c.create(trk_core::ops::NewIssue {id: Some(id.into()), title: "Build".into(), ..Default::default()})?;
        c.claim(id, trk_core::ops::ClaimOpts::default())?;
        c.wait_gated(id, "Build", trk_core::waits::GatedWait {
            gate: "compile".into(), definition_fingerprint: "fixture".into(),
            inputs: json!({}), context: json!({}), handler: json!({}), display: trk_core::gate::DisplaySchema::default(),
            schedule: trk_core::waits::GateSchedule {interval_seconds: 300, timeout_ms: 600_000,
                next_check_at: c.ts(), deadline: None},
            purpose: trk_core::waits::GatePurpose::Completion, on_pass: trk_core::model::OnPass::Close,
            obligations: json!({"requirements":{"locks":[],"locks_defaulted":false,"pool":"build"}}),
        })?;
        c.check_lock_take(pid, trk_core::system::hostname())?;
        c.reserve_execution(id, trk_core::execution::Kind::Gate, c.accepted_wait(id)?.as_ref())?;
        Ok(())
    }).unwrap();
    let dash = store
        .read(None, |c| c.dashboard(0, &|_, _, _| None))
        .unwrap();
    let timer = dash.issues.iter().find(|row| row.id == f.id).unwrap();
    let admission = timer.waiting.as_ref().unwrap().admission.as_ref().unwrap();
    assert!(admission.timer && admission.blockers.is_empty());
    assert!(
        timer
            .attention
            .iter()
            .any(|reason| reason.contains("overdue"))
    );
}

#[test]
fn unassociated_timer_acceptance_and_wake_do_not_consult_git() {
    let f = timer_fixture();
    f.write("git", "#!/bin/sh\ntouch \"$TRK_HOME/git-called\"\nexit 1\n");
    let home = f.dir.path().join(".trk");
    std::fs::set_permissions(home.join("git"), std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(home.clone())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let run = |now: &str, args: &[&str]| {
        let output = f
            .command()
            .env("PATH", &path)
            .env("TRK_NOW", now)
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"].clone()
    };
    run(
        "2026-12-01T00:00:00Z",
        &[
            "wait",
            &f.id,
            "--gate",
            "timer",
            "--param",
            "after=\"1s\"",
            "--reason",
            "Resume",
        ],
    );
    let pass = run("2026-12-01T00:00:01Z", &["queue", "run", "--no-gc"]);
    assert_eq!(pass["results"][0]["result"], "pass_woken", "{pass}");
    assert!(!home.join("git-called").exists());
}

#[test]
fn mixed_precision_future_waits_sort_as_instants_in_list_and_schedule() {
    let f = timer_fixture();
    let start = "2026-12-01T00:00:00Z";
    let later = &f.id;
    let earlier = timer_at(&f, start, &["create", "Earlier timer"])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let tied = timer_at(&f, start, &["create", "Tied timer"])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for id in [&earlier, &tied] {
        f.store()
            .write(ACTOR, false, |c| {
                c.claim(
                    id,
                    ClaimOpts {
                        terminal: Some("fixture-terminal".into()),
                        host: trk_core::system::hostname().map(str::to_owned),
                        launcher: Some("fixture".into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
    }
    for (id, deadline) in [
        (later, "2026-12-01T00:00:01.000000001Z"),
        (&earlier, "2026-12-01T00:00:01Z"),
        (&tied, "2026-12-01T00:00:01.000000000Z"),
    ] {
        timer_at(
            &f,
            start,
            &[
                "wait",
                id,
                "--gate",
                "timer",
                "--param",
                &format!("at={deadline:?}"),
                "--reason",
                "Inspect report",
            ],
        );
    }
    let mut chronological = vec![earlier, tied];
    chronological.sort();
    let descending = vec![
        later.clone(),
        chronological[0].clone(),
        chronological[1].clone(),
    ];
    chronological.push(later.clone());
    for (sort, expected) in [("next-run", &chronological), ("-next-run", &descending)] {
        let listed = timer_at(&f, start, &["list", &format!("--sort={sort}")]);
        let ids: Vec<_> = listed
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, expected.iter().map(String::as_str).collect::<Vec<_>>());
    }
    let schedule = timer_at(&f, start, &["queue", "schedule"]);
    let ids: Vec<_> = schedule["scheduled"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["issue"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        chronological.iter().map(String::as_str).collect::<Vec<_>>()
    );
}

#[test]
fn timer_due_schedule_survives_early_forced_polls_and_overdue_restart() {
    let f = timer_fixture();
    let start = "2026-12-01T00:00:00Z";
    let deadline = "2026-12-01T00:00:00.123Z";
    let accepted = timer_at(
        &f,
        start,
        &[
            "wait",
            &f.id,
            "--gate",
            "timer",
            "--param",
            "after=\"123ms\"",
            "--reason",
            "Inspect report after cooldown",
        ],
    );
    assert_eq!(accepted["waiting"]["schedule"]["deadline"], deadline);
    assert_eq!(accepted["waiting"]["schedule"]["next_check_at"], deadline);
    let wait = f.wait_id();
    // A separate process reads the persisted schedule without rebinding after.
    assert_eq!(
        timer_at(&f, start, &["queue", "run", "--no-gc"])["results"],
        json!([])
    );
    assert_eq!(timer_at(&f, start, &["list", "due"]), json!([]));
    for (now, selection) in [
        (start, f.id.as_str()),
        ("2026-12-01T00:00:00.122999999Z", "--all"),
    ] {
        let run = timer_at(&f, now, &["queue", "run", selection, "--no-gc"]);
        assert_eq!(run["results"][0]["result"], "retry");
        let shown = timer_at(&f, now, &["show", &f.id]);
        assert_eq!(shown["state"], "waiting");
        assert_eq!(shown["waiting"]["schedule"]["deadline"], deadline);
        assert_eq!(shown["waiting"]["schedule"]["next_check_at"], deadline);
        assert_eq!(
            f.store()
                .read(None, |c| Ok(c.issue(&f.id)?.wake_count))
                .unwrap(),
            0
        );
        let result = f.result(&wait);
        assert_eq!(result["evidence"]["observation"]["outcome"], "pending");
        assert_eq!(
            result["evidence"]["observation"]["facts"]["deadline"]["value"],
            deadline
        );
    }
    // Simulate downtime by moving the runner clock without a sleeping handler.
    let overdue = "2026-12-01T00:20:00Z";
    let run = timer_at(&f, overdue, &["queue", "run", "--no-gc"]);
    assert_eq!(run["results"][0]["result"], "pass_woken");
    let shown = timer_at(&f, overdue, &["show", &f.id]);
    assert_eq!(shown["state"], "claimed");
    assert_eq!(shown["close_reason"], Value::Null);
    let result = f.result(&wait);
    let facts = &result["evidence"]["observation"]["facts"];
    assert_eq!(facts["deadline"]["value"], deadline);
    assert_eq!(facts["accepted_at"]["value"], start);
    assert_eq!(facts["observed_at"]["value"], overdue);
    assert_eq!(
        facts["pending_work"]["value"],
        "Inspect report after cooldown"
    );
    assert_eq!(result["wake"]["status"], "delivered");
    assert_eq!(
        timer_at(&f, overdue, &["queue", "run", "--no-gc"])["results"],
        json!([])
    );
    let rejected = f
        .command()
        .env("TRK_NOW", overdue)
        .args([
            "wait",
            &f.id,
            "--gate",
            "timer",
            "--param",
            "after=\"1ms\"",
            "--reason",
            "Try another timer",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert_eq!(timer_at(&f, overdue, &["show", &f.id])["state"], "claimed");
}

#[test]
fn timer_absolute_deadline_is_normalized_and_wakes_at_equality_or_when_already_past() {
    for (at, expected) in [
        (
            "2026-11-30T22:00:00.999999999-02:00",
            "2026-12-01T00:00:00.999999999Z",
        ),
        ("2026-11-30T21:00:00-02:00", "2026-11-30T23:00:00Z"),
    ] {
        let f = timer_fixture();
        let now = "2026-12-01T00:00:00.999999999Z";
        let accepted = timer_at(
            &f,
            now,
            &[
                "wait",
                &f.id,
                "--gate",
                "timer",
                "--param",
                &format!("at={at:?}"),
                "--reason",
                "Inspect report",
            ],
        );
        assert_eq!(accepted["waiting"]["inputs"]["at"], expected);
        assert_eq!(accepted["waiting"]["schedule"]["deadline"], expected);
        assert_eq!(
            timer_at(&f, now, &["queue", "run", "--no-gc"])["results"][0]["result"],
            "pass_woken"
        );
        assert_eq!(timer_at(&f, now, &["show", &f.id])["state"], "claimed");
    }
}

#[test]
fn satisfied_timer_delivery_failure_keeps_pending_work_open() {
    let f = timer_fixture();
    let config = std::fs::read_to_string(f.dir.path().join(".trk/config.toml")).unwrap();
    f.write(
        "config.toml",
        &config.replace(
            "send = [\"/usr/bin/true\", \"{name}\", \"{text}\"]",
            "send = [\"/usr/bin/false\", \"{name}\", \"{text}\"]",
        ),
    );
    let now = "2026-12-01T00:00:00Z";
    timer_at(
        &f,
        now,
        &[
            "wait",
            &f.id,
            "--gate",
            "timer",
            "--param",
            "at=\"2026-11-30T00:00:00Z\"",
            "--reason",
            "Inspect report after cooldown",
        ],
    );
    let wait = f.wait_id();
    assert_eq!(
        timer_at(&f, now, &["queue", "run", "--no-gc"])["results"][0]["result"],
        "pass_reopened"
    );
    let shown = timer_at(&f, now, &["show", &f.id, "--with", "notes"]);
    assert_eq!(shown["state"], "open");
    assert_eq!(shown["close_reason"], Value::Null);
    assert!(shown["claim"].is_null());
    assert_eq!(
        f.result(&wait)["evidence"]["observation"]["outcome"],
        "satisfied"
    );
    assert!(
        shown["notes"]
            .to_string()
            .contains("Inspect report after cooldown")
    );
}

#[test]
fn timer_restored_lease_expiry_reopens_with_exact_pending_work() {
    let f = timer_fixture();
    let now = "2026-12-01T00:00:00Z";
    timer_at(
        &f,
        now,
        &[
            "wait",
            &f.id,
            "--gate",
            "timer",
            "--param",
            "at=\"2026-11-30T00:00:00Z\"",
            "--reason",
            "Inspect report after cooldown",
        ],
    );
    assert_eq!(
        timer_at(&f, now, &["queue", "run", "--no-gc"])["results"][0]["result"],
        "pass_woken"
    );
    timer_at(
        &f,
        "2026-12-01T01:00:00Z",
        &["note", &f.id, "Inspect expired continuation"],
    );
    let shown = timer_at(
        &f,
        "2026-12-01T01:00:00Z",
        &["show", &f.id, "--with", "notes"],
    );
    assert_eq!(shown["state"], "open");
    assert_eq!(shown["close_reason"], Value::Null);
    assert!(shown["claim"].is_null());
    assert!(
        shown["notes"]
            .to_string()
            .contains("Inspect report after cooldown")
    );
}

#[test]
fn renamed_wait_runs_when_due_and_applies_its_exact_result() {
    let f = Fixture::new();
    f.accept();
    let wait = f.wait_id();
    f.ok(&["edit", &f.id, "-t", "Renamed while waiting"]);
    assert_eq!(f.ok(&["list", "due"])[0]["id"], f.id);
    let run = f.ok(&["queue", "run", "--no-gc"])["results"][0].clone();
    assert_eq!(run["result"], "retry", "{run:#}");
    assert_eq!(f.calls(), "called\n");
    assert_eq!(f.wait_id(), wait);
    assert_eq!(f.result(&wait)["accepted"]["wait_id"], wait);
    assert_eq!(f.ok(&["list", "due"]), json!([]));
    f.response("satisfied");
    assert_eq!(f.run()["result"], "pass_woken");
    let show = f.ok(&["show", &f.id]);
    assert_eq!(show["title"], "Renamed while waiting");
    assert_eq!(show["state"], "claimed");
    assert_eq!(f.result(&wait)["wake"]["status"], "delivered");
}

#[test]
fn legacy_wait_survives_upgrade_and_an_owner_lost_before_launch() {
    use trk_core::execution::Kind;
    const CHILD: &str = "TRK_TEST_RESERVE_THEN_EXIT";
    if let Ok(id) = std::env::var(CHILD) {
        let path = std::path::PathBuf::from(std::env::var_os("TRK_HOME").unwrap()).join("trk.db");
        let mut store = Store::open(&path, trk_core::StoreOpts::default()).unwrap();
        store
            .write(ACTOR, false, |c| {
                let accepted = c.accepted_wait(&id)?.unwrap();
                c.reserve_execution(&id, Kind::Gate, Some(&accepted))?;
                Ok(())
            })
            .unwrap();
        return;
    }
    let f = Fixture::new();
    f.accept();
    historical_wait(&f, None, true);
    let wait = f.wait_id();
    // Reproduce the previous installation shape with its real pinned wait.
    f.store()
        .conn()
        .execute_batch(
            "DROP TABLE work_binding; DROP TABLE adoption_intent;
                        DROP TABLE queue_execution; PRAGMA user_version=30",
        )
        .unwrap();
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "legacy_wait_survives_upgrade_and_an_owner_lost_before_launch",
        ])
        .env(CHILD, &f.id)
        .env("HOME", f.dir.path().join("home"))
        .env("TRK_HOME", f.dir.path().join(".trk"))
        .status()
        .unwrap();
    assert!(child.success());
    let list = f.ok(&["queue", "list"]);
    assert_eq!(list["executions"][0]["phase"], "reserved");
    assert_eq!(list["executions"][0]["wait_id"], wait);
    assert!(
        list["executions"][0]["resources"]
            .as_array()
            .unwrap()
            .contains(&json!("global"))
    );
    assert!(list["lock"].is_null());
    assert_eq!(f.run()["result"], "retry");
    assert_eq!(f.calls(), "called\n");
    assert_eq!(f.wait_id(), wait);
    assert_eq!(f.ok(&["queue", "list"])["executions"], json!([]));
    assert!(
        f.dir
            .path()
            .join(".trk/backups")
            .read_dir()
            .unwrap()
            .next()
            .is_some()
    );
}

#[test]
fn lost_wake_acknowledgement_requires_inspection_not_another_send() {
    let f = Fixture::new();
    f.write("config.toml", &CONFIG.replace(
        r#"send = ["/usr/bin/true", "{name}", "{text}"]"#,
        r#"send = ["/bin/sh", "-c", "echo sent >> \"$TRK_HOME/messages\"; while [ ! -f \"$TRK_HOME/release\" ]; do sleep 0.02; done", "{name}", "{text}"]"#,
    ));
    f.response("satisfied");
    f.accept();
    let wait = f.wait_id();
    let mut child = f
        .command()
        .args(["queue", "run", &f.id, "--no-gc", "--json"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let messages = f.dir.path().join(".trk/messages");
    let start = Instant::now();
    while !messages.exists() {
        assert!(child.try_wait().unwrap().is_none());
        assert!(start.elapsed() < Duration::from_secs(8));
        std::thread::sleep(Duration::from_millis(10));
    }
    let before = f.ok(&["queue", "list"])["executions"][0].clone();
    assert_eq!(before["phase"], "delivering");
    assert_eq!(before["pid"], child.id());
    assert_eq!(before["wait_id"], wait);
    let pgid = before["pgid"].as_i64().unwrap();
    assert!(before["child_birth"].is_string());
    assert!(
        !f.command()
            .args(["send", &f.id, "another"])
            .output()
            .unwrap()
            .status
            .success()
    );
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(
        !f.command()
            .args(["queue", "unlock"])
            .output()
            .unwrap()
            .status
            .success()
    );
    f.write("release", "");
    let start = Instant::now();
    while trk_core::system::group_liveness(pgid) != trk_core::system::Liveness::Gone {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(f.ok(&["queue", "run", "--no-gc"])["busy"], true);
    assert!(
        !f.command()
            .args(["queue", "unlock", "--as", "agent:omp:test"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(f.ok(&["queue", "unlock"])["unlocked"], true);
    assert_eq!(f.ok(&["queue", "run", "--no-gc"])["results"], json!([]));
    let restored = f
        .store()
        .read(None, |c| c.active_claim(&f.id))
        .unwrap()
        .unwrap();
    assert_eq!(restored.id, before["claim_id"].as_i64().unwrap());
    assert!(f.result(&wait)["wake"].is_null());
    assert_eq!(std::fs::read_to_string(messages).unwrap(), "sent\n");
    assert_eq!(f.calls(), "called\n");
}
