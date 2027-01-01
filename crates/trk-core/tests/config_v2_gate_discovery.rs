use serde_json::json;
use std::fmt::Write as _;
use std::fs;
use tempfile::TempDir;
use trk_core::config_v2::{
    catalog::Catalog,
    gate_discovery::{GateWorkspace, discover},
    gates::GateOnPass,
    graph::{ImportGraph, ResourceKind},
};

const ROUTES: &str = r#"
[compute]
default = "compute.test"
[compute.profiles.test]
harness = "harnesses.test"
[harnesses.test]
command = "test"
tool_policy = { none = [] }
[types.task]
fields = []
[agents.reader]
tools = {mode = "none"}
[routes.task]
type = "types.task"
agent = "agents.reader"
workflow = "workflows.notes"
[workflows.notes]
workspace = "project_root"
deliverable = "notes"
gates = ["gates.report-ready"]
"#;

fn gate(name: &str, purpose: &str) -> String {
    format!(
        r#"
[gates.{name}]
description = "Wait for an approved immutable report"
purpose = "{purpose}"
permissions = []
parameters = {{ report = {{type = "string", required = true, max_bytes = 64, description = "Report ID"}} }}
handler = {{kind = "executable", argv = ["./bin/report-ready"], protocol = "gate-v1"}}
display = {{fields = [{{key = "ready", label = "Ready", type = "boolean"}}], link_hosts = []}}
"#
    )
}

#[allow(
    clippy::unwrap_used,
    reason = "Fixture setup failures must fail the test"
)]
fn fixture(text: &str) -> (TempDir, ImportGraph<'static>, Catalog) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::write(&path, format!("schema = 2\n{text}")).unwrap();
    let graph = ImportGraph::load(&path, &()).unwrap();
    let catalog = Catalog::resolve(None, &graph).unwrap();
    (dir, graph, catalog)
}

#[test]
fn unknown_project_gate_uses_declared_contract_without_execution() {
    let (_dir, _graph, catalog) = fixture(&format!(
        "{ROUTES}{}{}",
        gate("report-ready", "prerequisite"),
        gate("inactive", "prerequisite")
    ));
    let workflow = &catalog.types["task"].route.value.workflow;
    let discovery = discover(
        &catalog,
        "demo-1",
        workflow,
        None,
        &GateWorkspace::default(),
    )
    .unwrap();
    assert!(discovery.manual.available);
    assert_eq!(discovery.gates[0].reference, "gates.report-ready");
    assert_eq!(discovery.gates[0].availability, "unprobed");
    assert!(discovery.gates[0].requirements.locks_defaulted);
    assert!(discovery.gates[0].requirements.needs("global"));
    assert!(discovery.select("inactive").is_err());
    assert!(discovery.select("gates.inactive").is_err());
    assert!(
        discovery
            .validate_inputs(&catalog, "report-ready", [], Some(GateOnPass::Close))
            .is_err()
    );
    assert!(
        discovery
            .validate_inputs(&catalog, "report-ready", [], None)
            .is_err()
    );
    assert!(
        discovery
            .validate_inputs(
                &catalog,
                "report-ready",
                [("unknown".into(), json!("x"))],
                None
            )
            .is_err()
    );
    assert!(
        discovery
            .validate_inputs(
                &catalog,
                "report-ready",
                [("report".into(), json!(42))],
                None
            )
            .is_err()
    );
    let input = "$(touch /not-executed)";
    let validated = discovery
        .validate_inputs(
            &catalog,
            "report-ready",
            [("report".into(), json!(input))],
            None,
        )
        .unwrap();
    assert_eq!(validated["report"], input);
    assert!(discovery.briefing().contains("--on-pass wake"));
    assert!(discovery.details().contains("Origin:"));
    assert!(discovery.details().contains("\"max_bytes\":64"));
}

