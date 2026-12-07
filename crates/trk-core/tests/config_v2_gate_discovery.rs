use serde_json::json;
use std::fs;
use tempfile::TempDir;
use trk_core::config_v2::{
    catalog::Catalog,
    gate_discovery::{GateWorkspace, discover},
    gates::GateOnPass,
    graph::{ImportGraph, ResourceKind},
};

const ROUTES: &str = r#"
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
fn local_and_pr_bindings_contribute_only_their_selected_completion_gate() {
    for kind in ["local_merge", "github_pr"] {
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
            "demo-6",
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
        let workspace = GateWorkspace {
            issue_worktree: true,
            branch: Some("demo-6".into()),
            base: Some("main".into()),
            repository: Some("/repo/.git".into()),
        };
        let discovery = discover(&catalog, "demo-6", workflow, Some(landing), &workspace).unwrap();
        assert_eq!(discovery.gates.len(), 2);
        assert!(discovery.select("land").is_ok());
        let replaced = discover(&catalog, "demo-6", workflow, None, &workspace).unwrap();
        assert!(replaced.manual.available);
        assert!(replaced.gates.is_empty());
        assert!(replaced.disabled_reason.unwrap().contains("differs"));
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
