use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};
use trk_agent::plan::{
    Availability, AvailabilityKind, CompileInput, Compiler, Difficulty, Overrides, RunPlan,
    SessionContext,
};
use trk_core::config_v2::catalog::Catalog;
use trk_core::config_v2::graph::ImportGraph;
use trk_core::config_v2::{Reasoning, ToolPolicy};

const CONFIG: &str = r#"
schema = 2
[issues]
default_type = "bug"
[types.bug]
fields = ["report", "criteria"]
guidance = ["prompts.type"]
[types.research]
fields = []
[routes.bug]
agent = "agents.worker"
workflow = "workflows.code"
[routes.research]
agent = "agents.worker"
workflow = "workflows.notes"
[agents.worker]
instructions = ["prompts.role"]
tools = { mode = "unrestricted" }
[agents.specialist]
instructions = ["prompts.specialist"]
tools = { mode = "unrestricted" }
[agents.restricted]
instructions = ["prompts.specialist"]
tools = { mode = "allow", tools = ["read"] }
[agents.worker.integrations.search]
transport = "stdio"
command = "/never-run-mcp"
args = ["$(touch /never-run-shell)"]
env = { TOKEN = 'private-"token\\value', FROM_ENV = "${env:SECRET}" }
[prompts.role]
source = "inline"
text = "ROLE {{ agent.name }}"
[prompts.specialist]
source = "inline"
text = "SPECIALIST"
[prompts.type]
source = "inline"
text = "TYPE {% if issue.content.kind == 'fields' %}{{ issue.content.answers.report }}{% else %}legacy{% endif %}"
[prompts.workspace]
source = "inline"
text = "WORKFLOW {{ workflow.deliverable }}"
[prompts.landing]
source = "inline"
text = "LAND {{ base }} {{ verify }}"
[workflows.code]
workspace = "issue_worktree"
deliverable = "branch"
guidance = ["prompts.workspace"]
[workflows.notes]
workspace = "session_directory"
deliverable = "notes"
[landings.local]
kind = "local_merge"
guidance = ["prompts.landing"]
[bindings.landing]
"workflows.code" = "landings.local"
[compute]
default = "compute.normal"
[compute.by_difficulty]
small = "compute.light"
[compute.profiles.normal]
harness = "harnesses.native"
model = "normal"
reasoning = "medium"
[compute.profiles.light]
extends = "compute.normal"
model = "light"
reasoning = "low"
[harnesses.native]
command = "/never-run-harness"
args_json = '''[{% for server in mcp_servers %}{% for key,value in server.env|items %}{{ value|tojson }}{% if not loop.last %},{% endif %}{% endfor %}{% endfor %}]'''
args = ["{model_args}", "{reasoning_args}", "--", "{{ briefing }}"]
model_args = ["--model", "{{ model }}"]
models = { normal = ["medium", "low"], light = ["low"] }
reasoning_args = { medium = ["--effort", "medium"], low = ["--effort", "low"] }
tool_policy = { unrestricted = [] }
integrations = ["stdio"]
briefing = "arg"
[harnesses.no_reasoning]
command = "/never-run-other"
model_args = ["--model", "{{ model }}"]
models = { normal = [] }
tool_policy = { unrestricted = [] }
integrations = ["stdio"]
[launcher]
use = ["probe"]
[launcher.profiles.probe]
available = ["sh", "-c", "touch /never-run-probe"]
start = ["sh", "-c", "touch /never-run-launch"]
[run]
verify = "$(touch /never-run-verify)"
"#;

fn issue(kind: &str) -> Value {
    json!({"id":"trk-test", "title":"Original title", "type":kind, "priority":"P0",
        "content":{"kind":"fields", "fields":["criteria", "report"], "origin":{"file":"old.toml"},
        "answers":{"report":"  {{ 7 * 7 }}\n{% include 'private' %}  ", "criteria":"Criterion"}}})
}