#[test]
fn gate_locks_require_trusted_bindings_and_declared_pool_capacity() {
    let text = format!(
        "{ROUTES}{}\nlocks = ['base', 'worktree', 'resource:db']\npool = 'deploy'\n",
        gate("report-ready", "prerequisite")
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let graph = ImportGraph::from_text(&path, &format!("schema = 2\n{text}"), &()).unwrap();
    let error = Catalog::resolve(None, &graph).unwrap_err().to_string();
    assert!(
        error.contains("gates.report-ready.pool")
            && error.contains("deploy")
            && error.contains("[queue.pools]"),
        "{error}"
    );

    let (_dir, _graph, catalog) = fixture(&format!("{text}[queue.pools]\ndeploy = 3"));
    let workflow = &catalog.types["task"].route.value.workflow;
    let discover_in = |ws| discover(&catalog, "demo", workflow, None, &ws).unwrap();
    let mut ws = GateWorkspace {
        repository: Some("/repo/.git".into()),
        ..Default::default()
    };
    for missing in ["base", "worktree"] {
        let gates = discover_in(ws.clone());
        let error = gates.select("report-ready").unwrap_err().to_string();
        assert!(
            error.contains("gates.report-ready.locks") && error.contains(missing),
            "{error}"
        );
        ws.base = Some("main".into());
    }
    ws.issue_worktree = true;
    let discovery = discover_in(ws);
    assert_eq!(
        discovery.select("report-ready").unwrap().pool_capacity,
        Some(3)
    );
    assert!(discovery.details().contains("resource:db"));
    assert!(discovery.briefing().contains("deploy (limit 3)"));
}

#[test]
fn no_gate_workflow_preserves_manual_path() {
    let text = ROUTES.replace("gates = [\"gates.report-ready\"]", "gates = []");
    let (_dir, _graph, catalog) = fixture(&text);
    let discovery = discover(
        &catalog,
        "demo-2",
        &catalog.types["task"].route.value.workflow,
        None,
        &GateWorkspace::default(),
    )
    .unwrap();
    assert!(discovery.gates.is_empty());
    assert!(discovery.manual.available);
    assert!(discovery.manual.example.contains("--reason"));
    assert!(discovery.briefing().contains(&discovery.manual.example));
    assert!(!discovery.briefing().contains("Parameters:"));
    assert!(!discovery.briefing().contains("Constraints:"));
}

#[test]
fn imported_export_is_not_activated_and_private_transitive_paths_are_not_exposed() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("gates.toml"),
        format!(
            "schema = 2\n[exports.gates]\nreport = 'gates.report-ready'\n{}",
            gate("report-ready", "prerequisite")
        ),
    )
    .unwrap();
    fs::write(dir.path().join("wrapper.toml"), "schema = 2\n[imports]\nprivate = 'gates.toml'\n[exports.gates]\nreport = 'private.gates.report'\n").unwrap();
    let path = dir.path().join("config.toml");
    let text = ROUTES.replace("gates = [\"gates.report-ready\"]", "gates = []");
    fs::write(
        &path,
        format!("schema = 2\n[imports]\nteam = 'wrapper.toml'\n{text}"),
    )
    .unwrap();
    let graph = ImportGraph::load(&path, &()).unwrap();
    let catalog = Catalog::resolve(None, &graph).unwrap();
    let discovery = discover(
        &catalog,
        "demo-3",
        &catalog.types["task"].route.value.workflow,
        None,
        &GateWorkspace::default(),
    )
    .unwrap();
    assert!(discovery.select("team.gates.report").is_err());
    assert!(
        !catalog
            .gate_references
            .contains_key("team.private.gates.report")
    );
    assert!(catalog.resources.gates.is_empty());
}

#[test]
fn duplicate_short_names_are_ambiguous_but_qualified_inputs_are_validated() {
    let dir = tempfile::tempdir().unwrap();
    for alias in ["a", "b"] {
        fs::write(
            dir.path().join(format!("{alias}.toml")),
            format!(
                "schema = 2\n[exports.gates]\nready = 'gates.report-ready'\n{}",
                gate("report-ready", "prerequisite")
            ),
        )
        .unwrap();
    }
    let path = dir.path().join("config.toml");
    let text = ROUTES.replace(
        "gates = [\"gates.report-ready\"]",
        "gates = [\"a.gates.ready\", \"b.gates.ready\"]",
    );
    fs::write(
        &path,
        format!("schema = 2\n[imports]\na = 'a.toml'\nb = 'b.toml'\n{text}"),
    )
    .unwrap();
    let graph = ImportGraph::load(&path, &()).unwrap();
    let catalog = Catalog::resolve(None, &graph).unwrap();
    let discovery = discover(
        &catalog,
        "demo-4",
        &catalog.types["task"].route.value.workflow,
        None,
        &GateWorkspace::default(),
    )
    .unwrap();
    assert!(
        discovery
            .select("ready")
            .unwrap_err()
            .message
            .contains("ambiguous")
    );
    assert!(
        discovery
            .validate_inputs(
                &catalog,
                "a.gates.ready",
                [("report".into(), json!("rpt-42"))],
                None
            )
            .is_ok()
    );
}

