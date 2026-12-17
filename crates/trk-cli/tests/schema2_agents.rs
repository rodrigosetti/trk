//! Schema-2 diagnostics compile plans without preparing or probing a launch.
#![allow(
    clippy::panic,
    clippy::unwrap_used,
    reason = "Integration fixture setup and assertions fail the test on unexpected input or I/O"
)]

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

const CONFIG: &str = r#"
schema = 2
[imports]
roles = "./roles.toml"
[issues]
default_type = "change"
[types.change]
repository = "optional"
fields = ["criteria"]
guidance = ["prompts.type"]
[types.bug]
repository = "optional"
fields = []
guidance = ["prompts.bug"]
[types.archived]
fields = ["inactive"]
[exports.types]
archived = "types.archived"
[routes.change]
agent = "agents.worker"
workflow = "workflows.notes"
[routes.bug]
agent = "agents.worker"
workflow = "workflows.notes"
[agents.worker]
instructions = ["prompts.role"]
tools = { mode = "unrestricted" }
[agents.worker.integrations.search]
transport = "stdio"
command = "sh"
args = ["-c", "touch MARKER"]
env = { TOKEN = "diagnostic-secret-value" }
[prompts.role]
source = "inline"
text = "ROLE {{ agent.name }}"
[prompts.type]
source = "inline"
text = "TYPE {{ type.name }}: {{ issue.content.answers.criteria }}"
[prompts.bug]
source = "inline"
text = "BUG GUIDANCE {{ type.name }}"
[workflows.notes]
workspace = "session_directory"
deliverable = "notes"
[compute]
default = "compute.normal"
[compute.by_difficulty]
small = "compute.light"
standard = "compute.normal"
hard = "compute.deep"
[compute.profiles.normal]
harness = "harnesses.marker"
model = "normal"
reasoning = "medium"
[compute.profiles.light]
extends = "compute.normal"
model = "light"
reasoning = "low"
[compute.profiles.deep]
extends = "compute.normal"
model = "deep"
reasoning = "high"
[harnesses.marker]
command = "sh"
args = ["-c", "touch MARKER", "--token", "diagnostic-secret-value", "{model_args}", "{reasoning_args}"]
env = { TOKEN = "diagnostic-secret-value" }
model_args = ["--model", "{{ model }}"]
reasoning_args = { low = ["--effort", "low"], medium = ["--effort", "medium"], high = ["--effort", "high"] }
models = { normal = ["medium"], light = ["low"], deep = ["high"] }
tool_policy = { unrestricted = [] }
integrations = ["stdio"]
briefing = "arg"
[launcher]
use = ["marker"]
[launcher.profiles.marker]
available = ["sh", "-c", "touch MARKER"]
start = ["sh", "-c", "touch MARKER"]
[run]
verify = "touch MARKER"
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
        std::fs::write(
            fixture.root().join(".trk/roles.toml"),
            r#"
schema = 2
[exports.agents]
alt = "agents.alternate"
[agents.alternate]
instructions = ["prompts.alt"]
tools = { mode = "unrestricted" }
[prompts.alt]
source = "inline"
text = "ALTERNATE {{ agent.name }}"
"#,
        )
        .unwrap();
        fixture.config(CONFIG);
        fixture.ok(&[
            "create",
            "Real preview title",
            "--field",
            "criteria=Real body {{ 7 * 7 }}",
        ])["id"]
            .as_str()
            .unwrap()
            .clone_into(&mut fixture.id);
        fixture
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }
    fn marker(&self) -> PathBuf {
        self.root().join("executed-marker")
    }
    fn config(&self, text: &str) {
        std::fs::write(
            self.root().join(".trk/config.toml"),
            text.replace("MARKER", &self.marker().to_string_lossy()),
        )
        .unwrap();
    }
    fn command(&self) -> Command {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin("trk"));
        command
            .current_dir(self.root())
            .env("TRK_USER_DIR", self.root().join("user"))
            .env("HOME", self.root().join("home"))
            .env("TRK_ACTOR", "human:diagnostics@example.com")
            .env("TRK_NOW", "2026-11-20T10:00:00Z")
            .env_remove("TRK_DIR")
            .env("TRK_HOME", self.root().join(".trk"))
            .env_remove("TRK_FORMAT")
            .env_remove("TRK_RUN_ID")
            .env_remove("TRK_AUTHORITY_GENERATION");
        command
    }
    fn run(&self, args: &[&str]) -> (bool, Value) {
        let output = self.command().arg("--json").args(args).output().unwrap();
        let envelope: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "{args:?}: {error}: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output.status.success(), envelope)
    }
    fn ok(&self, args: &[&str]) -> Value {
        let (success, envelope) = self.run(args);
        assert!(success, "{args:?}: {envelope:#}");
        assert_eq!(envelope["ok"], true);
        envelope["data"].clone()
    }
}

