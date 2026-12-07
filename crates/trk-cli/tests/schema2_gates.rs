//! Discovery is read-only, policy-bound, and shared with session briefings.
use std::path::Path;
use std::process::Command;

use serde_json::Value;

const CONFIG: &str = r#"
schema = 2
[issues]
prefix = "gate"
default_type = "change"
[skill]
path = ""
[types.change]
fields = []
[types.keep]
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
permissions = []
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
        fixture.ok(&["install", "--minimal", "--prefix", "gate"]);
        fixture.config(CONFIG);
        fixture.id = fixture.ok(&["create", "Inspect report"])["id"]
            .as_str()
            .unwrap()
            .to_owned();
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
            .env("TRK_DIR", self.root().join(".trk"))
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
    let plan = fixture.ok(&["run", &fixture.id, "--print"]);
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
    assert!(changed["gates"].as_array().unwrap().is_empty());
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
    assert!(removed["gates"].as_array().unwrap().is_empty());
}

#[test]
fn zero_gates_and_legacy_configuration_still_offer_manual_waiting() {
    let fixture = Fixture::new();
    fixture.config(&CONFIG.replace("gates = [\"gates.report\"]", "gates = []"));
    let discovery = fixture.discover();
    assert_eq!(discovery["manual"]["available"], true);
    assert!(discovery["gates"].as_array().unwrap().is_empty());
    fixture.config("[issues]\nprefix = 'gate'\ndefault_type = 'change'\n");
    let legacy = fixture.discover();
    assert_eq!(legacy["manual"]["available"], true);
    assert!(legacy["gates"].as_array().unwrap().is_empty());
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
    let config = CONFIG.replace(
        "[workflows.notes]\nworkspace = \"session_directory\"\ndeliverable = \"notes\"",
        "[workflows.notes]\nworkspace = \"issue_worktree\"\ndeliverable = \"branch\"",
    ) + r#"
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
    let worktree = fixture.root().join(".trk/worktrees").join(&fixture.id);
    git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        &fixture.id,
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
    let plan = fixture.ok(&["run", &fixture.id, "--print"]);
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