#[test]
fn unsafe_optional_completion_is_rejected_at_configuration_resolution() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        format!("schema = 2\n{ROUTES}{}", gate("report-ready", "completion")),
    )
    .unwrap();
    let graph = ImportGraph::load(&path, &()).unwrap();
    assert!(
        Catalog::resolve(None, &graph)
            .unwrap_err()
            .message
            .contains("completion")
    );
}

#[test]
fn selected_policy_disappearance_preserves_manual_and_never_selects_another_route() {
    let (_dir, graph, catalog) = fixture(&format!(
        "{ROUTES}{}\n[workflows.other]\nworkspace = 'project_root'\ndeliverable = 'notes'",
        gate("report-ready", "prerequisite")
    ));
    let other = graph
        .resolve(&graph.root, ResourceKind::Workflow, "workflows.other", &[])
        .unwrap();
    let discovery = discover(&catalog, "demo-5", &other, None, &GateWorkspace::default()).unwrap();
    assert!(
        discovery
            .briefing()
            .contains(discovery.disabled_reason.as_deref().unwrap())
    );
    assert!(discovery.gates.is_empty());
    assert!(discovery.manual.available);
    assert!(
        discovery
            .disabled_reason
            .unwrap()
            .contains("no longer present")
    );
}

#[test]
fn bindings_contribute_only_their_selected_completion_gate() {
    for kind in ["local_merge", "github_pr", "artifact-delivery"] {
        let text = ROUTES
            .replace(
                "workspace = \"project_root\"",
                "workspace = \"issue_worktree\"",
            )
            .replace("deliverable = \"notes\"", "deliverable = \"branch\"");
        let landing_gate = gate("land", "completion")
            .replace("permissions = []", "permissions = [\"branch:publish\"]");
        let text = format!(
            "{text}{}{landing_gate}\n[gates.land.receipt]\nbindings = ['wait_id', 'revision', 'repository', 'base', 'head', 'operation_id']\nevidence = {{ published = 'string' }}\nattestations = ['branch:publish']\n[landings.delivery]\nkind = '{kind}'\ngate = 'gates.land'\n[bindings.landing]\n'workflows.notes' = 'landings.delivery'\n",
            gate("report-ready", "prerequisite")
        );
        let (_dir, _graph, catalog) = fixture(&text);
        let workflow = &catalog.types["task"].route.value.workflow;
        let landing = &catalog.bindings[&workflow.identity].value.landing;
        let outside_git = discover(
            &catalog,
            "00a7z",
            workflow,
            Some(landing),
            &GateWorkspace::default(),
        )
        .unwrap();
        assert!(
            outside_git
                .select("land")
                .unwrap_err()
                .message
                .contains("actual issue Git worktree")
        );
        assert!(outside_git.select("report-ready").is_ok());
        let disabled = outside_git.briefing();
        assert!(disabled.contains(outside_git.gates[1].disabled_reason.as_deref().unwrap()));
        assert!(!disabled.contains(&outside_git.gates[1].example));
        let workspace = GateWorkspace {
            issue_worktree: true,
            branch: Some("trk/00a7z".into()),
            base: Some("main".into()),
            repository: Some("/repo/.git".into()),
        };
        let discovery = discover(&catalog, "00a7z", workflow, Some(landing), &workspace).unwrap();
        assert_eq!(discovery.gates.len(), 2);
        assert!(discovery.select("land").is_ok());
        let briefing = discovery.briefing();
        assert!(briefing.contains(
            "Prerequisite: wake only; cannot complete the issue or discharge branch landing."
        ));
        assert!(briefing.contains("Completion: default on-pass close; requires a validated completion receipt, including on-pass wake."));
        assert!(briefing.contains(&discovery.gates[1].example));
        let replaced = discover(&catalog, "00a7z", workflow, None, &workspace).unwrap();
        assert!(replaced.manual.available);
        assert!(replaced.gates.is_empty());
        assert!(replaced.disabled_reason.unwrap().contains("differs"));
    }
}

