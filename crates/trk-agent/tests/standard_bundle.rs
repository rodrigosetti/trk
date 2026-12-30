//! Exercise the shipped bundle through the same catalog/compiler used by callers.
#![forbid(unsafe_code)]
#![allow(
    clippy::unwrap_used,
    reason = "bundle fixtures require declared types, fields and defaults"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Value, json};
use trk_agent::plan::{CompileInput, Compiler, Overrides, RunPlan, SessionContext};
use trk_core::config_v2::catalog::Catalog;
use trk_core::config_v2::graph::{BundleId, ImportGraph};
use trk_core::config_v2::resources::{AssetIdentity, BuiltinResources};
use trk_core::config_v2::{Deliverable, LandingKind, Workspace};
use trk_core::context::{RepositoryWorkspace, RunPaths};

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
        "id": "00a7z", "title": "Packaged route", "type": name, "priority": "P2",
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
    compile_with_overrides(root, graph, catalog, issue, is_git, Overrides::default())
}

fn compile_with_overrides(
    root: &Path,
    graph: &ImportGraph<'_>,
    catalog: &Catalog,
    issue: &Value,
    is_git: bool,
    overrides: Overrides,
) -> trk_core::error::Result<RunPlan> {
    let worktree = root.join("prospective-worktree");
    let session_dir = root.join("prospective-session");
    let env = BTreeMap::from([("TRK_HOME".into(), root.to_string_lossy().into_owned())]);
    let result = Compiler::new(catalog, None, graph).compile(CompileInput {
        issue,
        epics: &[],
        note: None,
        overrides,
        session: SessionContext {
            paths: &RunPaths {
                project_root: root.to_owned(),
                session_dir: session_dir.clone(),
                configuration: Some(root.join(if is_git {
                    ".trk/config.toml"
                } else {
                    "user/config.toml"
                })),
                repository: is_git.then(|| RepositoryWorkspace {
                    primary: root,
                    worktree: worktree.clone(),
                    cwd: worktree.clone(),
                }),
            },
            base: "integration",
            actor: "agent:package-test",
            terminal: "package-test",
            trk_bin: Path::new("/usr/local/bin/trk"),
            trk_env: &env,
            gate_discovery: None,
        },
    });
    assert!(!worktree.exists() && !session_dir.exists());
    result
}

