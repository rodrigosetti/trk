#![allow(
    clippy::unwrap_used,
    reason = "Test helpers require valid configuration fixtures"
)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use trk_core::config_v2::graph::{BundleId, GraphError, ImportGraph, ResourceKind, SourceLocation};
use trk_core::config_v2::resources::{AssetIdentity, EmbeddedBundle, ResourceProvider};

struct Fixture {
    dir: TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn write(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.dir.path().join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        fs::canonicalize(path).unwrap()
    }
}

fn file_id(path: &Path) -> BundleId {
    BundleId::File(fs::canonicalize(path).unwrap())
}

#[allow(
    clippy::panic,
    reason = "Unexpected success must report the offending fixture path"
)]
fn load_error(path: &Path, provider: &dyn ResourceProvider) -> GraphError {
    match ImportGraph::load(path, provider) {
        Ok(_) => panic!("unexpectedly loaded {}", path.display()),
        Err(error) => error,
    }
}

fn assert_token(location: &SourceLocation, source: &str, token: &str) {
    assert_eq!(&source[location.span.clone()], token);
    let prefix = &source[..location.span.start];
    assert_eq!(
        location.line,
        prefix.bytes().filter(|b| *b == b'\n').count() + 1
    );
    let line_start = prefix.rfind('\n').map_or(0, |offset| offset + 1);
    assert_eq!(
        location.column,
        source[line_start..location.span.start].chars().count() + 1
    );
}

fn assert_field(location: &SourceLocation, bundle: &BundleId, field: &[&str]) {
    assert_eq!(&location.bundle, bundle);
    assert_eq!(
        location.field,
        field
            .iter()
            .map(|part| (*part).to_owned())
            .collect::<Vec<_>>()
    );
}

#[test]
fn entry_paths_must_be_absolute() {
    let fixture = Fixture::new();
    let path = fixture.write("config.toml", "schema = 2\n");
    assert_eq!(ImportGraph::load(&path, &()).unwrap().root, file_id(&path));
    let error = load_error(Path::new("config.toml"), &());
    assert!(error.message.contains("absolute"), "{error}");
    assert!(error.origin.is_none());
    assert_eq!(
        error.import_chain,
        [] as [trk_core::config_v2::graph::ImportHop; 0]
    );
}

#[test]
fn nested_imports_are_manifest_relative_in_a_real_linked_worktree_from_other_cwd() {
    let fixture = Fixture::new();
    let checkout = fixture.dir.path().join("checkout");
    fs::create_dir_all(&checkout).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(&checkout)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                "-c",
                "user.name=Graph Test",
                "-c",
                "user.email=graph@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "--quiet"]);
    git(&["commit", "--quiet", "--allow-empty", "-m", "fixture"]);
    git(&[
        "worktree",
        "add",
        "--quiet",
        "-b",
        "issue",
        ".trk/worktrees/issue",
    ]);
    let root_text = r#"schema = 2
use = "team.compositions.review"
[imports]
team = "../../../../dependencies/team.toml"
"#;
    let team_text = r#"schema = 2
[imports]
base = "./nested/base.toml"
[exports.compositions]
review = "base.compositions.review"
"#;
    let root = fixture.write("checkout/.trk/worktrees/issue/config.toml", root_text);
    let team = fixture.write("dependencies/team.toml", team_text);
    let base = fixture.write(
        "dependencies/nested/base.toml",
        "schema = 2\n[exports.compositions]\nreview = \"compositions.review\"\n[compositions.review]\n",
    );
    let cwd = std::env::current_dir().unwrap();
    assert!(!root.starts_with(&cwd));
    let graph = ImportGraph::load(&root, &()).unwrap();
    let resolved = graph
        .resolve(
            &graph.root,
            ResourceKind::Composition,
            "team.compositions.review",
            &["use"],
        )
        .unwrap();
    assert_eq!(resolved.identity.bundle, file_id(&base));
    assert_eq!(resolved.identity.name, "review");
    assert_eq!(resolved.import_chain.len(), 2);
    let first = &resolved.import_chain[0];
    assert_eq!(first.alias, "team");
    assert_eq!(first.target, file_id(&team));
    assert_field(&first.origin, &file_id(&root), &["imports", "team"]);
    assert_token(
        &first.origin,
        root_text,
        "\"../../../../dependencies/team.toml\"",
    );
    let second = &resolved.import_chain[1];
    assert_eq!(second.alias, "base");
    assert_eq!(second.target, file_id(&base));
    assert_field(&second.origin, &file_id(&team), &["imports", "base"]);
    assert_token(&second.origin, team_text, "\"./nested/base.toml\"");
    assert_eq!(std::env::current_dir().unwrap(), cwd);
}