#[test]
fn bound_defaults_project_typed_inputs_only_on_the_selected_completion() {
    let routes = ROUTES
        .replace("project_root", "issue_worktree")
        .replace("deliverable = \"notes\"", "deliverable = \"branch\"");
    let text = format!(
        "{routes}{}\n{}",
        gate("report-ready", "prerequisite"),
        r#"
[gates.deliver]
description = "Observe delivery"
purpose = "completion"
permissions = ["artifact:read"]
constraints = {exactly_one = [["build", "tag"]]}
handler = {kind = "executable", argv = ["./not-run"], protocol = "gate-v1", resolver = {args = ["--resolve"], capability = "artifact:read"}}
display = {fields = [], link_hosts = []}
receipt = {bindings = ["wait_id", "revision", "repository", "base", "head"], evidence = {observed = "string"}, attestations = ["artifact:read"]}
[gates.deliver.parameters]
report = {type = "string", required = true, max_bytes = 4, description = "Report"}
build = {type = "integer", required = true, min = 1, description = "Build"}
tag = {type = "string", required = false, description = "Tag"}
delay = {type = "duration", required = true, min = "1m", description = "Delay"}
when = {type = "instant", required = true, description = "When"}
reason = {type = "string", required = true, description = "Reason"}
[landings.delivery]
kind = "artifact"
gate = "gates.deliver"
[bindings.landing]
"workflows.notes" = "landings.delivery"
"#
    );
    let (_dir, _graph, catalog) = fixture(&text);
    let workflow = &catalog.types["task"].route.value.workflow;
    let landing = &catalog.bindings[&workflow.identity].value.landing;
    let workspace = GateWorkspace {
        issue_worktree: true,
        branch: Some("feature".into()),
        base: Some("main".into()),
        repository: Some("/repo/.git".into()),
    };
    let mut discovery = discover(&catalog, "demo", workflow, Some(landing), &workspace).unwrap();
    let before = serde_json::to_value(&discovery).unwrap();
    for invalid in [
        json!({"build": "42"}),
        json!({"build": 0}),
        json!({"build": 42, "report": "large"}),
        json!({"build": 42, "tag": "stable"}),
        json!({"delay": "59s"}),
        json!({"when": "tomorrow"}),
        json!({"unknown": true}),
    ] {
        assert!(
            discovery
                .apply_bound_defaults(invalid.as_object().unwrap())
                .is_err()
        );
        assert_eq!(serde_json::to_value(&discovery).unwrap(), before);
    }
    let inputs =
        json!({"build": 42, "report": "r1", "delay": "2m", "when": "2027-01-01T01:00:00+01:00"});
    discovery
        .apply_bound_defaults(inputs.as_object().unwrap())
        .unwrap();
    let gate = discovery.select("deliver").unwrap();
    assert_eq!(gate.example.matches("--param ").count(), 1);
    assert!(gate.example.contains("--param reason="));
    assert!(
        discovery
            .select("report-ready")
            .unwrap()
            .example
            .contains("--param report=")
    );
    let projected = serde_json::to_value(gate).unwrap();
    assert_eq!(
        projected["definition_fingerprint"],
        before["gates"][1]["definition_fingerprint"]
    );
    for name in ["build", "report", "delay", "when"] {
        let parameter = &projected["parameters"][name];
        assert_eq!(parameter["required"], false);
        if name == "when" {
            assert_eq!(parameter["default"], "2027-01-01T00:00:00Z");
        } else {
            assert_eq!(parameter["default"], inputs[name]);
        }
    }
}

#[test]
fn optional_list_inherits_or_replaces_whole_and_derived_branch_requires_binding() {
    for (authored, expected) in [("", 1), ("gates = []", 0)] {
        let text = ROUTES.replace(
            "workflow = \"workflows.notes\"",
            "workflow = \"workflows.derived\"",
        );
        let (_dir, _graph, catalog) = fixture(&format!(
            "{text}{}\n[workflows.derived]\nextends = 'workflows.notes'\n{authored}",
            gate("report-ready", "prerequisite")
        ));
        let discovery = discover(
            &catalog,
            "demo-7",
            &catalog.types["task"].route.value.workflow,
            None,
            &GateWorkspace::default(),
        )
        .unwrap();
        assert_eq!(discovery.gates.len(), expected);
    }
    let text = ROUTES
        .replace(
            "workflow = \"workflows.notes\"",
            "workflow = \"workflows.derived\"",
        )
        .replace(
            "workspace = \"project_root\"",
            "workspace = \"issue_worktree\"",
        )
        .replace("deliverable = \"notes\"", "deliverable = \"branch\"");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::write(&path, format!("schema = 2\n{text}{}\n[workflows.derived]\nextends = 'workflows.notes'\n[landings.local]\nkind = 'local_merge'\n[bindings.landing]\n'workflows.notes' = 'landings.local'", gate("report-ready", "prerequisite"))).unwrap();
    let graph = ImportGraph::load(&path, &()).unwrap();
    assert!(
        Catalog::resolve(None, &graph)
            .unwrap_err()
            .message
            .contains("explicit landing binding")
    );
}

