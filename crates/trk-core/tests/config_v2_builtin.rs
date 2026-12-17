use std::fs;
use std::path::{Path, PathBuf};

use trk_core::config_v2::effective::{PromptContent, Resolver};
use trk_core::config_v2::graph::{ImportGraph, ResourceKind};
use trk_core::config_v2::resources::{AssetIdentity, BuiltinResources, BundleId, ResourceProvider};

static PROVIDER: BuiltinResources = BuiltinResources;
const STANDARD: &str = "builtin:standard@1";

#[allow(
    clippy::unwrap_used,
    reason = "Fixture setup failures must fail the test"
)]
fn write(root: &Path, relative: &Path, text: &str) -> PathBuf {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    fs::canonicalize(path).unwrap()
}

fn project(root: &Path, identifier: &str) -> PathBuf {
    write(
        root,
        Path::new("project.toml"),
        &format!("schema = 2\n[imports]\nstd = {identifier:?}\n"),
    )
}

#[test]
fn builtin_provider_supports_only_the_exact_packaged_api() {
    let bundle = PROVIDER.bundle(STANDARD).unwrap();
    assert!(std::ptr::eq(
        bundle,
        BuiltinResources.bundle(STANDARD).unwrap()
    ));
    assert_eq!(bundle.identifier, STANDARD);
    assert_eq!(bundle.manifest, Path::new("bundle.toml"));
    // These identities distinguish source updates from installed binary releases.
    assert!(bundle.version.starts_with("sha256:"));
    assert_eq!(bundle.version.len(), "sha256:".len() + 64);
    assert_eq!(bundle.binary, concat!("trk/", env!("CARGO_PKG_VERSION")));
    assert!(().bundle(STANDARD).is_none());

    let dir = tempfile::tempdir().unwrap();
    for identifier in [
        "builtin:unknown@1",
        "builtin:standard@2",
        "builtin:standard@0",
        "builtin:standard",
        "builtin:standard@01",
        "standard@1",
        "builtin:standard@1 ",
    ] {
        assert!(PROVIDER.bundle(identifier).is_none(), "{identifier}");
    }
    for identifier in ["builtin:unknown@1", "builtin:standard@2"] {
        let path = project(dir.path(), identifier);
        let error = ImportGraph::load(&path, &PROVIDER).unwrap_err();
        assert!(error.message.contains("unavailable builtin API"), "{error}");
        assert!(error.message.contains(identifier), "{error}");
        let origin = error.origin.unwrap();
        assert_eq!(origin.bundle, BundleId::File(path));
        assert_eq!(origin.field, ["imports", "std"]);
    }
}