#[test]
fn absolute_imports_and_duplicate_aliases_preserve_one_canonical_bundle_identity() {
    let fixture = Fixture::new();
    let dependency = fixture.write(
        "outside/library.toml",
        "schema = 2\n[exports.agents]\nworker = \"agents.worker\"\n[agents.worker]\n",
    );
    fs::create_dir_all(fixture.dir.path().join("outside/unused")).unwrap();
    let root_text = format!(
        "schema = 2\n[imports]\nabsolute = {}\nrelative = \"../outside/unused/../library.toml\"\n",
        serde_json::to_string(dependency.to_str().unwrap()).unwrap(),
    );
    let root = fixture.write("project/config.toml", &root_text);
    let graph = ImportGraph::load(&root, &()).unwrap();
    let mut identities = Vec::new();
    for alias in ["absolute", "relative"] {
        let reference = format!("{alias}.agents.worker");
        let resolved = graph
            .resolve(&graph.root, ResourceKind::Agent, &reference, &[])
            .unwrap();
        assert_eq!(resolved.identity.bundle, file_id(&dependency));
        assert_eq!(resolved.identity.name, "worker");
        assert_eq!(resolved.import_chain.len(), 1);
        assert_eq!(resolved.import_chain[0].alias, alias);
        identities.push(resolved.identity.bundle);
    }
    assert_eq!(identities[0], identities[1]);
    assert_eq!(graph.manifest(&identities[0]).agents.len(), 1);
}

#[test]
fn canonical_parent_path_cycles_report_every_import_hop() {
    let fixture = Fixture::new();
    let root_text = "schema = 2\n[imports]\nfirst = \"./nested/one.toml\"\n";
    let one_text = "schema = 2\n[imports]\nsecond = \"./two.toml\"\n";
    let two_text = "schema = 2\n[imports]\nback = \"../unused/../root.toml\"\n";
    let root = fixture.write("root.toml", root_text);
    let one = fixture.write("nested/one.toml", one_text);
    let two = fixture.write("nested/two.toml", two_text);
    fs::create_dir_all(fixture.dir.path().join("unused")).unwrap();
    let error = load_error(&root, &());
    assert!(error.message.contains("cycle"), "{error}");
    assert_eq!(error.import_chain.len(), 3);
    for (hop, (alias, spelling, origin, target, source)) in error.import_chain.iter().zip([
        ("first", "./nested/one.toml", &root, &one, root_text),
        ("second", "./two.toml", &one, &two, one_text),
        ("back", "../unused/../root.toml", &two, &root, two_text),
    ]) {
        assert_eq!(hop.alias, alias);
        assert_eq!(hop.spelling, spelling);
        assert_eq!(hop.target, file_id(target));
        assert_field(&hop.origin, &file_id(origin), &["imports", alias]);
        assert_token(
            &hop.origin,
            source,
            &serde_json::to_string(spelling).unwrap(),
        );
    }
    let origin = error.origin.as_ref().unwrap();
    assert_field(origin, &file_id(&two), &["imports", "back"]);
    assert_token(origin, two_text, "\"../unused/../root.toml\"");
}

#[cfg(unix)]
#[test]
fn symlink_cycles_use_realpath_identity_without_losing_the_spelled_hop() {
    let fixture = Fixture::new();
    let root_text = "schema = 2\n[imports]\nchild = \"./child.toml\"\n";
    let child_text = "schema = 2\n[imports]\nback = \"./root-link.toml\"\n";
    let root = fixture.write("root.toml", root_text);
    let child = fixture.write("child.toml", child_text);
    std::os::unix::fs::symlink(&root, fixture.dir.path().join("root-link.toml")).unwrap();
    let error = load_error(&root, &());
    assert!(error.message.contains("cycle"), "{error}");
    assert_eq!(error.import_chain.len(), 2);
    assert_eq!(error.import_chain[0].target, file_id(&child));
    assert_eq!(error.import_chain[1].target, file_id(&root));
    assert_eq!(error.import_chain[1].spelling, "./root-link.toml");
    assert_field(
        &error.import_chain[1].origin,
        &file_id(&child),
        &["imports", "back"],
    );
    assert_token(
        &error.import_chain[1].origin,
        child_text,
        "\"./root-link.toml\"",
    );
}

