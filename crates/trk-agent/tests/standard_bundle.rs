//! Exercise the shipped bundle through the same catalog/compiler used by callers.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Value, json};
use trk_agent::plan::{CompileInput, Compiler, Overrides, RunPlan, SessionContext};
use trk_core::config_v2::catalog::Catalog;
use trk_core::config_v2::graph::{BundleId, ImportGraph};
use trk_core::config_v2::resources::{AssetIdentity, BuiltinResources};
use trk_core::config_v2::{Deliverable, LandingKind, Workspace};

const ROUTES: &[(&str, &str, &str)] = &[
    ("change", "implementer", "repository_change"),
    ("feature", "implementer", "repository_change"),
    ("bug", "implementer", "repository_change"),
    ("refactor", "implementer", "repository_change"),
    ("optimization", "implementer", "repository_change"),
    ("performance", "implementer", "repository_change"),
    ("cleanup", "implementer", "repository_change"),
    ("research", "researcher", "notes"),
    ("plan", "planner", "notes"),
    ("ops", "operator", "service_operation"),
    ("trk_config", "trk_config", "project_configuration"),
];

fn configuration(composition: &str) -> String {
    format!(
        "schema = 2\nuse = \"std.compositions.{composition}\"\n[imports]\nstd = \"builtin:standard@1\"\n"
    )
}

fn issue(catalog: &Catalog, name: &str, legacy: bool) -> Value {
    let (_, definition) = catalog.select_type(Some(name)).unwrap();
    let fields = &definition.fields.as_ref().unwrap().value;
    let answers: BTreeMap<_, _> = fields
        .iter()
        .map(|field| {
            (
                field.as_str(),
                format!("Input for {}: {{{{ unevaluated }}}}", field.as_str()),
            )
        })
        .collect();
    json!({
        "id": "trk-package", "title": "Packaged route", "type": name, "priority": "P2",
        "difficulty": null,
        "content": if legacy {
            json!({"kind":"legacy_description", "text":"Historical task {{ unevaluated }}"})
        } else {
            json!({"kind":"fields", "fields": fields, "answers": answers})
        }
    })
}

fn compile(
    root: &Path,
    graph: &ImportGraph<'_>,
    catalog: &Catalog,
    issue: &Value,
    is_git: bool,
) -> trk_core::error::Result<RunPlan> {
    let worktree = root.join("prospective-worktree");
    let session_dir = root.join("prospective-session");
    let env = BTreeMap::from([("TRK_DIR".into(), root.to_string_lossy().into_owned())]);
    let result = Compiler::new(catalog, None, graph).compile(CompileInput {
        issue,
        epics: &[],
        difficulty: None,
        overrides: Overrides::default(),
        session: SessionContext {
            project_root: root,
            checkout_root: Some(root),
            issue_worktree: Some(&worktree),
            session_dir: &session_dir,
            is_git,
            base: "integration",
            actor: "agent:package-test",
            terminal: "package-test",
            trk_bin: Path::new("/usr/local/bin/trk"),
            trk_env: &env,
        },
    });
    assert!(!worktree.exists() && !session_dir.exists());
    result
}

