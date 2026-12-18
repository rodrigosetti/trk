//! Discovery is read-only and policy-bound; diagnostics stay distinct from session briefings.
#![allow(
    clippy::panic,
    clippy::unwrap_used,
    reason = "Integration fixture setup and assertions fail the test on unexpected input or I/O"
)]

use std::path::Path;
use std::process::Command;

use serde_json::Value;

const CONFIG: &str = r#"
schema = 2
[issues]
default_type = "change"
[skill]
path = ""
[types.change]
repository = "optional"
fields = []
[types.keep]
repository = "optional"
fields = []
[routes.change]
agent = "agents.worker"
workflow = "workflows.notes"
[routes.keep]
agent = "agents.worker"
workflow = "workflows.notes"
[agents.worker]
tools = { mode = "unrestricted" }
[workflows.notes]
workspace = "session_directory"
deliverable = "notes"
gates = ["gates.report"]
[workflows.other]
workspace = "session_directory"
deliverable = "notes"
gates = []
[gates.report]
description = "Observe the immutable report"
parameters = { report = { type = "string", required = true, description = "Report identifier", max_bytes = 64 } }
purpose = "prerequisite"
permissions = ["report:read"]
handler = { kind = "executable", argv = ["./never-execute"], protocol = "gate-v1" }
display = { fields = [{ key = "ready", label = "Ready", type = "boolean" }], link_hosts = [] }
[gates.script]
description = "An isolated operation"
parameters = { script = { type = "script", required = true, description = "Submitted operation", max_bytes = 64 } }
purpose = "prerequisite"
permissions = ["script:observe"]
handler = { kind = "executable", argv = ["./never-execute"], protocol = "gate-v1" }
display = { fields = [], link_hosts = [] }
[compute]
default = "compute.default"
[compute.profiles.default]
harness = "harnesses.native"
[harnesses.native]
command = "/never-execute"
args = ["{{ briefing }}"]
tool_policy = { unrestricted = [] }
briefing = "arg"
"#;

struct Fixture {
    dir: tempfile::TempDir,
    id: String,
}

impl Fixture {
    fn new() -> Self {
        let mut fixture = Self {
            dir: tempfile::tempdir().unwrap(),
            id: String::new(),
        };
        fixture.ok(&["install", "--minimal"]);
        fixture.config(CONFIG);
        fixture.ok(&["create", "Inspect report"])["id"]
            .as_str()
            .unwrap()
            .clone_into(&mut fixture.id);
        fixture
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn config(&self, config: &str) {
        std::fs::write(self.root().join(".trk/config.toml"), config).unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin("trk"));
        command
            .current_dir(self.root())
            .env("TRK_USER_DIR", self.root().join("user"))
            .env("TRK_ACTOR", "human:gates@example.com")
            .env_remove("TRK_DIR")
            .env("HOME", self.root().join("home"))
            .env("TRK_HOME", self.root().join(".trk"))
            .env_remove("TRK_FORMAT")
            .env_remove("TRK_RUN_ID")
            .env_remove("TRK_AUTHORITY_GENERATION");
        command
    }