#[test]
fn equal_resource_names_in_different_bundles_and_kinds_never_flatten() {
    let fixture = Fixture::new();
    let bundle_text = r#"schema = 2
[exports.compositions]
same = "compositions.same"
[exports.types]
same = "types.same"
[exports.agents]
same = "agents.same"
[exports.compute]
same = "compute.same"
[exports.harnesses]
same = "harnesses.same"
[exports.workflows]
same = "workflows.same"
[exports.landings]
same = "landings.same"
[exports.prompts]
same = "prompts.same"
[compositions.same]
[types.same]
[agents.same]
[compute.profiles.same]
[harnesses.same]
[workflows.same]
[landings.same]
[prompts.same]
source = "inline"
text = "same name, distinct resource"
"#;
    let left = fixture.write("left.toml", bundle_text);
    let right = fixture.write("right.toml", bundle_text);
    let root = fixture.write(
        "root.toml",
        "schema = 2\n[imports]\nleft = \"./left.toml\"\nright = \"./right.toml\"\n[agents.same]\n",
    );
    let graph = ImportGraph::load(&root, &()).unwrap();
    for (alias, path) in [("left", &left), ("right", &right)] {
        for (namespace, kind) in [
            ("compositions", ResourceKind::Composition),
            ("types", ResourceKind::Type),
            ("agents", ResourceKind::Agent),
            ("compute", ResourceKind::Compute),
            ("harnesses", ResourceKind::Harness),
            ("workflows", ResourceKind::Workflow),
            ("landings", ResourceKind::Landing),
            ("prompts", ResourceKind::Prompt),
        ] {
            let reference = format!("{alias}.{namespace}.same");
            let resolved = graph.resolve(&graph.root, kind, &reference, &[]).unwrap();
            assert_eq!(resolved.identity.bundle, file_id(path));
            assert_eq!(resolved.identity.kind, kind);
            assert_eq!(resolved.identity.name, "same");
        }
    }
    let local = graph
        .resolve(&graph.root, ResourceKind::Agent, "agents.same", &[])
        .unwrap();
    assert_eq!(local.identity.bundle, graph.root);
    assert_eq!(
        local.import_chain,
        [] as [trk_core::config_v2::graph::ImportHop; 0]
    );
}

#[test]
fn only_explicit_typed_reexports_expose_transitive_resources() {
    let fixture = Fixture::new();
    let core_text = r#"schema = 2
[exports.agents]
public = "agents.original"
[agents.original]
[agents.private]
"#;
    let wrapper_text = r#"schema = 2
[imports]
core = "./core.toml"
[exports.agents]
renamed = "core.agents.public"
[agents.private]
"#;
    let root_text = r#"schema = 2
[imports]
wrapper = "./wrapper.toml"
[agents.local]
extends = "wrapper.agents.renamed"
"#;
    let root = fixture.write("root.toml", root_text);
    let wrapper = fixture.write("wrapper.toml", wrapper_text);
    let core = fixture.write("core.toml", core_text);
    let graph = ImportGraph::load(&root, &()).unwrap();
    let field = ["agents", "local", "extends"];
    let resolved = graph
        .resolve(
            &graph.root,
            ResourceKind::Agent,
            "wrapper.agents.renamed",
            &field,
        )
        .unwrap();
    assert_eq!(resolved.identity.bundle, file_id(&core));
    assert_eq!(resolved.identity.name, "original");
    assert_field(&resolved.origin, &graph.root, &field);
    assert_token(&resolved.origin, root_text, "\"wrapper.agents.renamed\"");
    assert_eq!(resolved.import_chain.len(), 2);
    assert_eq!(resolved.import_chain[0].target, file_id(&wrapper));
    assert_eq!(resolved.import_chain[1].target, file_id(&core));
    assert_token(
        &resolved.import_chain[0].origin,
        root_text,
        "\"./wrapper.toml\"",
    );
    assert_token(
        &resolved.import_chain[1].origin,
        wrapper_text,
        "\"./core.toml\"",
    );
    assert_eq!(resolved.exports.len(), 2);
    let wrapper_export = resolved
        .exports
        .iter()
        .find(|location| location.bundle == file_id(&wrapper))
        .unwrap();
    assert_field(
        wrapper_export,
        &file_id(&wrapper),
        &["exports", "agents", "renamed"],
    );
    assert_token(wrapper_export, wrapper_text, "\"core.agents.public\"");
    let core_export = resolved
        .exports
        .iter()
        .find(|location| location.bundle == file_id(&core))
        .unwrap();
    assert_token(core_export, core_text, "\"agents.original\"");
    for reference in [
        "wrapper.agents.private",
        "wrapper.agents.original",
        "wrapper.core.agents.public",
    ] {
        let error = graph
            .resolve(&graph.root, ResourceKind::Agent, reference, &field)
            .unwrap_err();
        assert_field(error.origin.as_ref().unwrap(), &graph.root, &field);
        assert_token(
            error.origin.as_ref().unwrap(),
            root_text,
            "\"wrapper.agents.renamed\"",
        );
    }
    let private = graph
        .resolve(&file_id(&core), ResourceKind::Agent, "agents.private", &[])
        .unwrap();
    assert_eq!(private.identity.bundle, file_id(&core));
    assert_eq!(
        private.exports,
        [] as [trk_core::config_v2::graph::SourceLocation; 0]
    );
    assert_eq!(
        private.import_chain,
        [] as [trk_core::config_v2::graph::ImportHop; 0]
    );
}