#[test]
fn discovery_validation_rejects_a_changed_gate_definition() {
    let (_dir, _graph, mut catalog) =
        fixture(&format!("{ROUTES}{}", gate("report-ready", "prerequisite")));
    let discovery = discover(
        &catalog,
        "demo-8",
        &catalog.types["task"].route.value.workflow,
        None,
        &GateWorkspace::default(),
    )
    .unwrap();
    catalog
        .resources
        .gates
        .values_mut()
        .next()
        .unwrap()
        .description
        .as_mut()
        .unwrap()
        .value
        .push_str(" changed");
    assert!(
        discovery
            .validate_inputs(
                &catalog,
                "report-ready",
                [("report".into(), json!("rpt-42"))],
                None
            )
            .unwrap_err()
            .message
            .contains("changed since discovery")
    );
}

#[test]
fn unrelated_configuration_edits_preserve_accepted_gate_validation() {
    let text = format!("{ROUTES}{}", gate("report-ready", "prerequisite"));
    let (dir, _graph, catalog) = fixture(&text);
    let discovery = discover(
        &catalog,
        "demo-8",
        &catalog.types["task"].route.value.workflow,
        None,
        &GateWorkspace::default(),
    )
    .unwrap();
    let path = dir.path().join("config.toml");
    fs::write(&path, format!("schema = 2\n# Unrelated policy shifts every gate source location.\n[launcher.profiles.delivery]\nsend = ['false']\n{text}")).unwrap();
    let graph = ImportGraph::load(&path, &()).unwrap();
    let changed = Catalog::resolve(None, &graph).unwrap();
    let inputs = discovery
        .validate_inputs(
            &changed,
            "report-ready",
            [("report".into(), json!("rpt-42"))],
            None,
        )
        .unwrap();
    assert_eq!(inputs["report"], "rpt-42");
}

#[test]
fn completion_policy_is_discovered_and_changes_revoke_discovered_contracts() {
    let (_dir, _graph, mut catalog) = fixture(&format!(
        "{ROUTES}{}\ncompletion_policy = 'pr_level'\n",
        gate("report-ready", "prerequisite")
    ));
    let discovery = discover(
        &catalog,
        "demo-policy",
        &catalog.types["task"].route.value.workflow,
        None,
        &GateWorkspace::default(),
    )
    .unwrap();
    let selected = discovery.select("report-ready").unwrap();
    assert_eq!(
        serde_json::to_value(selected).unwrap()["completion_policy"],
        "pr_level"
    );
    assert!(discovery.details().contains("pr_level"));
    catalog
        .resources
        .gates
        .values_mut()
        .next()
        .unwrap()
        .completion_policy
        .as_mut()
        .unwrap()
        .value = serde_json::from_value(json!("artifact-level")).unwrap();
    assert!(
        discovery
            .validate_inputs(
                &catalog,
                "report-ready",
                [("report".into(), json!("rpt-42"))],
                None,
            )
            .unwrap_err()
            .message
            .contains("changed since discovery")
    );
}

const SCRIPT_GATE: &str = r#"
[gates.observation]
description = "Observe a bounded production read model"
purpose = "prerequisite"
permissions = ["script:observe"]
parameters = { code = {type = "script", required = true, description = "Immutable observation"} }
handler = {kind = "executable", argv = ["./not-run-handler"], protocol = "gate-v1"}
display = {fields = [], link_hosts = []}
timeout = "1m"
"#;

const EXECUTOR: &str = r#"
[gate_executors.readonly]
enabled = true
argv = ["./not-run-operator", "--profile", "readonly"]
policy_id = "observation-readonly-v1"
image_digest = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
target = "production-read-model"
audience = "observation"
read_scopes = ["metrics:read"]
egress = "https://broker.example.test"
audit_identity = "operator-observation"
isolation = {disposable = true, unprivileged = true, no_host_access = true, readonly_image = true, bounded_resources = true, broker_only_egress = true, readonly_broker = true, workload_identity = true, secret_free = true}
limits = {cpu_ms = 1000, memory_bytes = 1048576, scratch_bytes = 1048576, processes = 4, requests = 10}
"#;

const EXECUTION: &str = r#"
[gate_execution."gates.observation"]
enabled = true
workflows = ["workflows.notes"]
context = "readonly"
"#;

fn script_routes() -> String {
    ROUTES.replace("gates.report-ready", "gates.observation")
}