#[test]
fn schema2_diagnostics_are_pure_redacted_and_use_only_active_types() {
    let fixture = Fixture::new();
    let database = fixture.root().join(".trk/trk.db");
    let before = std::fs::read(&database).unwrap();
    let checked = fixture.ok(&["agent", "check"]);
    let listed = fixture.ok(&["agent", "list"]);
    let preview = fixture.ok(&["agent", "preview", "agents.worker"]);
    let output = fixture
        .command()
        .args(["--format", "pretty", "agent", "list"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("plans per active issue type"), "{text}");
    assert_eq!(preview["issue_type"], "change");
    assert_eq!(preview["issue"]["content"]["kind"], "fields");
    assert!(
        preview["instructions"]
            .as_str()
            .unwrap()
            .contains("TYPE change: Sample answer")
    );
    let plans = listed.as_array().unwrap();
    assert_eq!(
        plans
            .iter()
            .map(|plan| plan["issue_type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["bug", "change"]
    );
    assert!(
        checked["resources"]["exports"]
            .as_array()
            .unwrap()
            .iter()
            .any(|export| export["name"] == "archived")
    );
    for plan in checked["plans"].as_array().unwrap() {
        assert_ne!(plan["issue_type"], "archived");
        if plan["issue_type"] == "bug" {
            assert!(
                plan["instructions"]
                    .as_str()
                    .unwrap()
                    .contains("BUG GUIDANCE bug")
            );
        }
        let (profile, reasoning, field) = match plan["difficulty"].as_str() {
            None => ("normal", "medium", json!(["compute", "default"])),
            Some("standard") => (
                "normal",
                "medium",
                json!(["compute", "by_difficulty", "standard"]),
            ),
            Some("small") => ("light", "low", json!(["compute", "by_difficulty", "small"])),
            Some("hard") => ("deep", "high", json!(["compute", "by_difficulty", "hard"])),
            difficulty => panic!("unexpected check difficulty: {difficulty:?}"),
        };
        assert_eq!(plan["issue"]["difficulty"], plan["difficulty"]);
        assert_eq!(plan["compute"]["reference"]["identity"]["name"], profile);
        assert_eq!(plan["model"], profile);
        assert_eq!(plan["reasoning"], reasoning);
        assert_eq!(plan["harness"]["reference"]["identity"]["name"], "marker");
        assert!(
            plan["provenance"]["compute_selection"]
                .as_array()
                .unwrap()
                .iter()
                .any(|origin| origin["field"] == field)
        );
        assert!(
            plan["execution"]["argv"]
                .as_array()
                .unwrap()
                .windows(2)
                .any(|args| args == [json!("--effort"), json!(reasoning)])
        );
        assert_eq!(plan["tools"]["mode"], "unrestricted");
        assert_eq!(plan["workflow"]["reference"]["identity"]["name"], "notes");
        assert!(
            plan["availability"]
                .as_array()
                .unwrap()
                .iter()
                .all(|candidate| candidate["availability"] == "unresolved")
        );
        assert_ne!(
            plan["agent"]["lineage"].as_array().unwrap().as_slice(),
            [] as [serde_json::Value; 0]
        );
        assert_ne!(
            plan["provenance"]["route"].as_array().unwrap().as_slice(),
            [] as [serde_json::Value; 0]
        );
        assert!(
            plan["execution"]["argv"]
                .as_array()
                .unwrap()
                .iter()
                .any(|arg| arg == "[redacted]")
        );
    }
    for issue_type in ["bug", "change"] {
        for difficulty in [
            Value::Null,
            json!("small"),
            json!("standard"),
            json!("hard"),
        ] {
            assert!(
                checked["plans"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(
                        |plan| plan["issue_type"] == issue_type && plan["difficulty"] == difficulty
                    ),
                "missing {issue_type} / {difficulty}"
            );
        }
    }
    for args in [
        vec!["agent", "check"],
        vec!["agent", "list"],
        vec!["agent", "preview", "agents.worker"],
    ] {
        let output = fixture
            .command()
            .args(["--format", "pretty"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains("availability unresolved"));
        assert!(text.contains("BUG GUIDANCE") || text.contains("TYPE change"));
        assert!(!text.contains("diagnostic-secret-value"));
    }
    assert!(
        !serde_json::to_string(&checked)
            .unwrap()
            .contains("diagnostic-secret-value")
    );
    assert!(!fixture.marker().exists());
    assert!(!fixture.root().join(".trk/sessions").exists());
    assert!(!fixture.root().join(".trk/worktrees").exists());
    assert_eq!(std::fs::read(database).unwrap(), before);
}

#[test]
fn schema2_preview_reads_real_issue_and_keeps_type_when_agent_is_overridden() {
    let fixture = Fixture::new();
    for (difficulty, model, reasoning) in [
        (None, "normal", "medium"),
        (Some("standard"), "normal", "medium"),
        (Some("small"), "light", "low"),
        (Some("hard"), "deep", "high"),
        (None, "normal", "medium"),
    ] {
        if let Some(difficulty) = difficulty {
            fixture.ok(&["edit", &fixture.id, "--difficulty", difficulty]);
        } else {
            fixture.ok(&["edit", &fixture.id, "--clear-difficulty"]);
        }
        let database = fixture.root().join(".trk/trk.db");
        let before = std::fs::read(&database).unwrap();
        let preview = fixture.ok(&[
            "agent",
            "preview",
            "roles.agents.alt",
            "--issue",
            &fixture.id,
        ]);
        assert_eq!(preview["issue"]["title"], "Real preview title");
        assert_eq!(
            preview["issue"]["content"]["answers"]["criteria"],
            "Real body {{ 7 * 7 }}"
        );
        assert_eq!(preview["issue_type"], "change");
        assert_eq!(preview["difficulty"], json!(difficulty));
        assert_eq!(preview["issue"]["difficulty"], json!(difficulty));
        assert_eq!(preview["compute"]["reference"]["identity"]["name"], model);
        assert_eq!(preview["model"], model);
        assert_eq!(preview["reasoning"], reasoning);
        assert_eq!(
            preview["agent"]["reference"]["identity"]["name"],
            "alternate"
        );
        assert_eq!(
            preview["provenance"]["overrides"]["agent"],
            "roles.agents.alt"
        );
        let field = match difficulty {
            Some(difficulty) => json!(["compute", "by_difficulty", difficulty]),
            None => json!(["compute", "default"]),
        };
        assert!(
            preview["provenance"]["compute_selection"]
                .as_array()
                .unwrap()
                .iter()
                .any(|origin| origin["field"] == field)
        );
        let instructions = preview["instructions"].as_str().unwrap();
        assert!(instructions.contains("ALTERNATE alternate"));
        assert!(instructions.contains("TYPE change: Real body {{ 7 * 7 }}"));
        assert!(!instructions.contains("ROLE worker"));
        assert_eq!(std::fs::read(database).unwrap(), before);
    }
    assert!(!fixture.marker().exists());
    assert!(!fixture.root().join(".trk/sessions").exists());
}

#[test]
fn schema2_check_validates_nondefault_active_guidance_and_unused_export_inheritance() {
    let fixture = Fixture::new();
    fixture.config(&CONFIG.replace("BUG GUIDANCE {{ type.name }}", "{{ missing.required }}"));
    let (success, output) = fixture.run(&["agent", "check"]);
    assert!(!success);
    assert_eq!(output["error"]["code"], "config_invalid");
    assert!(
        output["error"]["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|problem| problem["type"] == "bug")
    );
    fixture.config(&CONFIG.replace(
        "[types.archived]\nfields = [\"inactive\"]",
        "[types.archived]\nextends = \"types.archived\"",
    ));
    let (success, output) = fixture.run(&["agent", "check"]);
    assert!(!success);
    assert_eq!(output["error"]["code"], "config_invalid");
    assert!(output["error"]["problems"].to_string().contains("archived"));
    assert!(!fixture.marker().exists());
}

#[test]
fn schema2_check_rejects_a_difficulty_only_model_reasoning_mismatch_without_probes() {
    let fixture = Fixture::new();
    fixture.config(&CONFIG.replace("deep = [\"high\"]", "deep = [\"low\"]"));
    let database = fixture.root().join(".trk/trk.db");
    let before = std::fs::read(&database).unwrap();
    let (success, output) = fixture.run(&["agent", "check"]);
    assert!(!success);
    assert_eq!(output["error"]["code"], "config_invalid");
    let problems = output["error"]["problems"].as_array().unwrap();
    for issue_type in ["bug", "change"] {
        assert!(
            problems.iter().any(|problem| {
                problem["type"] == issue_type && problem["difficulty"] == "hard"
            }),
            "{output:#}"
        );
    }
    assert!(
        problems
            .iter()
            .all(|problem| problem["difficulty"] == "hard")
    );
    let plans = output["error"]["plans"].as_array().unwrap();
    for difficulty in [Value::Null, json!("standard"), json!("small")] {
        assert!(plans.iter().any(|plan| plan["difficulty"] == difficulty));
    }
    assert_eq!(std::fs::read(database).unwrap(), before);
    assert!(!fixture.marker().exists());
    assert!(!fixture.root().join(".trk/sessions").exists());
    assert!(!fixture.root().join(".trk/worktrees").exists());
}

#[test]
fn inactive_gate_exports_are_inspected_without_blocking_unrelated_runs() {
    let fixture = Fixture::new();
    let config = format!(
        r#"{CONFIG}
[exports.gates]
unused = "gates.unused"
[gates.unused]
description = "An inactive project condition"
purpose = "prerequisite"
permissions = []
parameters = {{}}
handler = {{ kind = "executable", argv = ["/bin/sh", "-c", "touch MARKER"], protocol = "gate-v1" }}
display = {{ fields = [], link_hosts = [] }}
"#
    );
    fixture.config(&config);
    let database = fixture.root().join(".trk/trk.db");
    let before = std::fs::read(&database).unwrap();
    let checked = fixture.ok(&["agent", "check"]);
    let gate = checked["resources"]["exports"]
        .as_array()
        .unwrap()
        .iter()
        .find(|export| export["kind"] == "gates" && export["name"] == "unused")
        .unwrap();
    assert_eq!(gate["reference"]["identity"]["name"], "unused");
    assert_eq!(
        gate["reference"]["origin"]["field"],
        json!(["exports", "gates", "unused"])
    );
    assert_eq!(
        gate["lineage"][0]["identity"],
        gate["reference"]["identity"]
    );
    assert_eq!(gate["lineage"][0]["origin"], gate["reference"]["origin"]);

    fixture.config(&format!(
        "{}\n[gates.other]\nextends = \"gates.unused\"\n",
        config.replace(
            "[gates.unused]",
            "[gates.unused]\nextends = \"gates.other\""
        )
    ));
    let (success, output) = fixture.run(&["agent", "check"]);
    assert!(!success);
    assert_eq!(output["error"]["code"], "config_invalid");
    let problem = output["error"]["problems"]
        .as_array()
        .unwrap()
        .iter()
        .find(|problem| {
            problem["message"]
                .as_str()
                .is_some_and(|message| message.contains("resource inheritance cycle"))
        })
        .unwrap();
    assert_eq!(
        problem["origin"]["field"],
        json!(["gates", "other", "extends"])
    );
    fixture.ok(&["agent", "list"]);
    fixture.ok(&["agent", "preview", "agents.worker", "--issue", &fixture.id]);
    let receipt = fixture.ok(&["run", &fixture.id, "--dry-run"]);
    assert_eq!(receipt["issue"], fixture.id);
    assert_eq!(receipt["agent"], "worker");
    assert_eq!(receipt["status"], "preview");
    assert!(receipt.get("provenance").is_none());
    assert!(receipt.get("instructions").is_none());
    assert_eq!(std::fs::read(database).unwrap(), before);
    assert!(!fixture.marker().exists());
    assert!(!fixture.root().join(".trk/sessions").exists());
    assert!(!fixture.root().join(".trk/worktrees").exists());
}