#[test]
fn wrong_kinds_and_malformed_references_are_rejected_at_the_referring_field() {
    let fixture = Fixture::new();
    let text = "schema = 2\n[agents.worker]\nextends = \"agents.worker\"\n[types.worker]\n";
    let root = fixture.write("root.toml", text);
    let graph = ImportGraph::load(&root, &()).unwrap();
    for reference in [
        "types.worker",
        "agents",
        "agents.worker.extra",
        "other.agents.worker",
        "agents.bad/name",
    ] {
        let error = graph
            .resolve(
                &graph.root,
                ResourceKind::Agent,
                reference,
                &["agents", "worker", "extends"],
            )
            .unwrap_err();
        assert_field(
            error.origin.as_ref().unwrap(),
            &graph.root,
            &["agents", "worker", "extends"],
        );
        assert_token(error.origin.as_ref().unwrap(), text, "\"agents.worker\"");
        assert_ne!(error.message, "");
    }
}

#[test]
fn loading_validates_exports_but_leaves_other_resource_references_for_consumers() {
    let fixture = Fixture::new();
    let root = fixture.write(
        "root.toml",
        "schema = 2\nuse = \"compositions.missing\"\n[agents.worker]\nextends = \"agents.missing\"\n",
    );
    let graph = ImportGraph::load(&root, &()).unwrap();
    assert!(
        graph
            .resolve(
                &graph.root,
                ResourceKind::Composition,
                "compositions.missing",
                &["use"]
            )
            .is_err()
    );
    let text = "schema = 2\n[exports.agents]\npublic = \"agents.missing\"\n";
    let bad_export = fixture.write("bad-export.toml", text);
    let error = load_error(&bad_export, &());
    assert_field(
        error.origin.as_ref().unwrap(),
        &file_id(&bad_export),
        &["exports", "agents", "public"],
    );
    assert_token(error.origin.as_ref().unwrap(), text, "\"agents.missing\"");
}

#[test]
fn missing_import_diagnostics_point_to_the_import_value() {
    let fixture = Fixture::new();
    let text = "schema = 2\n[imports]\n\"missing\" = './absent.toml'\n";
    let root = fixture.write("root.toml", text);
    let error = load_error(&root, &());
    let origin = error.origin.as_ref().unwrap();
    assert_field(origin, &file_id(&root), &["imports", "missing"]);
    assert_token(origin, text, "'./absent.toml'");
    assert!(error.to_string().contains("absent.toml"), "{error}");
}

#[test]
fn forbidden_import_syntax_retains_the_original_import_origin() {
    let fixture = Fixture::new();
    for spelling in [
        "https://example.invalid/bundle.toml",
        "~/bundle.toml",
        "$HOME/bundle.toml",
        "$(command).toml",
        "./*.toml",
        "directory/",
        "builtin:standard",
        "builtin:standard@0",
    ] {
        let token = serde_json::to_string(spelling).unwrap();
        let text = format!("schema = 2\n[imports]\nblocked = {token}\n");
        let root = fixture.write("root.toml", &text);
        let error = load_error(&root, &());
        let origin = error.origin.as_ref().unwrap();
        assert_eq!(origin.bundle, file_id(&root));
        assert_token(origin, &text, &token);
        assert_eq!(
            error.import_chain,
            [] as [trk_core::config_v2::graph::ImportHop; 0]
        );
    }
}