fn compile(
    config: &str,
    issue: &Value,
    overrides: Overrides,
    is_git: bool,
    difficulty: Option<Difficulty>,
) -> trk_core::error::Result<RunPlan> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, config).unwrap();
    let graph = ImportGraph::load(&path, &()).unwrap();
    let catalog = Catalog::resolve(None, &graph).map_err(|error| {
        trk_core::error::Error::new(trk_core::error::Code::ConfigInvalid, error.to_string())
    })?;
    let session_dir = dir.path().join("session-not-created");
    let worktree = dir.path().join("worktree-not-created");
    let env = BTreeMap::from([("TRK_DIR".into(), dir.path().to_string_lossy().into_owned())]);
    let mut issue = issue.clone();
    issue["difficulty"] = json!(difficulty);
    let result = Compiler::new(&catalog, None, &graph).compile(CompileInput {
        issue: &issue,
        epics: &[],
        note: None,
        overrides,
        session: SessionContext {
            project_root: dir.path(),
            checkout_root: Some(dir.path()),
            issue_worktree: Some(&worktree),
            session_dir: &session_dir,
            is_git,
            base: "main",
            actor: "agent:test",
            terminal: "test-session",
            trk_bin: Path::new("/usr/local/bin/trk"),
            trk_env: &env,
            gate_discovery: None,
        },
    });
    assert!(
        !session_dir.exists(),
        "compilation must not create session state"
    );
    assert!(
        !worktree.exists(),
        "compilation must not create a Git worktree"
    );
    result
}

#[test]
fn compiles_ordered_content_guidance_and_default_without_difficulty() {
    let plan = compile(CONFIG, &issue("bug"), Overrides::default(), true, None).unwrap();
    assert!(plan.difficulty.is_none());
    assert_eq!(plan.model.as_deref(), Some("normal"));
    assert_eq!(plan.reasoning, Some(Reasoning::Medium));
    assert_eq!(plan.execution.argv[0], "/never-run-harness");
    assert!(
        plan.execution
            .argv
            .windows(4)
            .any(|args| args == ["--model", "normal", "--effort", "medium"])
    );
    assert_eq!(plan.execution.argv.last(), Some(&plan.briefing));
    assert_eq!(plan.fragments.len(), 4);
    assert_eq!(plan.fragments[0].text, "ROLE worker");
    assert!(plan.fragments[1].text.starts_with("TYPE   {{ 7 * 7 }}"));
    assert_eq!(plan.fragments[2].text, "WORKFLOW branch");
    assert!(
        plan.fragments[3]
            .text
            .contains("$(touch /never-run-verify)")
    );
    assert!(plan.briefing.find("Criterion").unwrap() < plan.briefing.find("{{ 7 * 7 }}").unwrap());
    assert!(plan.issue.get("description").is_none());
    assert_eq!(
        plan.issue["content"]["answers"]["report"],
        issue("bug")["content"]["answers"]["report"]
    );
    assert_eq!(
        plan.provenance.compute_selection[0].field,
        ["compute", "default"]
    );
    assert_eq!(
        plan.agent.fields["tools"][0].field,
        ["agents", "worker", "tools"]
    );
    assert!(
        plan.availability
            .iter()
            .all(|candidate| matches!(candidate.availability, Availability::Unresolved))
    );
    assert!(plan.availability.iter().any(|candidate| matches!(
        candidate.kind,
        AvailabilityKind::Launcher
    ) && candidate.name == "probe"));
    assert_eq!(
        plan.execution.mcp_servers["mcpServers"]["search"]["env"]["FROM_ENV"],
        "${env:SECRET}"
    );
}

#[test]
fn role_override_keeps_type_workflow_and_landing_but_not_old_tools_or_mcp() {
    let plan = compile(
        CONFIG,
        &issue("bug"),
        Overrides {
            agent: Some("agents.specialist".into()),
            ..Overrides::default()
        },
        true,
        None,
    )
    .unwrap();
    assert_eq!(plan.fragments[0].text, "SPECIALIST");
    assert!(plan.fragments[1].text.starts_with("TYPE"));
    assert_eq!(plan.workflow.reference.identity.name, "code");
    assert_eq!(plan.landing.unwrap().reference.identity.name, "local");
    assert!(plan.integrations.is_empty());
    assert!(matches!(plan.tools, ToolPolicy::Unrestricted {}));
}