#[test]
fn script_discovery_requires_explicit_project_workflow_and_operator_authorization() {
    for (policy, profile, reason) in [
        (String::new(), EXECUTOR.to_owned(), "explicit project"),
        (
            EXECUTION.replace("enabled = true", ""),
            EXECUTOR.to_owned(),
            "authorization is disabled",
        ),
        (
            EXECUTION.replace("[\"workflows.notes\"]", "[]"),
            EXECUTOR.to_owned(),
            "selected defining workflow",
        ),
        (
            EXECUTION.to_owned(),
            String::new(),
            "operator executor profile",
        ),
        (
            EXECUTION.to_owned(),
            EXECUTOR.replace("enabled = true", ""),
            "profile is disabled",
        ),
    ] {
        let (_dir, _graph, catalog) = fixture(&format!(
            "{}{SCRIPT_GATE}{policy}{profile}",
            script_routes(),
        ));
        let discovery = discover(
            &catalog,
            "demo-script",
            &catalog.types["task"].route.value.workflow,
            None,
            &GateWorkspace::default(),
        )
        .unwrap();
        assert!(discovery.manual.available);
        assert!(
            discovery
                .select("observation")
                .unwrap_err()
                .to_string()
                .contains(reason)
        );
        assert!(discovery.gates[0].execution.is_none());
        assert!(!discovery.briefing().contains("--script-file"));
        assert!(discovery.briefing().contains(reason));
    }
}

