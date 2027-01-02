use std::path::Path;
use trk_core::config_v2::{Grammar, Manifest, Prompt, ToolPolicy, detect_grammar, schema};

const ORIGIN: &str = "/not-a-real-directory/config.toml";
const LOCAL: &str = include_str!("../../../examples/config-v2/local.toml");
const GITHUB: &str = include_str!("../../../examples/config-v2/github.toml");
const IMPORT_ONLY: &str = include_str!("../../../examples/config-v2/import-only.toml");
const CUSTOM: &str = include_str!("../../../examples/config-v2/custom.toml");
const BUNDLE: &str = include_str!("../../../examples/config-v2/bundle.toml");
const PUBLISHED_SCHEMA: &str = include_str!("../../../docs/schema/config-v2.schema.json");
const STANDARD_CATALOG: &str = include_str!("../../../bundles/standard/catalog.toml");
const STANDARD_CONTRACTS: &str = include_str!("../../../bundles/standard/contracts.toml");
const STANDARD_ROLES: &str = include_str!("../../../bundles/standard/roles.toml");
const STANDARD_CUSTOM: &str = include_str!("../../../examples/config-v2/standard-custom.toml");

#[allow(
    clippy::unwrap_used,
    reason = "Fixture setup failures must fail the test"
)]
fn manifest(text: &str) -> Manifest {
    Manifest::parse(Path::new(ORIGIN), text).unwrap()
}

#[test]
fn independent_examples_match_the_published_schema_and_typed_model() {
    let published: serde_json::Value = serde_json::from_str(PUBLISHED_SCHEMA).unwrap();
    assert_eq!(
        serde_json::to_value(schema()).unwrap(),
        published,
        "regenerate with cargo run -p trk-core --example config-schema"
    );
    let validator = jsonschema::validator_for(&published).unwrap();
    for (name, text) in [
        ("local", LOCAL),
        ("github", GITHUB),
        ("import-only", IMPORT_ONLY),
        ("custom", CUSTOM),
        (
            "queue",
            "schema = 2\n[queue]\nconcurrency = 5\n[queue.pools]\nDB_writer-2 = 1\n",
        ),
        (
            "policies",
            r#"schema = 2
[issues]
default_type_without_repository = "memo"
prefix = "api2"
[compositions.sample]
default_type_without_repository = "memo"
[types.change]
repository = "required"
[types.memo]
repository = "forbidden"
[types.inquiry]
repository = "optional"
[workflows.notes]
workspace = "repository_or_session"
[workflows.configure]
workspace = "tracker_configuration""#,
        ),
        ("bundle", BUNDLE),
        (
            "standard-compute",
            include_str!("../../../bundles/standard/compute.toml"),
        ),
        ("standard_catalog", STANDARD_CATALOG),
        ("standard_contracts", STANDARD_CONTRACTS),
        ("standard_roles", STANDARD_ROLES),
        (
            "standard_gates",
            include_str!("../../../bundles/standard/gates.toml"),
        ),
        ("standard_custom", STANDARD_CUSTOM),
    ] {
        let doc = Manifest::parse(Path::new(name), text).unwrap();
        let value: toml::Value = toml::from_str(text).unwrap();
        let json = serde_json::to_value(value).unwrap();
        if let Err(e) = validator.validate(&json) {
            panic!("{name}: {e}");
        }
        assert_eq!(detect_grammar(Path::new(name), text).unwrap(), Grammar::V2);
        // A resolved default is never silently introduced by structural parsing.
        if name == "import-only" {
            assert!(doc.use_composition.is_none());
            assert!(doc.compute.default.is_none());
            assert!(doc.routes.is_empty());
        }
    }
    assert_eq!(
        manifest(LOCAL).use_composition.unwrap().as_str(),
        "std.compositions.local"
    );
    assert_eq!(
        manifest(GITHUB).use_composition.unwrap().as_str(),
        "std.compositions.github"
    );
    let custom = manifest(CUSTOM);
    let fields = custom
        .types
        .values()
        .next()
        .unwrap()
        .fields
        .as_ref()
        .unwrap();
    assert_eq!(
        fields
            .iter()
            .map(trk_core::config_v2::Name::as_str)
            .collect::<Vec<_>>(),
        ["question", "scope"]
    );
}