#[test]
fn packaged_entry_exposes_the_standard_public_resources() {
    let dir = tempfile::tempdir().unwrap();
    let path = project(dir.path(), STANDARD);
    let graph = ImportGraph::load(&path, &PROVIDER).unwrap();
    let bundle = PROVIDER.bundle(STANDARD).unwrap();
    let exports = &graph.manifest(&bundle.identity()).exports;

    macro_rules! public_names {
        ($field:ident, $kind:ident, [$($name:literal),+ $(,)?]) => {
            $(
                assert!(exports.$field.keys().any(|name| name.as_str() == $name), $name);
                let reference = graph.resolve(
                    &graph.root,
                    ResourceKind::$kind,
                    concat!("std.", stringify!($field), ".", $name),
                    &[],
                ).unwrap();
                assert_eq!(reference.identity.kind, ResourceKind::$kind);
                assert!(matches!(
                    &reference.identity.bundle,
                    BundleId::Builtin { identifier, version, binary, .. }
                        if identifier == STANDARD
                            && version == &bundle.version
                            && binary == &bundle.binary
                ));
            )+
        };
    }

    public_names!(compositions, Composition, ["local", "github"]);
    public_names!(
        types,
        Type,
        [
            "change",
            "feature",
            "bug",
            "refactor",
            "optimization",
            "performance",
            "cleanup",
            "research",
            "plan",
            "ops",
            "trk_config",
            "review",
        ]
    );
    public_names!(
        agents,
        Agent,
        [
            "implementer",
            "researcher",
            "planner",
            "operator",
            "trk_config",
            "reviewer",
        ]
    );
    public_names!(
        workflows,
        Workflow,
        [
            "repository_change",
            "notes",
            "service_operation",
            "project_configuration",
        ]
    );
    public_names!(landings, Landing, ["local_merge", "github_pr"]);
    public_names!(
        compute,
        Compute,
        [
            "light",
            "normal",
            "deep",
            "light_codex",
            "normal_codex",
            "deep_codex",
            "light_claude",
            "normal_claude",
            "deep_claude",
            "light_pi",
            "normal_pi",
            "deep_pi",
        ]
    );
    public_names!(
        harnesses,
        Harness,
        ["omp", "claude-code", "codex", "opencode", "pi"]
    );
    public_names!(
        prompts,
        Prompt,
        [
            "change_contract",
            "feature_contract",
            "bug_contract",
            "refactor_contract",
            "optimization_contract",
            "performance_contract",
            "cleanup_contract",
            "research_contract",
            "plan_contract",
            "ops_contract",
            "trk_config_contract",
            "review_contract",
            "tracker_rules",
            "implementer_role",
            "researcher_role",
            "planner_role",
            "operator_role",
            "trk_config_role",
            "reviewer_role",
            "repository_change_workflow",
            "notes_workflow",
            "service_operation_workflow",
            "project_configuration_workflow",
            "local_merge_landing",
            "github_pr_landing",
        ]
    );

    // Required creation fields remain available through the public re-export.
    let resolver = Resolver::new(&graph);
    let bug = graph
        .resolve(&graph.root, ResourceKind::Type, "std.types.bug", &[])
        .unwrap();
    let bug = resolver.issue_type(&bug).unwrap();
    assert_eq!(
        bug.fields
            .unwrap()
            .value
            .iter()
            .map(trk_core::config_v2::Name::as_str)
            .collect::<Vec<_>>(),
        ["how_to_reproduce", "testing_criteria"]
    );

    // Every exported file-backed fragment must actually be present in the binary.
    for name in exports.prompts.keys() {
        let reference = graph
            .resolve(
                &graph.root,
                ResourceKind::Prompt,
                &format!("std.prompts.{}", name.as_str()),
                &[],
            )
            .unwrap();
        let prompt = resolver.prompt(&reference).unwrap();
        if let PromptContent::File { owner, path } = &prompt.content.value {
            let asset = graph.read_asset(owner, path, &[]).unwrap();
            assert!(!asset.text.trim().is_empty(), "{}", name.as_str());
            assert!(matches!(asset.identity, AssetIdentity::Embedded { .. }));
        }
    }
    for private in ["std.catalog.types.bug", "std.contracts.types.bug"] {
        assert!(
            graph
                .resolve(&graph.root, ResourceKind::Type, private, &[])
                .is_err()
        );
    }
    assert!(
        graph
            .resolve(
                &graph.root,
                ResourceKind::Compute,
                "std.compute.standard",
                &[]
            )
            .is_err()
    );
    assert!(
        graph
            .resolve(
                &graph.root,
                ResourceKind::Composition,
                "std.compositions.shared",
                &[]
            )
            .is_err()
    );
}

