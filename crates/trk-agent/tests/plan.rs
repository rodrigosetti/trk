#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Value, json};
use trk_agent::plan::{
    Availability, AvailabilityKind, CompileInput, Compiler, Difficulty, Overrides, RunPlan,
    SessionContext,
};
use trk_core::config_v2::catalog::Catalog;
use trk_core::config_v2::graph::ImportGraph;
use trk_core::config_v2::{Reasoning, ToolPolicy};
use trk_core::context::{RepositoryWorkspace, RunPaths};

const CONFIG: &str = r#"
schema = 2
[issues]
default_type = "bug"
[types.bug]
fields = ["report", "criteria"]
guidance = ["prompts.type"]
[types.research]
repository = "optional"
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
    json!({"id":"00a7z", "title":"Original title", "type":kind, "priority":"P0",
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
    compile_with_epics(config, issue, overrides, is_git, difficulty, &[])
}

#[allow(
    clippy::unwrap_used,
    reason = "fixture setup must succeed before compiling a plan"
)]
fn compile_with_epics(
    config: &str,
    issue: &Value,
    overrides: Overrides,
    is_git: bool,
    difficulty: Option<Difficulty>,
    epics: &[trk_core::model::Epic],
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
    let home = dir.path().join("state");
    let checkout = dir.path().join("checkout");
    let env = BTreeMap::from([
        ("TRK_HOME".into(), home.to_string_lossy().into_owned()),
        ("TRK_ACTOR".into(), "invoking-actor".into()),
        ("TRK_RUN_ID".into(), "selected-run".into()),
        ("TRK_AUTHORITY_GENERATION".into(), "42".into()),
    ]);
    let mut issue = issue.clone();
    issue["difficulty"] = json!(difficulty);
    let result = Compiler::new(&catalog, None, &graph).compile(CompileInput {
        issue: &issue,
        epics,
        note: None,
        overrides,
        session: SessionContext {
            paths: &RunPaths {
                project_root: dir.path().join("project"),
                session_dir: session_dir.clone(),
                configuration: Some(if is_git {
                    checkout.join(".trk/config.toml")
                } else {
                    dir.path().join("user/config.toml")
                }),
                repository: is_git.then(|| RepositoryWorkspace {
                    primary: &checkout,
                    worktree: worktree.clone(),
                    cwd: worktree.join("service"),
                }),
            },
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
    let root = Path::new(&plan.execution.env["TRK_HOME"]).parent().unwrap();
    assert_eq!(
        plan.workspace.worktree,
        Some(root.join("worktree-not-created"))
    );
    assert_eq!(
        plan.workspace.cwd,
        root.join("worktree-not-created/service")
    );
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
fn landing_kind_is_opaque_and_only_declared_authentication_is_reported() {
    for (kind, setup, mode, auth) in [
        ("github_pr", "", "github_pr", None),
        (
            "artifact",
            "setup = {mode = 'release', authentication = 'store'}",
            "release",
            Some("store"),
        ),
    ] {
        let config = CONFIG
            .replace(
                "kind = \"local_merge\"",
                &format!("kind = '{kind}'\n{setup}"),
            )
            .replace(
                "LAND {{ base }} {{ verify }}",
                "LAND {{ landing }} {{ config.run.landing }}",
            );
        let plan = compile(&config, &issue("bug"), Overrides::default(), true, None).unwrap();
        assert_eq!(plan.fragments[3].text, format!("LAND {kind} {mode}"));
        assert_eq!(
            plan.availability
                .iter()
                .find(|item| matches!(item.kind, AvailabilityKind::LandingAuthentication))
                .map(|item| item.name.as_str()),
            auth
        );
    }
}

#[test]
fn managed_identity_wins_before_rendering_harness_and_stdio_helper_settings() {
    let config = CONFIG
        .replace(
            "command = \"/never-run-harness\"",
            r#"command = "/never-run-harness"
env = { TRK_HOME = "wrong", TRK_ACTOR = "wrong", TRK_RUN_ID = "wrong", TRK_AUTHORITY_GENERATION = "99", SEEN = "{{ trk_env.TRK_ACTOR }}:{{ trk_env.TRK_RUN_ID }}" }"#,
        )
        .replace(
            "env = { TOKEN",
            "env = { TRK_HOME = 'wrong', TRK_ACTOR = 'wrong', TRK_RUN_ID = 'wrong', TRK_AUTHORITY_GENERATION = '99', TOKEN",
        );
    let plan = compile(
        &config,
        &issue("research"),
        Overrides::default(),
        false,
        None,
    )
    .unwrap();
    let env = &plan.execution.env;
    assert!(Path::new(&env["TRK_HOME"]).is_absolute());
    assert_eq!(env["TRK_ACTOR"], "agent:test");
    assert_eq!(env["TRK_RUN_ID"], "selected-run");
    assert_eq!(env["SEEN"], "agent:test:selected-run");
    assert!(!env.contains_key("TRK_AUTHORITY_GENERATION"));
    let helper = &plan.execution.mcp_servers["mcpServers"]["search"]["env"];
    for key in ["TRK_HOME", "TRK_ACTOR", "TRK_RUN_ID"] {
        assert_eq!(helper[key], env[key]);
        assert!(plan.execution.argv.contains(&env[key]));
    }
    assert!(helper.get("TRK_AUTHORITY_GENERATION").is_none());
    assert_eq!(helper["FROM_ENV"], "${env:SECRET}");
    let execution = plan.inspection()["execution"].to_string();
    assert!(!execution.contains("selected-run"));
    assert!(!execution.contains("agent:test"));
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
    assert!(error.to_string().contains("requires a repository"));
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
fn templates_can_guard_checkout_facts_even_with_a_configured_base() {
    let config = CONFIG.replace(
        "ROLE {{ agent.name }}",
        "{% if issue.repository %}{{ issue.repository.primary_root }}:{{ base }}{% elif issue.repository is none and project.root is none and project.name is none and base is none and config.run.base is none and worktree is none and verify is none and config.run.verify is none and config.run.worktrees is none %}scratch:{{ cwd }}{% endif %}",
    );
    for checkout in [false, true] {
        let plan = compile(
            &config,
            &issue("research"),
            Overrides::default(),
            checkout,
            None,
        )
        .unwrap();
        if checkout {
            assert!(plan.instructions.ends_with("checkout:main"));
        } else {
            assert_eq!(
                plan.instructions,
                format!("scratch:{}", plan.workspace.cwd.display())
            );
            assert_eq!(plan.inspection()["base"], Value::Null);
        }
    }
}

#[test]
fn stored_association_cannot_be_replaced_by_a_preview_checkout() {
    let mut research = issue("research");
    research["repository"] = Value::Null;
    let scratch = compile(CONFIG, &research, Overrides::default(), false, None).unwrap();
    assert_eq!(scratch.issue.get("repository"), Some(&Value::Null));
    assert!(compile(CONFIG, &research, Overrides::default(), true, None).is_err());

    research["repository"] = json!({"id": "selected", "primary_root": "/stored/checkout"});
    for checkout in [false, true] {
        let error = compile(CONFIG, &research, Overrides::default(), checkout, None).unwrap_err();
        assert!(error.to_string().contains("selected checkout"));
    }
}

#[test]
fn dual_context_workspaces_use_primary_or_scratch_without_implicit_landing() {
    for workspace in ["repository_or_session", "tracker_configuration"] {
        let config = CONFIG.replace("session_directory", workspace);
        for checkout in [false, true] {
            let plan = compile(
                &config,
                &issue("research"),
                Overrides::default(),
                checkout,
                None,
            )
            .unwrap();
            let cwd = &plan.workspace.cwd;
            assert!(cwd.ends_with(if checkout {
                "checkout"
            } else {
                "session-not-created"
            }));
            assert!(plan.workspace.worktree.is_none() && plan.landing.is_none());
            assert_eq!(plan.inspection()["repository"], "optional");
            if workspace == "tracker_configuration" {
                let target = plan.workspace.configuration.unwrap();
                assert!(target.ends_with(if checkout {
                    "checkout/.trk/config.toml"
                } else {
                    "user/config.toml"
                }));
                assert!(plan.briefing.contains(target.to_str().unwrap()));
            } else {
                assert!(plan.workspace.configuration.is_none());
            }
        }
    }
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
    assert!(plan.briefing.contains("trk wait 00a7z --reason"));
    assert!(!plan.gates.manual.example.contains("--gate"));
}

fn epic(name: &str, description: String) -> trk_core::model::Epic {
    trk_core::model::Epic {
        name: name.into(),
        description,
        created_by: "agent:test".into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        archived_at: None,
        issue_count: 0,
    }
}

#[test]
fn recent_handoff_bounds_unicode_preserves_order_and_full_custom_context() {
    let mut input = issue("bug");
    input["epic"] = json!("assigned");
    let long = format!("{}END", "界🙂".repeat(1000));
    input["notes"] = json!([
        {"actor":"old", "at":"same", "body":"omitted first"},
        {"actor":"old", "at":"same", "body":"omitted second"},
        {"actor":"a", "at":"same", "body":"handoff three"},
        {"actor":"b", "at":"same", "body":"handoff four"},
        {"actor":"c", "at":"same", "body":long}
    ]);
    let epics = vec![
        epic("unrelated", "Not relevant".into()),
        epic("assigned", "Our epic".into()),
    ];
    let plan =
        compile_with_epics(CONFIG, &input, Overrides::default(), true, None, &epics).unwrap();
    let text = &plan.briefing;
    assert!(text.contains("Latest 3 of 5 notes, oldest first; 2 older notes omitted"));
    assert!(!text.contains("omitted first"));
    assert!(!text.contains("omitted second"));
    assert!(text.find("handoff three").unwrap() < text.find("handoff four").unwrap());
    assert!(text.find("handoff four").unwrap() < text.find("界🙂").unwrap());
    // 2048 is inside the next three-byte character: retain 2047 valid bytes.
    assert!(text.contains(&format!(
        "{} [truncated: {} bytes omitted]",
        "界🙂".repeat(292) + "界",
        long.len() - 2047
    )));
    assert!(!text.contains("END"));
    assert!(text.contains("Omitted history has not been reviewed"));
    assert!(text.contains("trk show 00a7z --with notes --json"));
    assert!(text.contains("Our epic"));
    assert!(!text.contains("Not relevant"));
    assert_eq!(plan.issue["notes"], input["notes"]);

    let custom = CONFIG.replace(
        "ROLE {{ agent.name }}",
        "ROLE {{ issue.notes|tojson }} {{ epics|tojson }}",
    );
    let custom_plan =
        compile_with_epics(&custom, &input, Overrides::default(), true, None, &epics).unwrap();
    let rendered = &custom_plan.fragments[0].text;
    assert!(rendered.contains("omitted first"));
    assert!(rendered.contains(&long));
    assert!(rendered.contains("Not relevant"));
}

#[test]
fn empty_handoff_and_unassigned_epic_do_not_include_catalog_descriptions() {
    for notes in [Value::Null, json!([])] {
        let mut input = issue("bug");
        input["notes"] = notes;
        let plan = compile_with_epics(
            CONFIG,
            &input,
            Overrides::default(),
            true,
            None,
            &[epic("other", "SECRET DESCRIPTION".into())],
        )
        .unwrap();
        assert!(!plan.briefing.contains("Recent handoff"));
        assert!(!plan.briefing.contains("Epic:"));
        assert!(!plan.briefing.contains("SECRET DESCRIPTION"));
        assert!(plan.briefing.contains("1 other active epics omitted"));
    }
}

#[test]
fn model_bound_history_bytes_remain_bounded_as_history_grows() {
    // Reconstruct the former history assembly for a comparable full-briefing byte
    // baseline; all issue/instruction/gate text is identical in both measurements.
    let mut sizes = Vec::new();
    for scale in [10, 1000] {
        let mut input = issue("bug");
        input["epic"] = json!("assigned");
        let mut epics = vec![epic("assigned", "a".repeat(4096))];
        epics.extend((0..scale).map(|i| epic(&format!("unrelated-{i}"), "x".repeat(1024))));
        let mut notes: Vec<Value> = (0..scale).map(|i| json!({"actor":"agent:test", "at":"same", "body":format!("note-{i}: {}", "y".repeat(512))})).collect();
        notes.push(json!({"actor":"agent:test", "at":"same", "body":"界🙂".repeat(scale * 100)}));
        input["notes"] = json!(notes);
        let plan =
            compile_with_epics(CONFIG, &input, Overrides::default(), true, None, &epics).unwrap();
        assert_eq!(plan.execution.argv.last(), Some(&plan.briefing));
        assert_eq!(plan.issue["notes"], input["notes"]);
        assert!(plan.briefing.contains("3072 bytes omitted"));
        let begin = plan.briefing.find("\nEpic:").unwrap();
        let end = plan.briefing.find("\n## Instructions").unwrap();
        let mut old_history = String::from("\nEpic: `assigned`\n\n## Active epics\n\n");
        for epic in &epics {
            writeln!(old_history, "- {}: {}", epic.name, epic.description).unwrap();
        }
        old_history.push_str("\n## Notes\n");
        for note in input["notes"].as_array().unwrap() {
            writeln!(
                old_history,
                "\n{} ({}):\n{}",
                note["actor"].as_str().unwrap(),
                note["at"].as_str().unwrap(),
                note["body"].as_str().unwrap()
            )
            .unwrap();
        }
        let before = plan.briefing.len() - (end - begin) + old_history.len();
        let after = plan.briefing.len();
        eprintln!(
            "history scale={scale}: baseline_briefing_bytes={before}, bounded_briefing_bytes={after}"
        );
        assert!(after < 7000, "{after}");
        sizes.push(after);
    }
    // Only decimal counters and the selected note numbers grow.
    assert!(sizes[1].abs_diff(sizes[0]) < 100, "{sizes:?}");
}