#[test]
fn custom_examples_distinguish_checkout_only_and_independent_filing() {
    use trk_core::config_v2::{catalog::Catalog, graph::ImportGraph};

    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/config-v2");
    for (file, independent) in [("custom.toml", false), ("standard-custom.toml", true)] {
        let graph = ImportGraph::load(&examples.join(file), &()).unwrap();
        let catalog = Catalog::resolve(None, &graph).unwrap();
        for has_repository in [false, true] {
            let selected = catalog.select_for_filing(None, has_repository);
            if !has_repository && !independent {
                assert!(
                    selected.is_err(),
                    "{file} must not default to checkout work"
                );
                let explicit = catalog.select_for_filing(Some("investigation"), false);
                assert!(explicit.is_err());
            } else {
                let (active, _) = selected.unwrap();
                assert_eq!(active.selection.value.identity.name, "investigation");
            }
        }
    }
}

#[test]
fn mode_detection_does_not_resolve_imports_or_modify_legacy_configuration() {
    let text = "[issues]\ndefault_type = 'feature'\n[harness.custom]\ncommand = 'custom'\n";
    assert_eq!(
        detect_grammar(Path::new(ORIGIN), text).unwrap(),
        Grammar::Legacy
    );
    assert_eq!(
        detect_grammar(Path::new(ORIGIN), "").unwrap(),
        Grammar::Legacy
    );
    let text = "schema = 2\n[imports]\nmissing = '../missing folder/bundle.toml'\nabsolute = '/missing/bundle.toml'\n";
    let doc = manifest(text);
    assert_eq!(
        doc.imports
            .values()
            .map(trk_core::config_v2::ImportSource::as_str)
            .collect::<Vec<_>>(),
        ["/missing/bundle.toml", "../missing folder/bundle.toml"]
    );
    assert!(doc.use_composition.is_none());
    assert!(Manifest::parse(Path::new(ORIGIN), "[issues]\nprefix = 'demo'").is_err());
}

#[test]
fn explicit_invalid_versions_never_fall_back_to_legacy() {
    for version in ["0", "1", "3", "-1", "'2'", "true", "[2]", "{}"] {
        let text = format!("# origin\nschema = {version}\n");
        for error in [
            detect_grammar(Path::new(ORIGIN), &text).unwrap_err(),
            Manifest::parse(Path::new(ORIGIN), &text).unwrap_err(),
        ] {
            assert_eq!(error.path, Path::new(ORIGIN));
            assert_eq!(error.line, 2, "{version}: {error}");
            assert!(error.column > 0);
            assert!(!error.span.is_empty(), "{version}: {error}");
            assert!(error.to_string().starts_with(&format!("{ORIGIN}:2:")));
        }
    }
    let error = detect_grammar(Path::new(ORIGIN), "schema = [").unwrap_err();
    assert_eq!(error.line, 1);
}