#[test]
fn packaged_assets_ignore_project_and_cwd_filename_shadows() {
    const CHILD_PROJECT: &str = "TRK_BUILTIN_TEST_PROJECT";
    const SHADOW: &str = "SHADOW: never use files from the consuming project or cwd";
    if let Some(path) = std::env::var_os(CHILD_PROJECT) {
        let graph = ImportGraph::load(Path::new(&path), &PROVIDER).unwrap();
        let reference = graph
            .resolve(
                &graph.root,
                ResourceKind::Prompt,
                "std.prompts.bug_contract",
                &[],
            )
            .unwrap();
        let prompt = Resolver::new(&graph).prompt(&reference).unwrap();
        let PromptContent::File { owner, path } = prompt.content.value else {
            panic!("bug contract must be a bundled template");
        };
        let asset = graph.read_asset(&owner, &path, &[]).unwrap();
        assert!(asset.text.contains("Record the root cause"));
        assert!(matches!(asset.identity, AssetIdentity::Embedded { .. }));
        let loader = graph.asset_loader(&owner, &[]);
        let include = loader("prompts/roles/tracker_rules.md.j2").unwrap();
        assert!(!include.text.contains(SHADOW));
        assert!(matches!(include.identity, AssetIdentity::Embedded { .. }));
        let error = loader("prompts/contracts/not-packaged.md.j2").unwrap_err();
        assert!(error.message.contains("embedded bundle"), "{error}");
        assert!(error.message.contains("not-packaged.md.j2"), "{error}");
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let project_dir = dir.path().join("project");
    let cwd = dir.path().join("unrelated-cwd");
    for root in [&project_dir, &cwd] {
        for relative in PROVIDER.bundle(STANDARD).unwrap().files.keys() {
            write(root, relative, SHADOW);
            write(root, Path::new(relative.file_name().unwrap()), SHADOW);
        }
        write(
            root,
            Path::new("prompts/contracts/not-packaged.md.j2"),
            SHADOW,
        );
    }
    let entry = project(&project_dir, STANDARD);
    // A child isolates cwd changes from the parallel test harness and has no
    // source checkout or project template fallback available in its cwd.
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "packaged_assets_ignore_project_and_cwd_filename_shadows",
            "--nocapture",
        ])
        .current_dir(&cwd)
        .env(CHILD_PROJECT, &entry)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn packaged_pr_policy_survives_imported_handler_and_display_overrides() {
    use trk_core::config_v2::gates::{GateCompletionPolicy, GateFactType};

    let dir = tempfile::tempdir().unwrap();
    let path = write(
        dir.path(),
        Path::new("project.toml"),
        r#"schema = 2
[imports]
std = "builtin:standard@1"
[gates.display]
extends = "std.gates.pr-merged"
display = { fields = [], link_hosts = ["github.corp.example"] }
[gates.handler]
extends = "gates.display"
handler = { kind = "executable", argv = ["./observer"], protocol = "gate-v1" }
[gates.strict]
extends = "gates.handler"
completion_policy = "strict_ancestry"
"#,
    );
    let graph = ImportGraph::load(&path, &PROVIDER).unwrap();
    let resolver = Resolver::new(&graph);
    let mut standard_policy_origin = None;
    for (name, expected, origins) in [
        ("std.gates.pr-merged", GateCompletionPolicy::PrLevel, 1),
        ("gates.display", GateCompletionPolicy::PrLevel, 1),
        ("gates.handler", GateCompletionPolicy::PrLevel, 1),
        ("gates.strict", GateCompletionPolicy::StrictAncestry, 2),
    ] {
        let reference = graph
            .resolve(&graph.root, ResourceKind::Gate, name, &[])
            .unwrap();
        let gate = resolver.gate(&reference).unwrap();
        let policy = gate.completion_policy.as_ref().unwrap();
        assert_eq!(policy.value, expected, "{name}");
        assert_eq!(policy.origins.len(), origins, "{name}");
        if let Some(origin) = &standard_policy_origin {
            assert_eq!(&policy.origins[0], origin, "{name}");
        } else {
            standard_policy_origin = Some(policy.origins[0].clone());
            assert_ne!(policy.origins[0].bundle, graph.root);
            assert_eq!(
                policy.origins[0].field,
                ["gates", "pr_merged", "completion_policy"]
            );
            let receipt = gate.receipt.as_ref().unwrap();
            let display = gate.display.as_ref().unwrap();
            for (field, kind) in [
                ("accepted_oid", GateFactType::String),
                ("head_changed", GateFactType::Boolean),
                ("completion_policy", GateFactType::String),
            ] {
                assert_eq!(
                    receipt
                        .value
                        .evidence
                        .iter()
                        .find(|(name, _)| name.as_str() == field)
                        .map(|(_, kind)| *kind),
                    Some(kind),
                );
                assert_eq!(
                    display
                        .value
                        .fields
                        .iter()
                        .find(|item| item.key.as_str() == field)
                        .map(|item| item.kind),
                    Some(kind),
                );
            }
        }
        if name == "gates.strict" {
            assert_eq!(policy.origins[1].bundle, graph.root);
            assert_eq!(
                policy.origins[1].field,
                ["gates", "strict", "completion_policy"]
            );
        }
        if name != "std.gates.pr-merged" {
            assert_eq!(
                gate.display.as_ref().unwrap().value.link_hosts,
                ["github.corp.example"]
            );
        }
    }
}