fn assert_catalog_defaults(catalog: &Catalog) {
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
    let (_, default) = catalog.select_for_filing(None, false).unwrap();
    assert_eq!(catalog.default_for(false).unwrap().value, "research");
    assert_eq!(
        json!(default.fields.as_ref().unwrap().value),
        json!(["question", "scope"])
    );
    assert!(catalog.select_type(Some("pr")).is_err());
    assert!(catalog.select_type(Some("review")).is_err());
    assert_eq!(
        catalog.compute.small.as_ref().unwrap().value.identity.name,
        "light"
    );
    assert_eq!(
        catalog
            .compute
            .standard
            .as_ref()
            .unwrap()
            .value
            .identity
            .name,
        "normal"
    );
    assert_eq!(
        catalog.compute.hard.as_ref().unwrap().value.identity.name,
        "deep"
    );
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
        assert_catalog_defaults(&catalog);
        for &(name, role, workflow) in ROUTES {
            let selected = &catalog.types[name].route.value.workflow;
            let discovery = trk_core::config_v2::gate_discovery::discover(
                &catalog,
                "04kq7",
                selected,
                catalog
                    .bindings
                    .get(&selected.identity)
                    .map(|b| &b.value.landing),
                &trk_core::config_v2::gate_discovery::GateWorkspace::default(),
            )
            .unwrap();
            assert_eq!(
                discovery.select("blockers-satisfied").is_ok(),
                name != "trk_config"
            );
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
                assert!(plan.type_resource.fields.contains_key("repository"));
                assert_eq!(
                    plan.issue["repository"],
                    json!({"id": null, "primary_root": dir.path()})
                );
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
                    assert!(error.to_string().contains("requires a repository"));
                } else {
                    let scratch = compile(dir.path(), &graph, &catalog, &input, false).unwrap();
                    assert_eq!(plan.workspace.cwd, dir.path());
                    assert_eq!(
                        scratch.workspace.cwd,
                        dir.path().join("prospective-session")
                    );
                    assert_eq!(scratch.issue["content"], input["content"]);
                    assert!(scratch.issue["repository"].is_null());
                    assert!(scratch.base.is_none());
                    assert!(scratch.instructions.contains("isolated session scratch"));
                    assert!(!scratch.instructions.contains("integration`"));
                    assert!(!scratch.instructions.contains("primary checkout"));
                    for checked in [&plan, &scratch] {
                        assert!(checked.landing.is_none() && checked.landing_kind.is_none());
                        assert!(checked.workspace.worktree.is_none());
                        assert!(!checked.briefing.contains("gh pr create"));
                        assert!(!checked.briefing.contains("pr-merged"));
                        assert!(!checked.briefing.contains("local-merged"));
                        assert!(checked.instructions.contains("--repo PATH"));
                        assert!(
                            checked
                                .instructions
                                .contains("Never invent missing answers")
                        );
                        if name == "ops" {
                            assert!(checked.instructions.contains("Before EACH state-changing"));
                            assert!(
                                checked
                                    .instructions
                                    .contains("explicit in-session human answer")
                            );
                            assert!(checked.instructions.contains("verification evidence"));
                        }
                        if name == "trk_config" {
                            assert!(matches!(
                                checked.workspace.kind,
                                Workspace::TrackerConfiguration
                            ));
                            let path = checked.workspace.configuration.as_ref().unwrap();
                            assert!(checked.instructions.contains(path.to_str().unwrap()));
                            assert!(checked.instructions.contains("trk agent check --json"));
                            assert!(checked.instructions.contains("unavailable context"));
                            assert!(checked.instructions.contains("trk.db"));
                        } else {
                            assert!(matches!(
                                checked.workspace.kind,
                                Workspace::RepositoryOrSession
                            ));
                            assert!(checked.workspace.configuration.is_none());
                        }
                    }
                    assert!(matches!(
                        (workflow, plan.workspace.deliverable),
                        ("notes", Deliverable::Notes)
                            | ("service_operation", Deliverable::ServiceOperation)
                            | ("project_configuration", Deliverable::ProjectConfiguration)
                    ));
                    if name == "trk_config" {
                        assert!(plan.instructions.contains("Repository target:"));
                        assert!(plan.instructions.contains("git worktree list --porcelain"));
                        assert!(plan.instructions.contains("configured base `integration`"));
                        assert!(plan.instructions.contains("ALREADY tracked"));
                        assert!(plan.instructions.contains("Never add untracked or ignored"));
                        assert!(scratch.instructions.contains("User target:"));
                        assert!(
                            scratch
                                .instructions
                                .contains("Never stage or commit user settings")
                        );
                        assert!(
                            scratch
                                .instructions
                                .contains("every accessible affected repository")
                        );
                        assert!(!scratch.instructions.contains("git branch"));
                    }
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
fn standard_briefings_preserve_filed_content_and_type_evidence_on_override() {
    let dir = tempfile::tempdir().unwrap();
    for composition in ["local", "github"] {
        let path = dir.path().join("config.toml");
        std::fs::write(&path, configuration(composition)).unwrap();
        let graph = ImportGraph::load(&path, &BuiltinResources).unwrap();
        let catalog = Catalog::resolve(None, &graph).unwrap();
        for &(name, _, _) in ROUTES {
            let mut input = issue(&catalog, name, false);
            let content = json!({
                "kind": "fields",
                "fields": ["z_first", "a_second", "retired"],
                "answers": {
                    "a_second": "Second filed answer.\nKeep its second line.",
                    "z_first": "  First filed answer {{ issue.id }}.\n{% include 'not-a-template' %}\nUnicode: café → ✓\n",
                    "retired": "Historical field still matters.",
                    "unlisted": "Unlisted historical answer."
                }
            });
            let legacy = "  Original legacy body {{ untouched }}.\n{% include 'never-read' %}\n\n";
            for mode in 0..4 {
                input["content"] = content.clone();
                input["description"] = json!("Stale description must not leak.");
                match mode {
                    1 => input["content"] = json!({"kind": "legacy_description", "text": legacy}),
                    2 => {
                        input.as_object_mut().unwrap().remove("content");
                        input["description"] = json!(legacy);
                    }
                    3 => {
                        input["content"].as_object_mut().unwrap().remove("fields");
                    }
                    _ => {}
                }
                for agent in [None, Some("std.agents.researcher")] {
                    let plan = compile_with_overrides(
                        dir.path(),
                        &graph,
                        &catalog,
                        &input,
                        true,
                        Overrides {
                            agent: agent.map(str::to_owned),
                            ..Overrides::default()
                        },
                    )
                    .unwrap();
                    let body = trk_agent::prompt::issue_text(&input);
                    assert!(plan.briefing.contains(&body));
                    let originals = if mode == 1 || mode == 2 {
                        vec![legacy]
                    } else {
                        content["answers"]
                            .as_object()
                            .unwrap()
                            .values()
                            .map(|answer| answer.as_str().unwrap())
                            .collect()
                    };
                    for original in originals {
                        assert_eq!(
                            plan.briefing.matches(original).count(),
                            1,
                            "{composition}/{name}, mode={mode}, agent={agent:?}"
                        );
                    }
                    if mode != 2 {
                        assert!(!plan.briefing.contains("Stale description must not leak."));
                    }
                    assert!(
                        plan.instructions
                            .contains(&format!("# {name} task contract"))
                    );
                    assert!(plan.instructions.contains("## Completion evidence"));
                    if mode == 0 {
                        let mut previous = 0;
                        for label in ["z_first", "a_second", "retired", "unlisted"] {
                            let position = plan.briefing.find(&format!("## {label}\n")).unwrap();
                            assert!(position > previous);
                            previous = position;
                        }
                    }
                    if composition == "local"
                        && name == "optimization"
                        && mode == 0
                        && agent.is_none()
                    {
                        println!(
                            "multiline optimization: briefing={} bytes; filed={} bytes",
                            plan.briefing.len(),
                            body.len()
                        );
                    }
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
            let plan = compile(dir.path(), &graph, &catalog, &input, true).unwrap();
            assert_eq!(plan.type_resource.reference.identity.name, "review");
            assert_eq!(plan.agent.reference.identity.name, "reviewer");
            assert_eq!(plan.workflow.reference.identity.name, "notes");
            assert_eq!(plan.compute.reference.identity.name, compute);
            assert!(plan.landing.is_none());
            assert!(plan.workspace.worktree.is_none());
            assert!(!plan.briefing.contains("pr-merged"));
            assert!(plan.instructions.contains("no merge approval"));
            let error = compile(dir.path(), &graph, &catalog, &input, false).unwrap_err();
            assert!(error.to_string().contains("requires a repository"));
        } else {
            assert!(catalog.composition.is_none());
            assert!(catalog.compute.default.is_none());
            assert!(catalog.bindings.is_empty());
            assert!(catalog.select_type(None).is_err());
        }
    }
}

#[test]
fn overrides_do_not_authorize_unrelated_writes_or_operations() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, configuration("github")).unwrap();
    let graph = ImportGraph::load(&path, &BuiltinResources).unwrap();
    let catalog = Catalog::resolve(None, &graph).unwrap();
    for (role, restriction) in [
        ("trk_config", "no authorized tracker configuration target"),
        ("operator", "does not authorize service operations"),
        ("implementer", "does not authorize implementation"),
    ] {
        let plan = compile_with_overrides(
            dir.path(),
            &graph,
            &catalog,
            &issue(&catalog, "research", false),
            false,
            Overrides {
                agent: Some(format!("std.agents.{role}")),
                ..Overrides::default()
            },
        )
        .unwrap();
        assert!(plan.instructions.contains(restriction));
        assert!(plan.workspace.configuration.is_none());
        assert!(plan.landing.is_none());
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

#[test]
fn difficulty_sizes_compute_without_changing_task_authority_or_delivery() {
    let dir = tempfile::tempdir().unwrap();
    for composition in ["local", "github"] {
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            format!(
                "{}\n[tags]\nincident = 'Record incident evidence.'\nhard = 'Explain difficult decisions.'\nsmall = 'Keep changes focused.'\n",
                configuration(composition)
            ),
        )
        .unwrap();
        let graph = ImportGraph::load(&path, &BuiltinResources).unwrap();
        let catalog = Catalog::resolve(None, &graph).unwrap();
        for (kind, priority, difficulty, profile, model, effort) in [
            ("bug", "P0", Some("small"), "light", "gpt-6.2-sol", "low"),
            (
                "refactor",
                "P3",
                Some("hard"),
                "deep",
                "gpt-6.3-astra",
                "high",
            ),
            ("ops", "P0", Some("small"), "light", "gpt-6.2-sol", "low"),
            ("plan", "P3", Some("hard"), "deep", "gpt-6.3-astra", "high"),
            ("performance", "P0", None, "normal", "gpt-6.2-sol", "medium"),
            (
                "performance",
                "P3",
                Some("standard"),
                "normal",
                "gpt-6.2-sol",
                "medium",
            ),
        ] {
            let mut input = issue(&catalog, kind, false);
            input["difficulty"] = json!(difficulty);
            let ordinary = compile(dir.path(), &graph, &catalog, &input, true).unwrap();
            input["priority"] = json!(priority);
            input["tags"] = json!(["incident", "hard", "small"]);
            let plan = compile(dir.path(), &graph, &catalog, &input, true).unwrap();
            let inspected = plan.inspection();
            assert_eq!(inspected["difficulty"], json!(difficulty));
            assert_eq!(plan.issue["difficulty"], json!(difficulty));
            assert_eq!(plan.compute.reference.identity.name, profile);
            assert_eq!(plan.harness.reference.identity.name, "omp");
            let model = format!("openai-codex/{model}");
            assert_eq!(plan.model.as_deref(), Some(model.as_str()));
            assert!(
                plan.execution
                    .argv
                    .windows(2)
                    .any(|args| args == ["--model", model.as_str()])
            );
            assert_eq!(inspected["reasoning"], effort);
            assert_eq!(
                plan.compute.reference.identity,
                ordinary.compute.reference.identity
            );
            assert_eq!(json!(plan.tools), json!(ordinary.tools));
            assert_eq!(
                plan.agent.reference.identity,
                ordinary.agent.reference.identity
            );
            assert_eq!(
                plan.workflow.reference.identity,
                ordinary.workflow.reference.identity
            );
            assert_eq!(json!(plan.landing_kind), json!(ordinary.landing_kind));
            assert_eq!(plan.fragments.len(), ordinary.fragments.len());
            for (actual, expected) in plan.fragments.iter().zip(&ordinary.fragments) {
                assert_eq!(actual.text, expected.text);
            }
            assert!(
                plan.execution
                    .argv
                    .windows(2)
                    .any(|args| args == ["--thinking", effort])
            );
            let origin = &plan.provenance.compute_selection.last().unwrap().field;
            let expected: Vec<&str> = match difficulty {
                Some(key) => vec!["compositions", "shared", "compute", "by_difficulty", key],
                None => vec!["compositions", "shared", "compute", "default"],
            };
            assert_eq!(origin, &expected);
            match kind {
                "bug" => {
                    assert!(plan.instructions.contains("Reproduce the reported failure"));
                    assert!(plan.instructions.contains("root cause"));
                    assert!(plan.instructions.contains("regression coverage"));
                    assert!(plan.landing.is_some());
                }
                "refactor" => {
                    assert!(plan.instructions.contains("behavior invariants"));
                    assert!(plan.landing.is_some());
                }
                "ops" => {
                    assert!(
                        plan.instructions
                            .contains("Before any destructive or irreversible action")
                    );
                    assert!(
                        plan.instructions
                            .contains("explicit in-session human answer")
                    );
                    assert!(plan.landing.is_none());
                    assert!(plan.workspace.worktree.is_none());
                }
                "plan" => {
                    assert!(
                        plan.instructions
                            .contains("Do not launch sessions or start child work")
                    );
                    assert!(plan.instructions.contains("reuse matching issues"));
                    assert!(plan.landing.is_none());
                    assert!(plan.workspace.worktree.is_none());
                    assert!(!plan.instructions.contains("pr_condition="));
                }
                "performance" => {
                    assert!(plan.instructions.contains("latency, throughput"));
                    assert!(plan.instructions.contains("comparable baseline"));
                    assert!(matches!(
                        (composition, plan.landing_kind),
                        ("local", Some(LandingKind::LocalMerge))
                            | ("github", Some(LandingKind::GithubPr))
                    ));
                }
                _ => unreachable!(),
            }
        }
    }
}

#[test]
fn project_compute_replacements_preserve_other_shipped_difficulty_bindings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        format!(
            "{}\n[compute]\ndefault = \"std.compute.light_pi\"\n[compute.by_difficulty]\nhard = \"std.compute.deep_codex\"\n",
            configuration("github")
        ),
    ).unwrap();
    let graph = ImportGraph::load(&path, &BuiltinResources).unwrap();
    let catalog = Catalog::resolve(None, &graph).unwrap();
    for (difficulty, profile, harness, model) in [
        (None, "light_pi", "pi", "openai-codex/gpt-6.2-sol"),
        (Some("small"), "light", "omp", "openai-codex/gpt-6.2-sol"),
        (
            Some("standard"),
            "normal",
            "omp",
            "openai-codex/gpt-6.2-sol",
        ),
        (Some("hard"), "deep_codex", "codex", "gpt-6.3-astra"),
    ] {
        let mut input = issue(&catalog, "plan", false);
        input["difficulty"] = json!(difficulty);
        let plan = compile(dir.path(), &graph, &catalog, &input, true).unwrap();
        assert_eq!(plan.compute.reference.identity.name, profile);
        assert_eq!(plan.harness.reference.identity.name, harness);
        assert_eq!(plan.model.as_deref(), Some(model));
        assert_eq!(plan.issue["difficulty"], json!(difficulty));
        assert!(plan.landing.is_none());
        let origins = &plan.provenance.compute_selection;
        if difficulty.is_none() || difficulty == Some("hard") {
            assert_eq!(origins.last().unwrap().bundle, graph.root);
            assert!(
                origins.len() >= 2,
                "retain the replaced composition binding"
            );
        } else {
            assert!(matches!(
                origins.last().unwrap().bundle,
                BundleId::Builtin { .. }
            ));
        }
    }
}