    fn ok(&self, args: &[&str]) -> Value {
        let output = self.command().arg("--json").args(args).output().unwrap();
        let envelope: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "{args:?}: {error}: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        assert!(output.status.success(), "{args:?}: {envelope:#}");
        assert_eq!(envelope["ok"], true);
        envelope["data"].clone()
    }

    fn err(&self, args: &[&str]) -> Value {
        let output = self.command().arg("--json").args(args).output().unwrap();
        assert!(!output.status.success(), "{args:?} unexpectedly succeeded");
        let envelope: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "{args:?}: {error}: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        assert_eq!(envelope["ok"], false);
        envelope["error"].clone()
    }

    #[cfg(unix)]
    fn executable_config(&self, config: &str) {
        use std::os::unix::fs::PermissionsExt;
        let handler = self.root().join(".trk/never-execute");
        std::fs::write(&handler, "#!/bin/sh\ntouch admission-ran-handler\n").unwrap();
        std::fs::set_permissions(&handler, std::fs::Permissions::from_mode(0o755)).unwrap();
        self.config(&format!(
            "{config}\n[launcher.profiles.fixture]\nsend = [\"/usr/bin/true\"]\n"
        ));
    }

    #[cfg(unix)]
    fn routable_claim(&self) {
        let mut store = trk_core::Store::open(
            &self.root().join(".trk/trk.db"),
            trk_core::StoreOpts::default(),
        )
        .unwrap();
        store
            .write("human:gates@example.com", false, |c| {
                c.claim(
                    &self.id,
                    trk_core::ops::ClaimOpts {
                        terminal: Some("fixture-terminal".into()),
                        host: trk_core::system::hostname().map(str::to_owned),
                        launcher: Some("fixture".into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
    }

    fn discover(&self) -> Value {
        self.ok(&["gates", "--issue", &self.id])
    }
}

#[test]
fn reports_contracts_origins_and_unprobed_runtime_without_mutation() {
    let fixture = Fixture::new();
    let database = fixture.root().join(".trk/trk.db");
    let before = std::fs::read(&database).unwrap();
    let discovery = fixture.discover();
    assert_eq!(discovery["manual"]["available"], true);
    assert!(
        discovery["manual"]["example"]
            .as_str()
            .unwrap()
            .contains(&fixture.id)
    );
    let report = &discovery["gates"][0];
    assert_eq!(report["reference"], "gates.report");
    assert_eq!(report["parameters"]["report"]["type"], "string");
    assert_eq!(report["parameters"]["report"]["required"], true);
    assert_eq!(report["parameters"]["report"]["max_bytes"], 64);
    assert_eq!(report["default_on_pass"], "wake");
    assert_eq!(report["availability"], "unprobed");
    assert_eq!(report["origins"][0]["identity"]["name"], "report");
    assert!(
        discovery["gates"]
            .as_array()
            .unwrap()
            .iter()
            .all(|gate| gate["name"] != "script")
    );
    let output = fixture
        .command()
        .args(["--format", "pretty", "gates", "--issue", &fixture.id])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Manual waiting is always available"));
    assert!(text.contains("unprobed"));
    assert!(text.contains("Wake only"));
    assert!(text.contains("--param report="));
    assert!(text.contains("Origin:"));
    assert!(text.contains("Parameter report:"));
    assert!(text.contains("\"max_bytes\":64"));
    assert!(text.contains("Constraints:"));
    assert_eq!(std::fs::read(database).unwrap(), before);
    assert!(!fixture.root().join(".trk/sessions").exists());
    assert!(!fixture.root().join(".trk/worktrees").exists());
}

#[test]
fn disabled_gate_is_explained_without_advertising_an_execution_example() {
    let fixture = Fixture::new();
    fixture.config(&CONFIG.replace("gates = [\"gates.report\"]", "gates = [\"gates.script\"]"));
    let discovery = fixture.discover();
    assert_eq!(discovery["manual"]["available"], true);
    assert_eq!(discovery["gates"][0]["availability"], "disabled");
    assert!(
        discovery["gates"][0]["disabled_reason"]
            .as_str()
            .unwrap()
            .contains("executor")
    );
    let output = fixture
        .command()
        .args(["--format", "pretty", "gates", "--issue", &fixture.id])
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Disabled:"));
    assert!(!text.contains("--gate gates.script"));
}

#[test]
fn live_plan_retains_selected_workflow_when_current_route_changes() {
    let fixture = Fixture::new();
    let plan = fixture.ok(&["run", &fixture.id, "--print", "--full"]);
    assert!(
        plan["briefing"]
            .as_str()
            .unwrap()
            .contains(plan["gates"]["manual"]["example"].as_str().unwrap())
    );
    fixture.config(&CONFIG.replacen(
        "workflow = \"workflows.notes\"",
        "workflow = \"workflows.other\"",
        1,
    ));
    let discovery = fixture.discover();
    assert_eq!(discovery["workflow"], "workflows.notes");
    assert_eq!(discovery["gates"][0]["reference"], "gates.report");
    let preview = fixture.ok(&["agent", "preview", "agents.worker", "--issue", &fixture.id]);
    assert_eq!(preview["gates"], discovery);
}

#[test]
fn live_policy_edit_and_missing_selected_workflow_require_explicit_reselection() {
    let fixture = Fixture::new();
    fixture.ok(&["run", &fixture.id, "--print"]);
    fixture.config(&CONFIG.replace("Observe the immutable report", "Observe a different report"));
    let changed = fixture.discover();
    assert_eq!(changed["manual"]["available"], true);
    assert_eq!(
        changed["gates"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
    assert!(
        changed["disabled_reason"]
            .as_str()
            .unwrap()
            .contains("policy changed")
    );
    fixture.config(&CONFIG.replace(
        "workflow = \"workflows.notes\"",
        "workflow = \"workflows.other\"",
    ));
    let removed = fixture.discover();
    assert_eq!(removed["manual"]["available"], true);
    assert!(
        removed["disabled_reason"]
            .as_str()
            .unwrap()
            .contains("workflow")
    );
    assert_eq!(
        removed["gates"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
}

#[test]
fn zero_gates_still_offer_manual_waiting() {
    let fixture = Fixture::new();
    fixture.config(&CONFIG.replace("gates = [\"gates.report\"]", "gates = []"));
    let discovery = fixture.discover();
    assert_eq!(discovery["manual"]["available"], true);
    assert_eq!(
        discovery["gates"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
}

#[test]
fn completion_requires_actual_issue_worktree_not_the_primary_checkout() {
    let fixture = Fixture::new();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(fixture.root())
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.com",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "initial",
    ]);
    fixture.ok(&["edit", &fixture.id, "--repo", "."]);
    let config = CONFIG
        .replace("repository = \"optional\"", "repository = \"required\"")
        .replace(
            "[workflows.notes]\nworkspace = \"session_directory\"\ndeliverable = \"notes\"",
            "[workflows.notes]\nworkspace = \"issue_worktree\"\ndeliverable = \"branch\"",
        )
        + r#"
[run]
base = "main"
[landings.local]
kind = "local_merge"
gate = "gates.ship"
[bindings.landing]
"workflows.notes" = "landings.local"
[gates.ship]
description = "Deliver the accepted branch"
parameters = {}
purpose = "completion"
permissions = ["branch:write"]
handler = { kind = "executable", argv = ["./never-execute"], protocol = "gate-v1" }
display = { fields = [], link_hosts = [] }
receipt = { bindings = ["wait_id", "revision", "repository", "base", "head"], evidence = { commit = "string" }, attestations = ["branch:write"] }
"#;
    fixture.config(&config);
    let missing = fixture.discover();
    let completion = missing["gates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|gate| gate["name"] == "ship")
        .unwrap();
    assert_eq!(completion["availability"], "disabled");
    assert!(
        completion["disabled_reason"]
            .as_str()
            .unwrap()
            .contains("worktree")
    );
    let plan = fixture.ok(&["run", &fixture.id, "--dry-run"]);
    let worktree = Path::new(plan["workspace"]["worktree"].as_str().unwrap());
    git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        &format!("trk/{}", fixture.id),
        worktree.to_str().unwrap(),
        "main",
    ]);
    let actual = fixture.discover();
    let completion = actual["gates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|gate| gate["name"] == "ship")
        .unwrap();
    assert_eq!(completion["availability"], "unprobed");
    assert_eq!(completion["default_on_pass"], "close");
}

#[test]
fn waiting_run_keeps_its_recorded_plan_after_claim_release() {
    let fixture = Fixture::new();
    let plan = fixture.ok(&["run", &fixture.id, "--print", "--full"]);
    let output = fixture
        .command()
        .env("TRK_ACTOR", plan["identity"]["actor"].as_str().unwrap())
        .env("TRK_RUN_ID", plan["run_id"].as_str().unwrap())
        .args([
            "--json",
            "wait",
            &fixture.id,
            "--reason",
            "Which report should I inspect?",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    fixture.config(&CONFIG.replacen(
        "workflow = \"workflows.notes\"",
        "workflow = \"workflows.other\"",
        1,
    ));
    let discovery = fixture.discover();
    assert_eq!(discovery["workflow"], "workflows.notes");
    assert_eq!(discovery["gates"][0]["reference"], "gates.report");
    assert_eq!(discovery["manual"]["available"], true);
}

#[cfg(unix)]
#[test]
fn discovery_never_launches_git_or_any_other_probe_command() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let bin = fixture.root().join("probe-bin");
    std::fs::create_dir(&bin).unwrap();
    let marker = fixture.root().join("probe-executed");
    let trap = bin.join("git");
    std::fs::write(
        &trap,
        format!(
            "#!/bin/sh\nprintf invoked > '{}'\nexit 1\n",
            marker.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&trap, std::fs::Permissions::from_mode(0o755)).unwrap();
    let output = fixture
        .command()
        .env("PATH", bin)
        .args(["--json", "gates", "--issue", &fixture.id])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["data"]["gates"][0]["availability"], "unprobed");
    assert!(!marker.exists());
}

#[cfg(unix)]
#[test]
fn named_admission_freezes_typed_inputs_and_separate_trusted_context_without_execution() {
    use sha2::{Digest, Sha256};
    let fixture = Fixture::new();
    let config = CONFIG
        .replace(
            "parameters = { report =",
            "parameters = { issue = { type = \"string\", required = false, description = \"Untrusted label\" }, attempts = { type = \"integer\", required = false, description = \"Attempts\", default = 2, min = 1, max = 4 }, report =",
        )
        .replace(
            "protocol = \"gate-v1\" }",
            "protocol = \"gate-v1\", context = { service = \"trusted-report-service\", report = \"configured-report\" } }",
        );
    fixture.executable_config(&config);
    fixture.routable_claim();
    let output = fixture
        .command()
        .env("TRK_NOW", "2026-12-01T00:00:00Z")
        .args([
            "--json",
            "wait",
            &fixture.id,
            "--gate",
            "report",
            "--param",
            "report=\"agent-report=a\"",
            "--param",
            "issue=\"forged-issue\"",
            "--every",
            "2m",
            "--reason",
            "Publish after the report is ready",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    let wait = &envelope["data"]["waiting"];
    assert_eq!(wait["kind"], "gated");
    assert_eq!(wait["gate"], "gates.report");
    assert_eq!(wait["inputs"]["report"], "agent-report=a");
    assert_eq!(wait["inputs"]["attempts"], 2);
    assert_eq!(wait["inputs"]["issue"], "forged-issue");
    assert_eq!(wait["context"]["issue"], fixture.id);
    assert_eq!(wait["context"]["service"], "trusted-report-service");
    assert_eq!(wait["context"]["report"], "configured-report");
    assert!(wait["context"].get("attempts").is_none());
    assert_eq!(wait["on_pass"], "wake");
    assert_eq!(wait["purpose"], "prerequisite");
    assert_eq!(wait["schedule"]["interval_seconds"], 120);
    assert_eq!(wait["schedule"]["next_check_at"], "2026-12-01T00:00:00Z");
    assert_eq!(wait["display"]["fields"][0]["key"], "ready");
    assert_eq!(wait["obligations"]["workspace"]["deliverable"], "notes");
    assert_eq!(
        wait["handler"]["argv"][0],
        std::fs::canonicalize(fixture.root().join(".trk/never-execute"))
            .unwrap()
            .to_str()
            .unwrap()
    );
    assert_eq!(
        wait["handler"]["pin"]["sha256"],
        format!(
            "sha256:{}",
            data_encoding::HEXLOWER
                .encode(&Sha256::digest(b"#!/bin/sh\ntouch admission-ran-handler\n"))
        )
    );
    assert!(!fixture.root().join("admission-ran-handler").exists());
    assert!(!fixture.root().join(".trk/admission-ran-handler").exists());
    assert_eq!(
        fixture.ok(&["show", &fixture.id])["waiting"]["wait_id"],
        wait["wait_id"]
    );
}

#[cfg(unix)]
#[test]
fn invalid_named_admissions_retain_the_claim_and_never_invoke_a_handler() {
    let fixture = Fixture::new();
    fixture.executable_config(CONFIG);
    fixture.routable_claim();
    let before = fixture.ok(&["show", &fixture.id])["claim"].clone();
    for (options, expected) in [
        (vec!["--gate", "report"], "required"),
        (vec!["--gate", "report", "--param", "report=3"], "string"),
        (
            vec!["--gate", "report", "--param", "report=unquoted"],
            "--param",
        ),
        (vec!["--gate", "report", "--param", "report"], "NAME=JSON"),
        (
            vec![
                "--gate",
                "report",
                "--param",
                "report=\"ok\"",
                "--param",
                "report=\"again\"",
            ],
            "duplicate",
        ),
        (
            vec![
                "--gate",
                "report",
                "--param",
                "report=\"ok\"",
                "--param",
                "repository=\"forged\"",
            ],
            "unknown",
        ),
        (
            vec![
                "--gate",
                "report",
                "--param",
                "report=\"ok\"",
                "--on-pass",
                "close",
            ],
            "requires",
        ),
        (vec!["--gate", "script"], "unknown"),
        (vec!["--gate", "missing"], "unknown"),
        (
            vec!["--gate", "report", "--param", "report=\"ok\"", "--force"],
            "--force",
        ),
        (
            vec![
                "--gate",
                "report",
                "--param",
                "report=\"ok\"",
                "--every",
                "1ms",
            ],
            "whole number",
        ),
    ] {
        let mut args = vec!["wait", &fixture.id, "--reason", "Pending report"];
        args.extend(options);
        let error = fixture.err(&args);
        assert!(
            error["message"].as_str().unwrap().contains(expected),
            "{args:?}: {error}"
        );
        let issue = fixture.ok(&["show", &fixture.id]);
        assert_eq!(issue["state"], "claimed");
        assert_eq!(issue["claim"], before);
    }
    let error = fixture.err(&[
        "wait",
        &fixture.id,
        "--gate",
        "report",
        "--param",
        "report=\"ok\"",
    ]);
    assert!(error["message"].as_str().unwrap().contains("reason"));
    assert_eq!(fixture.ok(&["show", &fixture.id])["claim"], before);
    assert!(!fixture.root().join("admission-ran-handler").exists());
    assert!(!fixture.root().join(".trk/admission-ran-handler").exists());
}

#[test]
fn removed_shell_options_and_manual_parameter_modes_are_rejected() {
    let fixture = Fixture::new();
    fixture.ok(&["claim", &fixture.id]);
    for options in [
        vec!["--gate", "report", "--condition", "exit 0"],
        vec!["--param", "report=\"ok\""],
        vec!["--condition", "exit 0", "--param", "report=\"ok\""],
        vec!["--script-file", "submission.sh"],
        vec!["--condition", "exit 0", "--script-file", "submission.sh"],
        vec![
            "--gate",
            "script",
            "--script-file",
            "a",
            "--script-file",
            "b",
        ],
    ] {
        let output = fixture
            .command()
            .args(["--json", "wait", &fixture.id, "--reason", "Pending"])
            .args(options)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(output.stdout, [] as [u8; 0]);
        assert_eq!(fixture.ok(&["show", &fixture.id])["state"], "claimed");
    }
}

#[cfg(unix)]
#[test]
fn deadline_admission_freezes_relative_time_and_rejects_polling_overrides() {
    let fixture = Fixture::new();
    let config = CONFIG.replace(
        "parameters = { report = { type = \"string\", required = true, description = \"Report identifier\", max_bytes = 64 } }",
        "parameters = { after = { type = \"duration\", required = false, description = \"Delay\", min = \"1ms\", max = \"1d\" }, at = { type = \"instant\", required = false, description = \"Deadline\" } }\nconstraints = { exactly_one = [[\"after\", \"at\"]] }\nschedule = { deadline_from = { after = \"after\", at = \"at\" }, first = \"deadline\", repeat = false }",
    );
    fixture.executable_config(&config);
    fixture.routable_claim();
    for params in [
        vec!["--param", "after=\"20m\"", "--every", "1m"],
        vec![
            "--param",
            "after=\"20m\"",
            "--param",
            "at=\"2026-12-01T00:20:00Z\"",
        ],
        vec![],
        vec!["--param", "after=\"0s\""],
        vec!["--param", "after=\"-1m\""],
        vec!["--param", "after=\"1month\""],
        vec!["--param", "after=\"9223372036854775807w\""],
        vec!["--param", "at=\"2026-12-01T00:00:00\""],
        vec!["--param", "at=\"2026-12-01T00:00:00-00:00\""],
        vec!["--param", "at=\"2026-12-01T00:00:60Z\""],
        vec!["--param", "at=\"2026-02-30T00:00:00Z\""],
        vec!["--param", "after=\"20m\"", "--on-pass", "close"],
    ] {
        let mut args = vec![
            "wait",
            &fixture.id,
            "--gate",
            "report",
            "--reason",
            "Resume after delay",
        ];
        args.extend(params);
        fixture.err(&args);
        assert_eq!(fixture.ok(&["show", &fixture.id])["state"], "claimed");
    }
    let output = fixture
        .command()
        .env("TRK_NOW", "2026-12-01T00:00:00Z")
        .args([
            "--json",
            "wait",
            &fixture.id,
            "--gate",
            "report",
            "--param",
            "after=\"20m\"",
            "--reason",
            "Resume after delay",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        envelope["data"]["waiting"]["schedule"]["deadline"],
        "2026-12-01T00:20:00Z"
    );
    assert_eq!(
        envelope["data"]["waiting"]["schedule"]["next_check_at"],
        "2026-12-01T00:20:00Z"
    );
    assert_eq!(
        fixture.ok(&["show", &fixture.id])["waiting"]["schedule"]["deadline"],
        "2026-12-01T00:20:00Z"
    );
}

#[cfg(unix)]
#[test]
fn disabled_or_uninspectable_handlers_do_not_fall_back_to_shell_conditions() {
    let fixture = Fixture::new();
    fixture.executable_config(CONFIG);
    fixture.routable_claim();
    fixture.config(&CONFIG.replace("gates = [\"gates.report\"]", "gates = [\"gates.script\"]"));
    fixture.err(&[
        "wait",
        &fixture.id,
        "--gate",
        "script",
        "--reason",
        "Pending",
    ]);
    fixture.config(CONFIG);
    std::fs::remove_file(fixture.root().join(".trk/never-execute")).unwrap();
    let error = fixture.err(&[
        "wait",
        &fixture.id,
        "--gate",
        "report",
        "--param",
        "report=\"ok\"",
        "--reason",
        "Pending",
    ]);
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("cannot resolve gate handler")
    );
    assert_eq!(fixture.ok(&["show", &fixture.id])["state"], "claimed");
}

#[cfg(unix)]
#[test]
fn oversized_trusted_context_is_rejected_before_releasing_the_claim() {
    let fixture = Fixture::new();
    let config = CONFIG.replace(
        "protocol = \"gate-v1\" }",
        &format!(
            "protocol = \"gate-v1\", context = {{ large = \"{}\" }} }}",
            "x".repeat(64 * 1024)
        ),
    );
    fixture.executable_config(&config);
    fixture.routable_claim();
    let error = fixture.err(&[
        "wait",
        &fixture.id,
        "--gate",
        "report",
        "--param",
        "report=\"ok\"",
        "--reason",
        "Pending report",
    ]);
    assert!(error["message"].as_str().unwrap().contains("64 KiB"));
    assert_eq!(fixture.ok(&["show", &fixture.id])["state"], "claimed");
}

#[cfg(unix)]
fn script_config() -> String {
    let config = CONFIG
        .replace(
            "gates = [\"gates.report\"]",
            "gates = [\"gates.report\", \"gates.script\"]",
        )
        .replace("parameters = { script =", "parameters = { payload =")
        .replace(
            "description = \"Submitted operation\", max_bytes = 64",
            "description = \"Submitted operation\", max_bytes = 16384",
        );
    format!(
        r#"{config}
[gate_execution."gates.script"]
enabled = true
workflows = ["workflows.notes"]
context = "readonly"
[gate_executors.readonly]
enabled = true
argv = ["./never-execute-adapter", "--fixed"]
policy_id = "readonly-v1"
image_digest = "sha256:{digest}"
target = "prod-read-model"
audience = "observation"
read_scopes = ["metrics:read"]
egress = "https://broker.example.test"
audit_identity = "operator-v1"
limits = {{ cpu_ms = 30000, memory_bytes = 67108864, scratch_bytes = 1048576, processes = 8, requests = 10 }}
isolation = {{ disposable = true, unprivileged = true, no_host_access = true, readonly_image = true, bounded_resources = true, broker_only_egress = true, readonly_broker = true, workload_identity = true, secret_free = true }}
"#,
        digest = "a".repeat(64),
    )
}

#[cfg(unix)]
fn script_fixture() -> Fixture {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    fixture.executable_config(&script_config());
    let adapter = fixture.root().join(".trk/never-execute-adapter");
    std::fs::write(&adapter, "#!/bin/sh\ntouch admission-ran-executor\n").unwrap();
    std::fs::set_permissions(adapter, std::fs::Permissions::from_mode(0o755)).unwrap();
    fixture.routable_claim();
    fixture
}

#[cfg(unix)]
#[test]
fn script_file_freezes_exact_limit_utf8_bytes_and_executor_without_running_either() {
    use sha2::{Digest, Sha256};
    let fixture = script_fixture();
    let path = fixture.root().join("submission.sh");
    let content = "é".repeat(8 * 1024);
    std::fs::write(&path, &content).unwrap();
    let args = [
        "wait",
        &fixture.id,
        "--gate",
        "script",
        "--script-file",
        path.to_str().unwrap(),
        "--reason",
        "Inspect the read model",
    ];
    let mut preview_args = args.to_vec();
    preview_args.push("--dry-run");
    let preview = fixture.ok(&preview_args);
    assert_eq!(preview["waiting"]["inputs"]["payload"]["content"], content);
    assert_eq!(fixture.ok(&["show", &fixture.id])["state"], "claimed");
    let accepted = fixture.ok(&args);
    let wait = &accepted["waiting"];
    assert_eq!(wait["inputs"]["payload"]["content"], content);
    assert_eq!(
        wait["inputs"]["payload"]["sha256"],
        data_encoding::HEXLOWER.encode(&Sha256::digest(content.as_bytes())),
    );
    assert_eq!(wait["handler"]["script_parameter"], "payload");
    assert_eq!(wait["handler"]["executor"]["argv"][1], "--fixed");
    assert_eq!(
        wait["handler"]["executor"]["argv"][0],
        std::fs::canonicalize(fixture.root().join(".trk/never-execute-adapter"))
            .unwrap()
            .to_str()
            .unwrap(),
    );
    assert_eq!(wait["handler"]["execution"], wait["context"]["execution"]);
    assert_eq!(wait["context"]["execution"]["context"], "readonly");
    assert_eq!(
        wait["context"]["execution"]["profile"]["policy_id"],
        "readonly-v1"
    );
    assert_eq!(wait["handler"]["recoverable"], true);
    assert_eq!(wait["schedule"]["timeout_ms"], 30000);
    std::fs::write(path, "replacement contents").unwrap();
    assert_eq!(
        fixture.ok(&["show", &fixture.id])["waiting"]["inputs"],
        wait["inputs"],
    );
    for marker in ["admission-ran-handler", "admission-ran-executor"] {
        assert!(!fixture.root().join(marker).exists());
        assert!(!fixture.root().join(".trk").join(marker).exists());
    }
}

#[cfg(unix)]
#[test]
fn admission_rejects_claim_replacement_and_revision_changes_during_input_read() {
    use rustix::fs::{Mode, OFlags, open};
    use std::io::Write;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    for change in ["claim", "revision", "missing-workflow"] {
        let fixture = script_fixture();
        let fifo = fixture.root().join("submission.fifo");
        assert!(
            Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let child = fixture
            .command()
            .args([
                "--json",
                "wait",
                &fixture.id,
                "--gate",
                "script",
                "--script-file",
                fifo.to_str().unwrap(),
                "--reason",
                "Observe report",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A writer connects only after discovery has finished and admission is
        // reading its input. Hold EOF until a competing lifecycle write commits.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut writer = loop {
            match open(
                &fifo,
                OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(writer) => break std::fs::File::from(writer),
                Err(rustix::io::Errno::NXIO) => {
                    assert!(Instant::now() < deadline, "admission never opened input");
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("open FIFO: {error}"),
            }
        };
        if change == "revision" {
            fixture.ok(&["edit", &fixture.id, "--type", "keep"]);
        } else {
            fixture.ok(&["release", &fixture.id]);
            fixture.executable_config(&script_config().replacen(
                "workflow = \"workflows.notes\"",
                "workflow = \"workflows.other\"",
                1,
            ));
            fixture.routable_claim();
            if change == "missing-workflow" {
                let mut store = trk_core::Store::open(
                    &fixture.root().join(".trk/trk.db"),
                    trk_core::StoreOpts::default(),
                )
                .unwrap();
                store
                    .write("human:gates@example.com", false, |c| {
                        let claim = c.active_claim(&fixture.id)?.unwrap();
                        c.event(
                            Some(&fixture.id),
                            "set",
                            serde_json::json!({
                                "claim": claim.id,
                                "launch_plan": {"workflow": {"reference": {"identity": "removed"}}}
                            }),
                        )?;
                        Ok(())
                    })
                    .unwrap();
            }
        }
        writer.write_all(b"inspect report").unwrap();
        drop(writer);
        let output = child.wait_with_output().unwrap();
        assert!(
            !output.status.success(),
            "stale admission succeeded: {}",
            String::from_utf8_lossy(&output.stdout),
        );
        let envelope: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
            panic!(
                "admission panicked: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        assert_eq!(envelope["error"]["code"], "invalid_state", "{envelope:#}");
        let issue = fixture.ok(&["show", &fixture.id]);
        assert_eq!(issue["state"], "claimed");
        assert!(issue["waiting"].is_null());
        assert!(!fixture.root().join(".trk/admission-ran-handler").exists());
        assert!(!fixture.root().join(".trk/admission-ran-executor").exists());
    }
}

#[cfg(unix)]
#[test]
fn historical_plan_matching_uses_claim_id_not_an_unrelated_latest_plan() {
    let fixture = Fixture::new();
    fixture.executable_config(CONFIG);
    let mut plan = fixture.ok(&["run", &fixture.id, "--print", "--full"]);
    let released = fixture
        .command()
        .env("TRK_ACTOR", plan["identity"]["actor"].as_str().unwrap())
        .env("TRK_RUN_ID", plan["run_id"].as_str().unwrap())
        .args(["--json", "release", &fixture.id])
        .output()
        .unwrap();
    assert!(released.status.success());
    fixture.routable_claim();
    plan.as_object_mut().unwrap().remove("run_id");
    plan["identity"].as_object_mut().unwrap().remove("run_id");
    let mut store = trk_core::Store::open(
        &fixture.root().join(".trk/trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    store
        .write("human:gates@example.com", false, |c| {
            let claim = c.active_claim(&fixture.id)?.unwrap();
            c.event(
                Some(&fixture.id),
                "set",
                serde_json::json!({
                    "claim": claim.id, "launch_plan": plan,
                }),
            )?;
            c.event(
                Some(&fixture.id),
                "set",
                serde_json::json!({
                    "claim": claim.id + 1,
                    "launch_plan": {"workflow": {"reference": {"identity": "removed"}}},
                }),
            )?;
            Ok(())
        })
        .unwrap();
    fixture.config(&format!(
        "{}\n[launcher.profiles.fixture]\nsend = [\"/usr/bin/true\"]\n",
        CONFIG.replacen(
            "workflow = \"workflows.notes\"",
            "workflow = \"workflows.other\"",
            1,
        )
    ));
    let accepted = fixture.ok(&[
        "wait",
        &fixture.id,
        "--gate",
        "report",
        "--param",
        "report=\"ready\"",
        "--reason",
        "Observe historical report",
    ]);
    assert_eq!(
        accepted["waiting"]["context"]["workflow"],
        "workflows.notes"
    );
    assert!(accepted["waiting"]["context"]["run_id"].is_null());
    assert_eq!(accepted["waiting"]["obligations"]["selected_plan"], plan);
}

#[cfg(unix)]
#[test]
fn invalid_script_submissions_keep_the_claim_and_never_probe_an_executor() {
    let fixture = script_fixture();
    let path = fixture.root().join("submission.sh");
    let before = fixture.ok(&["show", &fixture.id])["claim"].clone();
    for (bytes, expected) in [
        (vec![b'x'; 16 * 1024 + 1], "16 KiB"),
        (vec![0xff, 0xfe], "UTF-8"),
    ] {
        std::fs::write(&path, bytes).unwrap();
        let error = fixture.err(&[
            "wait",
            &fixture.id,
            "--gate",
            "script",
            "--script-file",
            path.to_str().unwrap(),
            "--reason",
            "Inspect",
        ]);
        assert!(
            error["message"].as_str().unwrap().contains(expected),
            "{error}"
        );
        assert_eq!(fixture.ok(&["show", &fixture.id])["claim"], before);
    }
    std::fs::write(&path, "exit 0\n").unwrap();
    for (options, expected) in [
        (vec![], "submission"),
        (vec!["--script-file", "missing.sh"], "--script-file"),
        (
            vec![
                "--script-file",
                path.to_str().unwrap(),
                "--param",
                "payload={}",
            ],
            "multiple",
        ),
        (
            vec![
                "--param",
                "payload={\"content\":\"exit 0\",\"sha256\":\"wrong\"}",
            ],
            "sha256",
        ),
        (
            vec!["--param", "payload={}", "--param", "payload={}"],
            "multiple",
        ),
    ] {
        let mut args = vec![
            "wait",
            &fixture.id,
            "--gate",
            "script",
            "--reason",
            "Inspect",
        ];
        args.extend(options);
        let error = fixture.err(&args);
        assert!(
            error["message"].as_str().unwrap().contains(expected),
            "{error}"
        );
        assert_eq!(fixture.ok(&["show", &fixture.id])["claim"], before);
    }
    let error = fixture.err(&[
        "wait",
        &fixture.id,
        "--gate",
        "report",
        "--script-file",
        path.to_str().unwrap(),
        "--param",
        "report=\"ready\"",
        "--reason",
        "Inspect",
    ]);
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("script parameter"),
        "{error}"
    );
    assert_eq!(fixture.ok(&["show", &fixture.id])["claim"], before);
    for marker in ["admission-ran-handler", "admission-ran-executor"] {
        assert!(!fixture.root().join(marker).exists());
        assert!(!fixture.root().join(".trk").join(marker).exists());
    }
}

#[cfg(unix)]
#[test]
fn script_param_is_immutable_and_project_timeout_can_lower_the_wall_limit() {
    use sha2::{Digest, Sha256};
    let fixture = script_fixture();
    fixture.executable_config(&format!("{}\n[queue]\ntimeout = \"2s\"\n", script_config()));
    let input = format!(
        "payload={}",
        serde_json::json!({
            "content": "exit 75\n",
            "sha256": data_encoding::HEXLOWER.encode(&Sha256::digest(b"exit 75\n")),
        }),
    );
    let accepted = fixture.ok(&[
        "wait",
        &fixture.id,
        "--gate",
        "script",
        "--param",
        &input,
        "--reason",
        "Inspect again when observations are ready",
    ]);
    assert_eq!(
        accepted["waiting"]["inputs"]["payload"]["content"],
        "exit 75\n"
    );
    assert_eq!(accepted["waiting"]["schedule"]["timeout_ms"], 2000);
    assert!(!fixture.root().join(".trk/admission-ran-executor").exists());
}

#[cfg(unix)]
#[test]
fn script_defaults_or_multiple_schema_slots_cannot_release_the_claim() {
    use sha2::{Digest, Sha256};
    let fixture = script_fixture();
    let path = fixture.root().join("submission.sh");
    std::fs::write(&path, "exit 0\n").unwrap();
    let before = fixture.ok(&["show", &fixture.id])["claim"].clone();
    let default = format!(
        "type = \"script\", default = {{ content = \"exit 0\", sha256 = \"{}\" }},",
        data_encoding::HEXLOWER.encode(&Sha256::digest(b"exit 0")),
    );
    for config in [
        script_config().replace("type = \"script\",", &default),
        script_config().replace(
            "parameters = { payload =",
            "parameters = { other = { type = \"script\", required = true, description = \"Second script\" }, payload =",
        ),
    ] {
        fixture.executable_config(&config);
        let output = fixture.command().args([
            "--json", "wait", &fixture.id, "--gate", "script",
            "--script-file", path.to_str().unwrap(), "--reason", "Inspect",
        ]).output().unwrap();
        assert!(!output.status.success());
        fixture.executable_config(&script_config());
        assert_eq!(fixture.ok(&["show", &fixture.id])["claim"], before);
    }
    assert!(!fixture.root().join(".trk/admission-ran-handler").exists());
    assert!(!fixture.root().join(".trk/admission-ran-executor").exists());
}

#[cfg(unix)]
#[test]
fn script_admission_requires_explicit_policy_and_pinnable_operator_profile() {
    let fixture = script_fixture();
    let path = fixture.root().join("submission.sh");
    std::fs::write(&path, "exit 0\n").unwrap();
    let before = fixture.ok(&["show", &fixture.id])["claim"].clone();
    let config = script_config();
    for denied in [
        config.split_once("[gate_execution.").unwrap().0.to_owned(),
        config.replacen("enabled = true", "enabled = false", 1),
        config.replace(
            "workflows = [\"workflows.notes\"]",
            "workflows = [\"workflows.other\"]",
        ),
        config.replace(
            "[gate_executors.readonly]\nenabled = true",
            "[gate_executors.readonly]\nenabled = false",
        ),
        config.replace("secret_free = true", "secret_free = false"),
        config.replace("./never-execute-adapter", "./not-provisioned"),
        config.replace("max_bytes = 16384", "max_bytes = 3"),
    ] {
        fixture.executable_config(&denied);
        let output = fixture
            .command()
            .args([
                "--json",
                "wait",
                &fixture.id,
                "--gate",
                "script",
                "--script-file",
                path.to_str().unwrap(),
                "--reason",
                "Inspect",
            ])
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "admitted with denied policy: {denied}"
        );
        fixture.executable_config(&config);
        assert_eq!(fixture.ok(&["show", &fixture.id])["state"], "claimed");
        assert_eq!(fixture.ok(&["show", &fixture.id])["claim"], before);
    }
    assert!(!fixture.root().join(".trk/admission-ran-handler").exists());
    assert!(!fixture.root().join(".trk/admission-ran-executor").exists());
}

#[cfg(unix)]
#[test]
fn manual_wait_round_trips_without_automatic_execution() {
    let fixture = Fixture::new();
    fixture.executable_config(CONFIG);
    fixture.routable_claim();
    fixture.ok(&["wait", &fixture.id, "--reason", "Choose the report source"]);
    let shown = fixture.ok(&["show", &fixture.id]);
    let identity = shown["waiting"]["wait_id"].as_str().unwrap();
    assert_eq!(shown["waiting"]["kind"], "manual");
    assert_eq!(shown["tags"], serde_json::json!([]));
    assert_eq!(shown["waiting"]["pending_work"], "Choose the report source");
    assert!(shown["gate_result"].is_null());
    for key in ["condition", "interval", "next_run_at", "result"] {
        assert!(shown["waiting"].get(key).is_none(), "{key}: {shown:#}");
    }
    assert_eq!(fixture.discover()["manual"]["available"], true);
    assert_eq!(
        fixture.ok(&["queue", "run", "--no-gc"])["results"],
        serde_json::json!([])
    );
    for args in [vec!["list"], vec!["queue", "list"], vec!["dashboard"]] {
        let data = fixture.ok(&args);
        let rows = if data.is_array() {
            &data
        } else {
            &data["issues"]
        };
        let issue = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == fixture.id)
            .unwrap();
        assert_eq!(issue["state"], "waiting");
        assert_eq!(issue["waiting"]["kind"], "manual");
        assert_eq!(issue["waiting"]["wait_id"], identity);
        assert!(issue["waiting"].get("result").is_none());
    }
    assert!(!fixture.root().join(".trk/admission-ran-handler").exists());
}