#[test]
fn imported_parse_errors_retain_the_leaf_source_and_complete_chain() {
    let fixture = Fixture::new();
    let root_text = "schema = 2\n[imports]\nfirst = \"./one.toml\"\n";
    let one_text = "schema = 2\n[imports]\nsecond = \"./bad.toml\"\n";
    let bad_text = "schema = 2\n[agents.broken]\nunknown_key = true\n";
    let root = fixture.write("root.toml", root_text);
    let one = fixture.write("one.toml", one_text);
    let bad = fixture.write("bad.toml", bad_text);
    let error = load_error(&root, &());
    let origin = error.origin.as_ref().unwrap();
    assert_eq!(origin.bundle, file_id(&bad));
    assert_eq!(origin.line, 3);
    assert!(bad_text[origin.span.clone()].contains("unknown_key"));
    assert_eq!(error.import_chain.len(), 2);
    assert_eq!(error.import_chain[0].target, file_id(&one));
    assert_eq!(error.import_chain[1].target, file_id(&bad));
    assert_token(&error.import_chain[0].origin, root_text, "\"./one.toml\"");
    assert_token(&error.import_chain[1].origin, one_text, "\"./bad.toml\"");
    let diagnostic = error.to_string();
    assert!(diagnostic.contains("unknown_key"), "{diagnostic}");
    assert!(diagnostic.contains("first"), "{diagnostic}");
    assert!(diagnostic.contains("second"), "{diagnostic}");
}

#[test]
fn source_locations_follow_toml_keys_inline_tables_and_array_elements() {
    let fixture = Fixture::new();
    let cases: &[(&str, &[&str], &str, &str)] = &[
        (
            "schema = 2\n[\"agents\".\"worker\"]\n\"extends\" = 'agents.missing'\n",
            &["agents", "worker", "extends"],
            "agents.missing",
            "'agents.missing'",
        ),
        (
            "schema = 2\n\"agents\".\"worker\".\"extends\" = \"agents.missing\"\n",
            &["agents", "worker", "extends"],
            "agents.missing",
            "\"agents.missing\"",
        ),
        (
            "schema = 2\nagents = { worker = { extends = \"agents.missing\" } }\n",
            &["agents", "worker", "extends"],
            "agents.missing",
            "\"agents.missing\"",
        ),
        (
            "schema = 2\n[agents.worker]\ninstructions = [\"prompts.first\", 'prompts.second']\n",
            &["agents", "worker", "instructions", "1"],
            "prompts.second",
            "'prompts.second'",
        ),
    ];
    for (text, field, reference, token) in cases {
        let root = fixture.write("root.toml", text);
        let graph = ImportGraph::load(&root, &()).unwrap();
        let location = graph.location(&graph.root, field);
        assert_field(&location, &graph.root, field);
        assert_token(&location, text, token);
        let kind = if reference.starts_with("prompts.") {
            ResourceKind::Prompt
        } else {
            ResourceKind::Agent
        };
        let error = graph
            .resolve(&graph.root, kind, reference, field)
            .unwrap_err();
        assert_token(error.origin.as_ref().unwrap(), text, token);
        assert_field(error.origin.as_ref().unwrap(), &graph.root, field);
    }
}

fn embedded(identifier: &str, manifest_text: &str) -> EmbeddedBundle {
    EmbeddedBundle {
        identifier: identifier.to_owned(),
        version: "9.4.2".to_owned(),
        binary: "test-trk-binary".to_owned(),
        manifest: PathBuf::from("bundles/standard/config.toml"),
        files: BTreeMap::from([(
            PathBuf::from("bundles/standard/config.toml"),
            manifest_text.to_owned(),
        )]),
    }
}

fn builtin_id(bundle: &EmbeddedBundle, manifest: &str) -> BundleId {
    BundleId::Builtin {
        identifier: bundle.identifier.clone(),
        version: bundle.version.clone(),
        binary: bundle.binary.clone(),
        manifest: PathBuf::from(manifest),
    }
}

#[test]
fn builtin_lookup_requires_the_exact_api_identifier_without_version_fallback() {
    let fixture = Fixture::new();
    let bundle = embedded("builtin:standard@1", "schema = 2\n");
    let providers = BTreeMap::from([("builtin:standard@1".to_owned(), bundle)]);
    for (spelling, provider) in [
        ("builtin:missing@1", &providers as &dyn ResourceProvider),
        ("builtin:standard@2", &providers as &dyn ResourceProvider),
        ("builtin:standard@1", &() as &dyn ResourceProvider),
    ] {
        let text = format!("schema = 2\n[imports]\nstd = \"{spelling}\"\n");
        let root = fixture.write("root.toml", &text);
        let error = load_error(&root, provider);
        let origin = error.origin.as_ref().unwrap();
        assert_field(origin, &file_id(&root), &["imports", "std"]);
        assert_token(origin, &text, &format!("\"{spelling}\""));
        assert!(error.to_string().contains(spelling), "{error}");
    }
}