#[test]
fn both_compositions_render_the_same_eleven_routes_with_only_branch_landing_changed() {
    let mut local_plans = BTreeMap::new();
    let dir = tempfile::tempdir().unwrap();
    for composition in ["local", "github"] {
        let path = dir.path().join("config.toml");
        std::fs::write(&path, configuration(composition)).unwrap();
        let graph = ImportGraph::load(&path, &BuiltinResources).unwrap();
        let catalog = Catalog::resolve(None, &graph).unwrap();
        assert_eq!(
            catalog
                .types
                .keys()
                .map(String::as_str)
                .collect::<BTreeSet<_>>(),
            ROUTES.iter().map(|route| route.0).collect()
        );
        assert_eq!(
            catalog
                .select_type(None)
                .unwrap()
                .0
                .selection
                .value
                .identity
                .name,
            "change"
        );
        assert!(catalog.select_type(Some("review")).is_err());
        assert!(catalog.compute.small.is_none());
        assert!(catalog.compute.standard.is_none());
        assert!(catalog.compute.hard.is_none());
        for &(name, role, workflow) in ROUTES {
            for legacy in [false, true] {
                let input = issue(&catalog, name, legacy);
                let plan = compile(dir.path(), &graph, &catalog, &input, true).unwrap();
                assert_eq!(plan.agent.reference.identity.name, role);
                assert_eq!(plan.workflow.reference.identity.name, workflow);
                assert_eq!(plan.compute.reference.identity.name, "normal");
                assert!(plan.difficulty.is_none());
                assert_eq!(plan.execution.argv[0], "omp");
                assert_eq!(plan.execution.argv.last(), Some(&plan.briefing));
                assert_eq!(plan.issue["content"], input["content"]);
                assert!(plan.briefing.contains("{{ unevaluated }}"));
                assert!(plan.fragments.iter().flat_map(|fragment| &fragment.sources).all(|source| matches!(
                    &source.identity,
                    Some(AssetIdentity::Embedded { bundle: BundleId::Builtin { identifier, .. }, .. })
                    if identifier == "builtin:standard@1"
                )));
                let branch = workflow == "repository_change";
                if branch {
                    assert!(matches!(plan.workspace.kind, Workspace::IssueWorktree));
                    assert!(matches!(plan.workspace.deliverable, Deliverable::Branch));
                    assert_eq!(
                        plan.workspace.worktree,
                        Some(dir.path().join("prospective-worktree"))
                    );
                    assert!(matches!(
                        (composition, plan.landing_kind),
                        ("local", Some(LandingKind::LocalMerge))
                            | ("github", Some(LandingKind::GithubPr))
                    ));
                    let error = compile(dir.path(), &graph, &catalog, &input, false).unwrap_err();
                    assert!(error.to_string().contains("branch delivery requires Git"));
                } else {
                    assert!(plan.landing.is_none() && plan.landing_kind.is_none());
                    assert!(plan.workspace.worktree.is_none());
                    assert!(matches!(plan.workspace.kind, Workspace::ProjectRoot));
                    assert!(matches!(
                        (workflow, plan.workspace.deliverable),
                        ("notes", Deliverable::Notes)
                            | ("service_operation", Deliverable::ServiceOperation)
                            | ("project_configuration", Deliverable::ProjectConfiguration)
                    ));
                    assert!(!plan.instructions.contains("local_condition="));
                    assert!(!plan.instructions.contains("pr_condition="));
                    compile(dir.path(), &graph, &catalog, &input, false).unwrap();
                }
                // References carry intentionally different import/activation chains.
                // Defining identities and rendered non-landing content must match.
                let common = json!({
                    "type": plan.type_resource.reference.identity,
                    "agent": plan.agent.reference.identity,
                    "workflow": plan.workflow.reference.identity,
                    "compute": plan.compute.reference.identity,
                    "harness": plan.harness.reference.identity,
                    "tools": plan.tools,
                    "integrations": plan.integrations,
                    "model": plan.model,
                    "reasoning": plan.reasoning,
                    "fragments": plan.fragments.iter().filter(|fragment| {
                        fragment.reference.origin.field.first().map(String::as_str) != Some("landings")
                    }).map(|fragment| &fragment.text).collect::<Vec<_>>()
                });
                let key = (name, legacy);
                if composition == "local" {
                    local_plans.insert(key, common);
                } else {
                    assert_eq!(common, local_plans[&key], "{name}, legacy={legacy}");
                }
            }
        }
    }
}

#[test]
fn import_only_custom_route_and_explicit_review_opt_in_do_not_acquire_landing() {
    let import_only = "schema = 2\n[imports]\nstd = \"builtin:standard@1\"\n";
    let custom = format!(
        "{import_only}\n[compute]\ndefault = \"std.compute.light\"\n[routes.audit]\ntype = \"std.types.review\"\nagent = \"std.agents.reviewer\"\nworkflow = \"std.workflows.notes\"\n"
    );
    let opt_in = |composition| {
        format!(
            "{}\n[routes.review]\ntype = \"std.types.review\"\nagent = \"std.agents.reviewer\"\nworkflow = \"std.workflows.notes\"\n",
            configuration(composition)
        )
    };
    for (config, active_name, expected_names, compute) in [
        (import_only.to_owned(), None, 0, ""),
        (custom, Some("audit"), 1, "light"),
        (opt_in("local"), Some("review"), 12, "normal"),
        (opt_in("github"), Some("review"), 12, "normal"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, config).unwrap();
        let graph = ImportGraph::load(&path, &BuiltinResources).unwrap();
        let catalog = Catalog::resolve(None, &graph).unwrap();
        assert_eq!(catalog.types.len(), expected_names);
        if let Some(name) = active_name {
            let input = issue(&catalog, name, false);
            let plan = compile(dir.path(), &graph, &catalog, &input, false).unwrap();
            assert_eq!(plan.type_resource.reference.identity.name, "review");
            assert_eq!(plan.agent.reference.identity.name, "reviewer");
            assert_eq!(plan.workflow.reference.identity.name, "notes");
            assert_eq!(plan.compute.reference.identity.name, compute);
            assert!(plan.landing.is_none());
            assert!(plan.workspace.worktree.is_none());
            assert!(!plan.instructions.contains("pr_condition="));
            assert!(!plan.instructions.contains("local_condition="));
        } else {
            assert!(catalog.composition.is_none());
            assert!(catalog.compute.default.is_none());
            assert!(catalog.bindings.is_empty());
            assert!(catalog.select_type(None).is_err());
        }
    }
}

#[test]
fn custom_imported_branch_workflow_requires_an_explicit_landing_binding() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        r#"schema = 2
[imports]
std = "builtin:standard@1"
[compute]
default = "std.compute.normal"
[routes.change]
type = "std.types.change"
agent = "std.agents.implementer"
workflow = "std.workflows.repository_change"
"#,
    )
    .unwrap();
    let graph = ImportGraph::load(&path, &BuiltinResources).unwrap();
    let error = Catalog::resolve(None, &graph).unwrap_err();
    assert!(error.to_string().contains("landing"), "{error}");
}