#[test]
fn strict_keys_shapes_kinds_and_enums_are_rejected_by_both_contracts() {
    let validator =
        jsonschema::validator_for(&serde_json::from_str(PUBLISHED_SCHEMA).unwrap()).unwrap();
    let invalid = [
        "unknown = 1",
        "use = 'std.agents.writer'",
        "use = ['std.compositions.local']",
        "[issues]\nprefix = ''",
        "[issues]\nprefix = 'Upper'",
        "[issues]\nprefix = 'api-web'",
        "[issues]\nprefix = '0123456789012'",
        "[issues]\nprefix = 2",
        "[issues]\ndefault_typo = 'bug'",
        "[issues]\ndefault_type = 2",
        "[queue]\nmax_wakes = -1",
        "[queue]\nconcurrency = 0",
        "[queue]\nconcurrency = -1",
        "[queue.pools]\nbuild = 0",
        "[queue.pools]\ngithub = 0",
        "[queue.pools]\nproduction = 0",
        "[queue.pools]\nbuild = 1.5",
        "[queue.pools]\ncustom = 0",
        "[queue.pools]\ncustom = -1",
        "[queue.pools]\ncustom = '2'",
        "[queue.pools]\n'bad.name' = 2",
        "[queue.pools]\n'2fast' = 2",
        "[queue.pools]\n'${POOL}' = 2",
        "[gates.deploy]\nlocks = ['repository:other']",
        "[gates.deploy]\nlocks = ['resource:${HOST}']",
        "[gates.deploy]\nlocks = 'global'",
        "[gates.deploy]\npool = '$(whoami)'",
        "[run]\nlanding = 'merge'",
        "[types.bug]\nagent = 'agents.writer'",
        "[types.bug]\nrepository = 'sometimes'",
        "[types.bug]\nrepository = true",
        "[issues]\ndefault_type_without_repository = 'types.note'",
        "[compositions.mine]\ndefault_type_without_repository = ''",
        "[types.bug]\nfields = 'how_to_reproduce'",
        "[types.bug]\nfields = [1]",
        "[types.bug]\nfields = ['bad.field']",
        "[types.bug]\npayload_schema = '{}'",
        "[types.bug]\nextends = ['types.change', 'types.research']",
        "[types.bug]\nextends = 'agents.writer'",
        "[types.bug]\nappend_guidance = 'prompts.evidence'",
        "[types.bug]\nguidance = ['team.private.prompts.hidden']",
        "[exports.agents]\nwriter = 'types.bug'",
        "[exports]\nfiles = ['private.md']",
        "[imports]\n'bad.alias' = 'bundle.toml'",
        "[types.'bad.name']\ndescription = 'invalid name'",
        "[agents.writer]\nmodel = 'not-agent-owned'",
        "[agents.writer.tools]\nmode = 'allow'\ntools = 'bash'",
        "[agents.writer.tools]\nmode = 'default'",
        "[agents.writer.tools]\nmode = 'unrestricted'\nextra = true",
        "[agents.writer.tools]\nmode = 'none'\nextra = true",
        "[agents.writer.tools]\nmode = 'allow'",
        "[agents.writer.tools]\nmode = 'deny'\ntools = []\nextra = true",
        "[agents.writer.integrations.server]\ntransport = 'stdio'\ncommand = 'server'\nurl = 'https://invalid'",
        "[workflows.notes]\nworkspace = 'main'",
        "[workflows.notes]\ndeliverable = 'pr'",
        "[landings.merge]\nkind = 'invalid.kind'",
        "[prompts.evidence]\nsource = 'inline'\ntext = 'evidence'\npath = 'private.md'",
        "[compute]\ndefault = 'harnesses.local'",
        "[compute.by_difficulty]\nnormal = 'compute.normal'",
        "[compute.profiles.normal]\nreasoning = 'automatic'",
        "[harnesses.local.tool_policy]\ncustom = []",
        "[harnesses.local.reasoning_args]\nautomatic = []",
        "[routes.bug]\nagent = 'agents.writer'",
        "[bindings.landing]\n'agents.writer' = 'landings.merge'",
        "[launcher]\nprefer = ['tmux']",
        "[launcher.profiles.tmux]\nstart_output = 'arbitrary'",
        "[views.mine]\nquery = 'state=open'\nlimit = -1",
        "[capacity]\nslots = 0",
        "[capacity]\nslots = -1",
        "[capacity]\nslots = 1.5",
        "[capacity]\nslots = 2\nextra = true",
        "[workers.fixture]\nquery = 'state=open'\nslots = 0",
        "[workers.fixture]\nquery = 'state=open'\nslots = -1",
        "[workers.fixture]\nquery = 'state=open'\nslots = 1.5",
        "[workers.fixture]\nquery = 'state=open'",
        "[workers.fixture]\nslots = 1",
        "[workers.fixture]\nquery = 'state=open'\nslots = 1\nextra = true",
        "[workers.'bad.name']\nquery = 'state=open'\nslots = 1",
    ];
    for body in invalid {
        let text = format!("schema = 2\n{body}\n");
        let error = Manifest::parse(Path::new(ORIGIN), &text).expect_err(&text);
        assert!(!error.message.is_empty(), "{text}");
        assert!(!error.span.is_empty(), "{text}: {error}");
        assert!(error.line >= 2, "{text}: {error}");
        let value: toml::Value = toml::from_str(&text).unwrap();
        assert!(
            !validator.is_valid(&serde_json::to_value(value).unwrap()),
            "schema accepted: {text}"
        );
    }
}

#[test]
fn imports_forbid_fetching_expansion_globs_and_directory_discovery() {
    let validator =
        jsonschema::validator_for(&serde_json::from_str(PUBLISHED_SCHEMA).unwrap()).unwrap();
    for source in [
        "https://example.test/bundle.toml",
        "~/bundle.toml",
        "$HOME/bundle.toml",
        "$(echo bundle).toml",
        "bundles/*.toml",
        "bundle?.toml",
        "bundles/[ab].toml",
        "{a,b}.toml",
        "`command`.toml",
        "directory/",
        "builtin:standard",
        "builtin:standard@0",
        "builtin:standard@01",
        "bundle\n.toml",
    ] {
        let text = format!(
            "schema = 2\n[imports]\nteam = {}\n",
            serde_json::to_string(source).unwrap()
        );
        assert!(
            Manifest::parse(Path::new(ORIGIN), &text).is_err(),
            "accepted {source}"
        );
        let json = serde_json::json!({"schema": 2, "imports": {"team": source}});
        assert!(!validator.is_valid(&json), "schema accepted {source}");
    }
}