#[test]
fn builtin_relative_imports_and_assets_stay_in_the_embedded_context() {
    let fixture = Fixture::new();
    let builtin_text = "schema = 2\n[imports]\nhelper = \"./nested/helper.toml\"\n[exports.prompts]\npublic = \"helper.prompts.public\"\n";
    let helper_text = "schema = 2\n[exports.prompts]\npublic = \"prompts.original\"\n[prompts.original]\nsource = \"file\"\npath = \"./message.txt\"\n";
    let mut bundle = embedded("builtin:standard@1", builtin_text);
    bundle.files.insert(
        PathBuf::from("bundles/standard/nested/helper.toml"),
        helper_text.to_owned(),
    );
    bundle.files.insert(
        PathBuf::from("bundles/standard/nested/message.txt"),
        "embedded message".to_owned(),
    );
    let expected_bundle = builtin_id(&bundle, "bundles/standard/nested/helper.toml");
    let asset_bundle = bundle.identity();
    let providers = BTreeMap::from([("builtin:standard@1".to_owned(), bundle)]);
    // A same-spelled host asset must never shadow an embedded file.
    fixture.write("nested/message.txt", "host message");
    let root = fixture.write(
        "root.toml",
        "schema = 2\n[imports]\nstd = \"builtin:standard@1\"\n",
    );
    let graph = ImportGraph::load(&root, &providers).unwrap();
    let resolved = graph
        .resolve(&graph.root, ResourceKind::Prompt, "std.prompts.public", &[])
        .unwrap();
    assert_eq!(resolved.identity.bundle, expected_bundle);
    assert_eq!(resolved.identity.name, "original");
    assert_eq!(resolved.import_chain.len(), 2);
    assert_token(
        &resolved.import_chain[1].origin,
        builtin_text,
        "\"./nested/helper.toml\"",
    );
    let asset = graph
        .read_asset(
            &resolved.identity.bundle,
            "./message.txt",
            &["prompts", "original", "path"],
        )
        .unwrap();
    assert_eq!(asset.text, "embedded message");
    match asset.identity {
        AssetIdentity::Embedded { bundle, path } => {
            assert_eq!(bundle, asset_bundle);
            assert_eq!(path, PathBuf::from("bundles/standard/nested/message.txt"));
        }
        AssetIdentity::File(path) => panic!("embedded asset escaped to {}", path.display()),
    }
}

#[test]
fn embedded_imports_reject_host_paths_bare_paths_and_tree_escapes_with_origins() {
    let fixture = Fixture::new();
    let host = fixture.write("host.toml", "schema = 2\n");
    let root = fixture.write(
        "root.toml",
        "schema = 2\n[imports]\nstd = \"builtin:standard@1\"\n",
    );
    for spelling in [
        host.to_str().unwrap(),
        "helper.toml",
        "../../../outside.toml",
        "./missing.toml",
    ] {
        let token = serde_json::to_string(spelling).unwrap();
        let text = format!("schema = 2\n[imports]\nblocked = {token}\n");
        let bundle = embedded("builtin:standard@1", &text);
        let expected = bundle.identity();
        let providers = BTreeMap::from([("builtin:standard@1".to_owned(), bundle)]);
        let error = load_error(&root, &providers);
        let origin = error.origin.as_ref().unwrap();
        assert_field(origin, &expected, &["imports", "blocked"]);
        assert_token(origin, &text, &token);
        assert_eq!(error.import_chain.len(), 1);
        assert_eq!(error.import_chain[0].target, expected);
    }
}

#[test]
fn file_assets_are_anchored_to_the_declaring_manifest_and_report_the_referring_field() {
    let fixture = Fixture::new();
    let text = "schema = 2\n[exports.prompts]\npublic = \"prompts.file\"\n[prompts.file]\nsource = \"file\"\npath = \"./message.txt\"\n";
    let dependency = fixture.write("library/config.toml", text);
    let asset_path = fixture.write("library/message.txt", "library message");
    fixture.write("message.txt", "root message");
    let root = fixture.write(
        "root.toml",
        "schema = 2\n[imports]\nlib = \"./library/config.toml\"\n",
    );
    let graph = ImportGraph::load(&root, &()).unwrap();
    let field = ["prompts", "file", "path"];
    let asset = graph
        .read_asset(&file_id(&dependency), "./message.txt", &field)
        .unwrap();
    assert_eq!(asset.text, "library message");
    match asset.identity {
        AssetIdentity::File(path) => assert_eq!(path, asset_path),
        AssetIdentity::Embedded { .. } => panic!("filesystem prompt became embedded"),
    }
    let error = graph
        .read_asset(&file_id(&dependency), "../message.txt", &field)
        .unwrap_err();
    assert_field(
        error.origin.as_ref().unwrap(),
        &file_id(&dependency),
        &field,
    );
    assert_token(error.origin.as_ref().unwrap(), text, "\"./message.txt\"");
}