#[test]
fn final_overrides_cannot_erase_reasoning_or_broaden_tool_authority() {
    for overrides in [
        Overrides {
            agent: Some("agents.restricted".into()),
            ..Overrides::default()
        },
        Overrides {
            model: Some("unknown".into()),
            ..Overrides::default()
        },
        Overrides {
            model: Some("light".into()),
            ..Overrides::default()
        },
        Overrides {
            reasoning: Some(Reasoning::High),
            ..Overrides::default()
        },
        Overrides {
            harness: Some("harnesses.no_reasoning".into()),
            ..Overrides::default()
        },
    ] {
        let message = compile(CONFIG, &issue("bug"), overrides, true, None)
            .unwrap_err()
            .to_string();
        assert!(message.contains("final binding"), "{message}");
        assert!(message.contains("kind: Harness"), "{message}");
    }
    let plan = compile(
        CONFIG,
        &issue("bug"),
        Overrides {
            model: Some("light".into()),
            reasoning: Some(Reasoning::Low),
            ..Overrides::default()
        },
        true,
        None,
    )
    .unwrap();
    assert!(
        plan.execution
            .argv
            .windows(4)
            .any(|args| args == ["--model", "light", "--effort", "low"])
    );
}

#[test]
fn wrong_kind_override_references_are_diagnosed_at_the_selection() {
    for (overrides, selection) in [
        (
            Overrides {
                agent: Some("types.bug".into()),
                ..Overrides::default()
            },
            "--agent",
        ),
        (
            Overrides {
                harness: Some("agents.worker".into()),
                ..Overrides::default()
            },
            "--harness",
        ),
        (
            Overrides {
                compute: Some("harnesses.native".into()),
                ..Overrides::default()
            },
            "compute override",
        ),
    ] {
        let message = compile(CONFIG, &issue("bug"), overrides, true, None)
            .unwrap_err()
            .to_string();
        assert!(message.contains(selection), "{message}");
        assert!(message.contains("expected"), "{message}");
    }
}

#[test]
fn missing_compute_default_recommends_configuration_not_a_cli_flag() {
    let config = CONFIG.replace("default = \"compute.normal\"", "");
    let message = compile(&config, &issue("bug"), Overrides::default(), true, None)
        .unwrap_err()
        .to_string();
    assert!(message.contains("set [compute] default"), "{message}");
    assert!(!message.contains("--compute"), "{message}");
}

#[test]
fn branch_work_requires_git_and_notes_never_get_branch_landing() {
    let error = compile(CONFIG, &issue("bug"), Overrides::default(), false, None).unwrap_err();
    assert!(error.to_string().contains("branch delivery requires Git"));
    for is_git in [false, true] {
        let plan = compile(
            CONFIG,
            &issue("research"),
            Overrides::default(),
            is_git,
            None,
        )
        .unwrap();
        assert!(plan.landing.is_none());
        assert!(plan.landing_kind.is_none());
        assert!(plan.workspace.worktree.is_none());
        assert!(!plan.instructions.contains("LAND"));
    }
    let incompatible = CONFIG.replace(
        "workspace = \"issue_worktree\"",
        "workspace = \"project_root\"",
    );
    assert!(
        compile(
            &incompatible,
            &issue("bug"),
            Overrides::default(),
            true,
            None
        )
        .unwrap_err()
        .to_string()
        .contains("branch")
    );
    let incompatible = CONFIG.replace("deliverable = \"branch\"", "deliverable = \"notes\"");
    assert!(
        compile(
            &incompatible,
            &issue("bug"),
            Overrides::default(),
            true,
            None
        )
        .unwrap_err()
        .to_string()
        .contains("branch landing")
    );
}