#[test]
fn extension_fields_preserve_omission_empty_replacements_and_order() {
    let doc = manifest(
        r"schema = 2
[types.child]
extends = 'std.types.bug'
guidance = []
append_guidance = ['prompts.second', 'prompts.first', 'prompts.second']
fields = []
[prompts.replaced]
source = 'inline'
text = 'Replacement'
extends = 'std.prompts.evidence'
append_guidance = ['prompts.second']
[agents.child]
extends = 'std.agents.implementer'
instructions = []
integrations = {}
tools = { mode = 'allow', tools = ['Bash'] }
[harnesses.child]
extends = 'std.harnesses.omp'
args = []
[compute.profiles.normal]
extends = 'std.compute.normal'
[exports.types]
child = 'types.child'
upstream = 'std.types.bug'
",
    );
    let child = doc.types.values().next().unwrap();
    assert_eq!(child.extends.as_ref().unwrap().alias(), Some("std"));
    assert_eq!(child.extends.as_ref().unwrap().name(), "bug");
    assert_eq!(child.guidance.as_deref(), Some([].as_slice()));
    assert_eq!(child.fields.as_deref(), Some([].as_slice()));
    assert_eq!(
        child
            .append_guidance
            .iter()
            .map(trk_core::config_v2::PromptRef::as_str)
            .collect::<Vec<_>>(),
        ["prompts.second", "prompts.first", "prompts.second"]
    );
    assert!(matches!(doc.prompts.values().next().unwrap(),
        Prompt::Inline { text, extends: Some(parent), append_guidance }
        if text == "Replacement" && parent.as_str() == "std.prompts.evidence"
            && append_guidance.iter().map(trk_core::config_v2::PromptRef::as_str).eq(["prompts.second"])));
    let agent = doc.agents.values().next().unwrap();
    assert!(matches!(&agent.tools, Some(ToolPolicy::Allow { tools }) if tools == &["Bash"]));
    assert!(agent.integrations.as_ref().unwrap().is_empty());
    let adapter = doc.harnesses.values().next().unwrap();
    assert_eq!(adapter.args.as_deref(), Some([].as_slice()));
    assert!(adapter.tool_policy.is_none());
    let exported = doc
        .exports
        .types
        .values()
        .map(|r| (r.alias(), r.name()))
        .collect::<Vec<_>>();
    assert_eq!(exported, [(None, "child"), (Some("std"), "bug")]);
    assert!(doc.compute.default.is_none());
    assert!(doc.compute.by_difficulty.is_none());
}

#[test]
fn setting_omissions_do_not_materialize_legacy_defaults() {
    let doc = manifest("schema = 2\n[queue]\nmax_wakes = 0\n[run]\nverify = ''\n");
    assert_eq!(doc.queue.max_wakes, Some(0));
    assert!(doc.queue.interval.is_none());
    assert_eq!(doc.run.verify.as_deref(), Some(""));
    assert!(doc.run.base.is_none());
    assert!(doc.issues.default_type.is_none());
}

#[test]
fn model_capabilities_preserve_exact_ids_empty_lists_and_reject_invalid_levels() {
    let text = "schema = 2\n[harnesses.test.models]\n'provider/model' = ['low', 'high']\nmodel_only = []\n";
    let doc = manifest(text);
    let models = doc
        .harnesses
        .values()
        .next()
        .unwrap()
        .models
        .as_ref()
        .unwrap();
    assert_eq!(
        models["provider/model"],
        [
            trk_core::config_v2::Reasoning::Low,
            trk_core::config_v2::Reasoning::High,
        ]
    );
    assert_eq!(
        models["model_only"],
        [] as [trk_core::config_v2::Reasoning; 0]
    );
    let schema: serde_json::Value = serde_json::from_str(PUBLISHED_SCHEMA).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    for value in ["['automatic']", "'high'", "[3]", "{high = []}"] {
        let text = format!("schema = 2\n[harnesses.test.models]\nmodel = {value}\n");
        assert!(Manifest::parse(Path::new(ORIGIN), &text).is_err());
        let value: toml::Value = toml::from_str(&text).unwrap();
        assert!(!validator.is_valid(&serde_json::to_value(value).unwrap()));
    }
}