#[test]
fn definition_table_locations_retain_the_original_declaration_not_a_same_named_value() {
    let fixture = Fixture::new();
    let text = r#"schema = 2
[types.worker]
description = "not the agent"
["agents"."worker"]
description = "agent declaration"
[agents.other]
description = "not the worker"
"#;
    let root = fixture.write("root.toml", text);
    let graph = ImportGraph::load(&root, &()).unwrap();
    let location = graph.location(&graph.root, &["agents", "worker"]);
    assert_field(&location, &graph.root, &["agents", "worker"]);
    let declaration = &text[location.span.clone()];
    assert!(declaration.contains("agent declaration"), "{declaration}");
    assert!(!declaration.contains("not the agent"), "{declaration}");
    assert!(!declaration.contains("not the worker"), "{declaration}");
    assert_eq!(location.line, 4);
}

#[test]
fn reexports_cannot_publish_an_imported_private_definition() {
    let fixture = Fixture::new();
    let root_text = "schema = 2\n[imports]\nwrapper = \"./wrapper.toml\"\n";
    let wrapper_text = "schema = 2\n[imports]\ncore = \"./core.toml\"\n[exports.agents]\nleak = \"core.agents.private\"\n";
    let root = fixture.write("root.toml", root_text);
    let wrapper = fixture.write("wrapper.toml", wrapper_text);
    let core = fixture.write("core.toml", "schema = 2\n[agents.private]\n");
    let error = load_error(&root, &());
    let origin = error.origin.as_ref().unwrap();
    assert_field(origin, &file_id(&wrapper), &["exports", "agents", "leak"]);
    assert_token(origin, wrapper_text, "\"core.agents.private\"");
    assert_eq!(error.import_chain.len(), 2);
    assert_eq!(error.import_chain[0].target, file_id(&wrapper));
    assert_eq!(error.import_chain[1].target, file_id(&core));
    assert_token(
        &error.import_chain[0].origin,
        root_text,
        "\"./wrapper.toml\"",
    );
    assert_token(
        &error.import_chain[1].origin,
        wrapper_text,
        "\"./core.toml\"",
    );
}

#[cfg(unix)]
#[test]
fn symlinked_declaring_manifests_anchor_imports_at_the_real_file() {
    let fixture = Fixture::new();
    let real = fixture.write("real/bundle.toml", "schema = 2\n[imports]\nchild = './child.toml'\n[exports.agents]\nworker = 'child.agents.worker'\n");
    let child = fixture.write(
        "real/child.toml",
        "schema = 2\n[exports.agents]\nworker = 'agents.worker'\n[agents.worker]\n",
    );
    fixture.write("links/child.toml", "schema = 2\n[agents.wrong]\n");
    std::os::unix::fs::symlink(&real, fixture.dir.path().join("links/bundle.toml")).unwrap();
    let root = fixture.write(
        "root.toml",
        "schema = 2\n[imports]\nlinked = './links/bundle.toml'\n",
    );
    let graph = ImportGraph::load(&root, &()).unwrap();
    let resolved = graph
        .resolve(
            &graph.root,
            ResourceKind::Agent,
            "linked.agents.worker",
            &[],
        )
        .unwrap();
    assert_eq!(resolved.identity.bundle, file_id(&child));
    assert_eq!(resolved.import_chain[0].target, file_id(&real));
}

#[test]
fn public_resources_resolve_private_dependencies_in_the_original_owner() {
    let fixture = Fixture::new();
    let library = fixture.write("library.toml", "schema = 2\n[exports.agents]\nworker = 'agents.internal'\n[agents.internal]\ninstructions = ['prompts.private']\n[prompts.private]\nsource = 'inline'\ntext = 'library guidance'\n");
    let root = fixture.write("root.toml", "schema = 2\n[imports]\nlib = './library.toml'\n[prompts.private]\nsource = 'inline'\ntext = 'must not shadow library'\n");
    let graph = ImportGraph::load(&root, &()).unwrap();
    let agent = graph
        .resolve(&graph.root, ResourceKind::Agent, "lib.agents.worker", &[])
        .unwrap();
    let prompt = graph
        .resolve(
            &agent.identity.bundle,
            ResourceKind::Prompt,
            "prompts.private",
            &["agents", "internal", "instructions", "0"],
        )
        .unwrap();
    assert_eq!(prompt.identity.bundle, file_id(&library));
    assert!(
        graph
            .resolve(
                &graph.root,
                ResourceKind::Prompt,
                "lib.prompts.private",
                &[]
            )
            .is_err()
    );
    assert_token(
        &prompt.origin,
        graph.source(&prompt.identity.bundle),
        "'prompts.private'",
    );
}