#[test]
fn generic_script_discovery_pins_immutable_binding_and_uses_script_file_example() {
    use trk_core::config_v2::gate_execution::GateExecutionBinding;

    let (_dir, graph, mut catalog) = fixture(&format!(
        "{}{SCRIPT_GATE}{EXECUTION}{EXECUTOR}",
        script_routes(),
    ));
    let workflow = &catalog.types["task"].route.value.workflow;
    let discovery = discover(
        &catalog,
        "demo-script",
        workflow,
        None,
        &GateWorkspace::default(),
    )
    .unwrap();
    let selected = discovery.select("observation").unwrap();
    assert!(selected.example.contains("--script-file ./observation.sh"));
    assert!(!selected.example.contains("--param code="));
    assert_eq!(selected.timeout.as_deref(), Some("30s"));
    let binding = selected.execution.as_ref().unwrap();
    assert_eq!(binding.context, "readonly");
    assert_eq!(binding.origin.bundle, graph.root);
    assert_eq!(binding.origin.field, ["gate_executors", "readonly"]);
    assert_eq!(binding.workflow, workflow.identity);
    assert_eq!(
        binding.profile.argv,
        ["./not-run-operator", "--profile", "readonly"]
    );
    let serialized = serde_json::to_value(binding).unwrap();
    assert_eq!(
        serde_json::from_value::<GateExecutionBinding>(serialized).unwrap(),
        *binding,
    );

    catalog
        .gate_executors
        .values_mut()
        .next()
        .unwrap()
        .value
        .target = "another-target".into();
    let script = json!({
        "content": "abc",
        "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    });
    assert!(
        discovery
            .validate_inputs(&catalog, "observation", [("code".into(), script)], None,)
            .unwrap_err()
            .to_string()
            .contains("execution authorization changed")
    );
}

#[test]
fn script_executor_profiles_fail_closed_on_unattested_or_unbounded_authority() {
    use trk_core::config_v2::gate_execution::GateExecutorProfile;

    let (_dir, _graph, mut catalog) = fixture(&format!(
        "{}{SCRIPT_GATE}{EXECUTION}{EXECUTOR}",
        script_routes(),
    ));
    let original =
        serde_json::to_value(&catalog.gate_executors.values().next().unwrap().value).unwrap();
    let mut invalid = vec![
        ("/argv", json!(["operator-from-path"])),
        ("/argv", json!(["./../operator"])),
        ("/image_digest", json!("mutable:latest")),
        ("/image_digest", json!("sha256:bad")),
        ("/target", json!("")),
        ("/target", json!("production-*")),
        ("/audience", json!(" ")),
        ("/egress", json!("*")),
        ("/audit_identity", json!("")),
        ("/policy_id", json!("")),
        ("/read_scopes", json!([])),
        ("/read_scopes", json!(["metrics:*"])),
        ("/read_scopes", json!(["metrics:write"])),
        ("/read_scopes", json!(["metrics:read", "metrics:read"])),
        ("/limits/cpu_ms", json!(30_001)),
        ("/limits/memory_bytes", json!(1_073_741_825u64)),
        ("/limits/scratch_bytes", json!(67_108_865u64)),
        ("/limits/processes", json!(65)),
        ("/limits/requests", json!(101)),
    ];
    for name in [
        "disposable",
        "unprivileged",
        "no_host_access",
        "readonly_image",
        "bounded_resources",
        "broker_only_egress",
        "readonly_broker",
        "workload_identity",
        "secret_free",
    ] {
        let mut missing = original.clone();
        missing["isolation"].as_object_mut().unwrap().remove(name);
        assert!(serde_json::from_value::<GateExecutorProfile>(missing).is_err());
        let mut denied = original.clone();
        denied["isolation"][name] = json!(false);
        let profile: GateExecutorProfile = serde_json::from_value(denied).unwrap();
        assert!(profile.validate().is_err(), "{name}");
    }
    for path in [
        "/limits/cpu_ms",
        "/limits/memory_bytes",
        "/limits/scratch_bytes",
        "/limits/processes",
        "/limits/requests",
    ] {
        invalid.push((path, json!(0)));
    }
    for (path, value) in invalid {
        let mut profile = original.clone();
        *profile.pointer_mut(path).unwrap() = value;
        catalog.gate_executors.values_mut().next().unwrap().value =
            serde_json::from_value(profile).unwrap();
        let discovery = discover(
            &catalog,
            "demo-script",
            &catalog.types["task"].route.value.workflow,
            None,
            &GateWorkspace::default(),
        )
        .unwrap();
        assert!(discovery.select("observation").is_err(), "{path}");
        assert!(discovery.gates[0].execution.is_none(), "{path}");
        assert!(discovery.manual.available);
    }
}

#[test]
fn imported_and_user_policy_cannot_grant_but_public_aliases_resolve_defining_identity() {
    let dir = tempfile::tempdir().unwrap();
    let library = format!(
        "schema = 2\n{SCRIPT_GATE}{EXECUTION}{EXECUTOR}\n\
         [workflows.notes]\nworkspace = 'project_root'\ndeliverable = 'notes'\n\
         gates = ['gates.observation']\n[exports.gates]\nobserve = 'gates.observation'\n\
         [exports.workflows]\nops = 'workflows.notes'\n",
    );
    fs::write(dir.path().join("library.toml"), library).unwrap();
    let imports = "[imports]\nlib = 'library.toml'\nother = 'library.toml'\n";
    let policy = EXECUTION
        .replace("gates.observation", "other.gates.observe")
        .replace("workflows.notes", "other.workflows.ops");
    let user_path = dir.path().join("user.toml");
    fs::write(
        &user_path,
        format!("schema = 2\n{imports}{policy}{EXECUTOR}"),
    )
    .unwrap();
    let user = ImportGraph::load(&user_path, &()).unwrap();
    let routes = r#"
[compute]
default = "compute.test"
[compute.profiles.test]
harness = "harnesses.test"
[harnesses.test]
command = "test"
tool_policy = { none = [] }
[types.task]
fields = []
[agents.reader]
tools = {mode = "none"}
[routes.task]
type = "types.task"
agent = "agents.reader"
workflow = "lib.workflows.ops"
"#;
    let path = dir.path().join("config.toml");
    for (local_policy, local_profile, enabled) in [
        ("", "", false),
        (policy.as_str(), "", false),
        (policy.as_str(), EXECUTOR, true),
    ] {
        fs::write(
            &path,
            format!("schema = 2\n{imports}{routes}{local_policy}{local_profile}"),
        )
        .unwrap();
        let project = ImportGraph::load(&path, &()).unwrap();
        let catalog = Catalog::resolve(Some(&user), &project).unwrap();
        let discovery = discover(
            &catalog,
            "demo-import",
            &catalog.types["task"].route.value.workflow,
            None,
            &GateWorkspace::default(),
        )
        .unwrap();
        assert_eq!(discovery.select("lib.gates.observe").is_ok(), enabled);
        if enabled {
            assert_eq!(
                discovery.gates[0].execution.as_ref().unwrap().origin.bundle,
                project.root
            );
        }
    }
    fs::write(
        &path,
        format!(
            "schema = 2\n{imports}{routes}{policy}{EXECUTOR}\n\
         [gate_execution.\"lib.gates.observe\"]\nenabled = false\n\
         workflows = ['lib.workflows.ops']\ncontext = 'readonly'\n",
        ),
    )
    .unwrap();
    let duplicate = ImportGraph::load(&path, &()).unwrap();
    assert!(
        Catalog::resolve(Some(&user), &duplicate)
            .unwrap_err()
            .to_string()
            .contains("unique defining gate identities")
    );
    let derived = routes.replace("lib.workflows.ops", "workflows.derived");
    fs::write(
        &path,
        format!(
            "schema = 2\n{imports}{derived}{policy}{EXECUTOR}\n\
         [workflows.derived]\nextends = 'lib.workflows.ops'\n",
        ),
    )
    .unwrap();
    let project = ImportGraph::load(&path, &()).unwrap();
    let catalog = Catalog::resolve(Some(&user), &project).unwrap();
    let discovery = discover(
        &catalog,
        "demo-import",
        &catalog.types["task"].route.value.workflow,
        None,
        &GateWorkspace::default(),
    )
    .unwrap();
    assert!(
        discovery
            .select("lib.gates.observe")
            .unwrap_err()
            .to_string()
            .contains("selected defining workflow")
    );
}

#[test]
fn briefing_retains_typed_inputs_defaults_bounds_and_exactly_one_constraints() {
    let parameters = r#"parameters = {
        code = {type = "script", required = true, max_bytes = 64, description = "Immutable observation"},
        attempts = {type = "integer", required = true, default = 3, min = 1, max = 9, description = "Attempts"},
        report = {type = "string", required = true, max_bytes = 64, description = "Report ID"},
        tag = {type = "string", required = false, default = "reviewed", description = "Tag"},
        after = {type = "duration", required = false, default = "20m", min = "1m", max = "1h", description = "Delay"},
        at = {type = "instant", required = false, description = "Deadline"},
        since = {type = "instant", required = false, default = "2030-01-01T12:00:00Z", description = "Start"}
    }
    constraints = {exactly_one = [["after", "at"]]}"#;
    let gate = SCRIPT_GATE.replace(
        "parameters = { code = {type = \"script\", required = true, description = \"Immutable observation\"} }",
        parameters,
    );
    let (_dir, _graph, catalog) =
        fixture(&format!("{}{gate}{EXECUTION}{EXECUTOR}", script_routes()));
    let discovery = discover(
        &catalog,
        "demo-inputs",
        &catalog.types["task"].route.value.workflow,
        None,
        &GateWorkspace::default(),
    )
    .unwrap();
    let briefing = discovery.briefing();
    for guidance in [
        "attempts: integer, required, default=3, min=1, max=9",
        "report: string, required, max_bytes=64",
        "tag: string, optional, default=\"reviewed\", max_bytes=16384",
        "after: duration, optional (positive ms/s/m/h/d/w), default=\"20m\", min=1m, max=1h",
        "at: instant, optional (RFC3339 with offset)",
        "since: instant, optional (RFC3339 with offset), default=\"2030-01-01T12:00:00Z\"",
        "code: script, required (immutable UTF-8 + matching SHA-256), max_bytes=64",
        "Exactly one of: after, at.",
        "--script-file ./observation.sh",
        "--param report='rpt-42'",
        "--on-pass wake",
    ] {
        assert!(
            briefing.contains(guidance),
            "missing {guidance:?}: {briefing}"
        );
    }
    assert!(briefing.contains(&discovery.gates[0].example));
    assert!(briefing.contains("trk gates --issue demo-inputs --json"));
    assert!(briefing.contains("omit `--json` for text"));
    assert!(briefing.contains("unprobed"));
    assert!(!briefing.contains("null"));
    assert!(!briefing.contains("Origin:"));
}

#[test]
fn briefing_is_invariant_to_gate_lineage_while_diagnostics_retain_it() {
    let mut expected = None;
    for depth in [1, 8] {
        let mut text = format!("{ROUTES}{}", gate("base0", "prerequisite"));
        for index in 1..depth {
            writeln!(
                text,
                "\n[gates.base{index}]\nextends = 'gates.base{}'",
                index - 1
            )
            .unwrap();
        }
        writeln!(
            text,
            "\n[gates.report-ready]\nextends = 'gates.base{}'",
            depth - 1
        )
        .unwrap();
        let (_dir, _graph, catalog) = fixture(&text);
        let discovery = discover(
            &catalog,
            "demo-brief",
            &catalog.types["task"].route.value.workflow,
            None,
            &GateWorkspace::default(),
        )
        .unwrap();
        assert_eq!(discovery.gates[0].origins.len(), depth + 1);
        let briefing = discovery.briefing();
        if let Some(expected) = &expected {
            assert_eq!(&briefing, expected);
        } else {
            expected = Some(briefing.clone());
        }
        assert!(!briefing.contains("Origin:"));
        assert!(!briefing.contains("base0"));
        assert!(!briefing.contains("Parameters: none"));
        assert!(!briefing.contains("Constraints:"));
        assert!(discovery.details().contains("base0"));
        assert_eq!(discovery.details().matches("Origin:").count(), depth + 1);
        let json = serde_json::to_value(&discovery).unwrap();
        assert_eq!(
            json["gates"][0]["origins"].as_array().unwrap().len(),
            depth + 1
        );
        println!(
            "depth={depth} origins={} baseline_bytes={} briefing_bytes={}",
            depth + 1,
            discovery.details().len(),
            briefing.len(),
        );
    }
}