#[test]
fn difficulty_and_explicit_compute_are_independent_of_priority() {
    let plan = compile(
        CONFIG,
        &issue("bug"),
        Overrides::default(),
        true,
        Some(Difficulty::Small),
    )
    .unwrap();
    assert_eq!(plan.model.as_deref(), Some("light"));
    assert_eq!(plan.reasoning, Some(Reasoning::Low));
    let plan = compile(
        CONFIG,
        &issue("bug"),
        Overrides {
            compute: Some("compute.normal".into()),
            ..Overrides::default()
        },
        true,
        Some(Difficulty::Small),
    )
    .unwrap();
    assert_eq!(plan.model.as_deref(), Some("normal"));
    assert!(matches!(plan.difficulty, Some(Difficulty::Small)));
}

#[test]
fn legacy_content_remains_verbatim_without_named_answer_fabrication() {
    let text = "  Legacy\n{{ untouched }}\n";
    let issue = json!({"id":"trk-old", "title":"Old", "type":"bug", "description":"must not win", "content":{"kind":"legacy_description", "text":text}});
    let plan = compile(CONFIG, &issue, Overrides::default(), true, None).unwrap();
    assert!(plan.briefing.contains(text));
    assert_eq!(plan.issue["description"], text);
    assert!(plan.issue["content"].get("answers").is_none());
    assert_eq!(plan.fragments[1].text, "TYPE legacy");
}

#[test]
fn inspection_retains_origins_but_never_integration_secrets() {
    let plan = compile(CONFIG, &issue("bug"), Overrides::default(), true, None).unwrap();
    let raw = plan.execution.mcp_servers["mcpServers"]["search"]["env"]["TOKEN"]
        .as_str()
        .unwrap();
    assert!(plan.execution.argv.iter().any(|arg| arg == raw));
    let inspection = serde_json::to_value(&plan).unwrap();
    let encoded = serde_json::to_string(&inspection).unwrap();
    assert!(!encoded.contains("private-"));
    assert!(!encoded.contains("${env:SECRET}"));
    assert!(
        inspection["execution"]["argv"]
            .as_array()
            .unwrap()
            .iter()
            .any(|arg| arg == "[redacted]")
    );
    assert_eq!(
        inspection["agent"]["fields"]["integrations"][0]["field"],
        json!(["agents", "worker", "integrations"])
    );
    assert_eq!(
        inspection["integrations"]["search"]["environment_keys"],
        json!(["FROM_ENV", "TOKEN"])
    );
}

#[test]
fn waiting_choices_project_generic_gate_contract_and_preserve_manual_path() {
    let config = CONFIG.replace(
        "[workflows.notes]\nworkspace",
        "[workflows.notes]\ngates = [\"gates.report\"]\nworkspace",
    ) + r#"
[gates.report]
description = "Observe a report without completing the issue"
parameters = { report = { type = "string", required = true, description = "Immutable report ID", max_bytes = 64 } }
handler = { kind = "executable", argv = ["./report-handler"], protocol = "gate-v1" }
purpose = "prerequisite"
permissions = ["report:read"]
display = { fields = [{ key = "ready", label = "Ready", type = "boolean" }], link_hosts = [] }
"#;
    let plan = compile(
        &config,
        &issue("research"),
        Overrides::default(),
        false,
        None,
    )
    .unwrap();
    assert!(plan.gates.manual.available);
    let gate = &plan.gates.gates[0];
    assert_eq!(gate.reference, "gates.report");
    assert_eq!(gate.availability, "unprobed");
    assert!(plan.briefing.contains("Immutable report ID"));
    assert!(plan.briefing.contains("Wake only"));
    assert!(plan.briefing.contains(&gate.example));
    assert!(plan.briefing.contains(&plan.gates.manual.example));
    assert_eq!(plan.execution.argv.last(), Some(&plan.briefing));
}

#[test]
fn no_eligible_gates_still_produces_a_reason_only_manual_choice() {
    let plan = compile(
        CONFIG,
        &issue("research"),
        Overrides::default(),
        false,
        None,
    )
    .unwrap();
    assert!(plan.gates.gates.is_empty());
    assert!(plan.gates.manual.available);
    assert!(plan.briefing.contains("trk wait trk-test --reason"));
    assert!(!plan.gates.manual.example.contains("--gate"));
}