#[test]
fn embedded_import_cycles_use_normalized_manifest_identity() {
    let fixture = Fixture::new();
    let text = "schema = 2\n[imports]\nback = './unused/../config.toml'\n";
    let bundle = embedded("builtin:standard@1", text);
    let expected = bundle.identity();
    let provider = BTreeMap::from([("builtin:standard@1".to_owned(), bundle)]);
    let root = fixture.write(
        "root.toml",
        "schema = 2\n[imports]\nstd = 'builtin:standard@1'\n",
    );
    let error = load_error(&root, &provider);
    assert!(error.message.contains("cycle"), "{error}");
    assert_eq!(error.import_chain.len(), 2);
    assert_eq!(error.import_chain[1].target, expected);
    assert_token(
        error.origin.as_ref().unwrap(),
        text,
        "'./unused/../config.toml'",
    );
}

#[test]
fn prospective_roots_resolve_imports_and_assets_without_publishing_files() {
    let fixture = Fixture::new();
    let dependency = fixture.write(
        "library/bundle.toml",
        "schema = 2\n[exports.types]\ntask = 'types.task'\n[types.task]\nfields = []\n",
    );
    let asset = fixture.write("message.txt", "root-local content");
    let path = fixture
        .dir
        .path()
        .canonicalize()
        .unwrap()
        .join("proposed.toml");
    let text = "schema = 2\n[imports]\nlib = './library/bundle.toml'\n[exports.types]\ntask = 'lib.types.task'\n";
    let graph = ImportGraph::from_text(&path, text, &()).unwrap();
    assert!(!path.exists());
    assert_eq!(graph.source(&graph.root), text);
    let selected = graph
        .resolve(
            &graph.root,
            ResourceKind::Type,
            "lib.types.task",
            &["types"],
        )
        .unwrap();
    assert_eq!(selected.identity.bundle, file_id(&dependency));
    assert_eq!(
        graph
            .read_asset(&graph.root, "message.txt", &["prompts"])
            .unwrap()
            .identity,
        AssetIdentity::File(asset)
    );
    assert_eq!(
        fs::read_to_string(dependency).unwrap(),
        "schema = 2\n[exports.types]\ntask = 'types.task'\n[types.task]\nfields = []\n"
    );
}

#[test]
fn prospective_root_does_not_create_missing_installation_directories() {
    let fixture = Fixture::new();
    let dependency = fixture.write(
        "library.toml",
        "schema = 2\n[exports.types]\ntask = 'types.task'\n[types.task]\nfields = []\n",
    );
    let missing = fixture.dir.path().canonicalize().unwrap().join("new/.trk");
    let path = missing.join("config.toml");
    let text = format!("schema = 2\n[imports]\nlib = '{}'\n", dependency.display());
    let graph = ImportGraph::from_text(&path, &text, &()).unwrap();
    assert_eq!(graph.root, BundleId::File(path.clone()));
    let selected = graph
        .resolve(&graph.root, ResourceKind::Type, "lib.types.task", &[])
        .unwrap();
    assert_eq!(selected.identity.bundle, file_id(&dependency));
    assert!(!missing.parent().unwrap().exists());
    let error = ImportGraph::from_text(
        &path,
        "schema = 2\n[exports.types]\nmissing = 'types.missing'\n",
        &(),
    )
    .unwrap_err();
    assert!(error.message.contains("unknown local reference"), "{error}");
    assert!(!missing.parent().unwrap().exists());
}

#[test]
fn prospective_roots_validate_exports_paths_and_existing_root_cycles() {
    let fixture = Fixture::new();
    let path = fixture.write("root.toml", "legacy root bytes");
    let text = "schema = 2\n[imports]\nself = './root.toml'\n";
    let error = ImportGraph::from_text(&path, text, &()).unwrap_err();
    assert!(error.message.contains("cycle"), "{error}");
    assert_eq!(fs::read_to_string(&path).unwrap(), "legacy root bytes");
    let error = ImportGraph::from_text(
        &path,
        "schema = 2\n[exports.types]\nmissing = 'types.missing'\n",
        &(),
    )
    .unwrap_err();
    assert!(error.message.contains("unknown local reference"), "{error}");
    let error = ImportGraph::from_text(Path::new("relative.toml"), "schema = 2", &()).unwrap_err();
    assert!(error.message.contains("absolute"), "{error}");
}
