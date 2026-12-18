#![allow(
    clippy::unwrap_used,
    reason = "Test helpers require valid configuration fixtures"
)]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;
use trk_core::config_v2::effective::{
    Field, PromptContent, Resolver, resolve_bindings, resolve_compute_selection, resolve_route,
};
use trk_core::config_v2::graph::{BundleId, ImportGraph, ResolvedReference, ResourceKind};
use trk_core::config_v2::{
    ComputeSelection, Deliverable, LandingKind, Manifest, Reasoning, ToolPolicy, Workspace,
};

struct Fixture(TempDir);

impl Fixture {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.path().join(name);
        fs::write(&path, text).unwrap();
        fs::canonicalize(path).unwrap()
    }
}

fn selected(graph: &ImportGraph<'_>, kind: ResourceKind, reference: &str) -> ResolvedReference {
    graph
        .resolve(&graph.root, kind, reference, &["use"])
        .unwrap()
}

fn names(field: &Field<Vec<ResolvedReference>>) -> Vec<&str> {
    field
        .value
        .iter()
        .map(|reference| reference.identity.name.as_str())
        .collect()
}

fn origin_fields<T>(field: &Field<T>) -> Vec<String> {
    field
        .origins
        .iter()
        .map(|origin| origin.field.join("."))
        .collect()
}

#[test]
fn fields_inherit_replace_and_clear_with_complete_origin_chains() {
    let fixture = Fixture::new();
    let path = fixture.write(
        "config.toml",
        r#"schema = 2
[types.base]
description = "base description"
fields = ["reproduction", "expected"]
[types.inherited]
extends = "types.base"
[types.replaced]
extends = "types.inherited"
fields = ["evidence"]
[types.cleared]
extends = "types.replaced"
fields = []
"#,
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let resolver = Resolver::new(&graph);
    let inherited = resolver
        .issue_type(&selected(&graph, ResourceKind::Type, "types.inherited"))
        .unwrap();
    let fields = inherited.fields.unwrap();
    assert_eq!(
        fields
            .value
            .iter()
            .map(trk_core::config_v2::Name::as_str)
            .collect::<Vec<_>>(),
        ["reproduction", "expected"]
    );
    assert_eq!(origin_fields(&fields), ["types.base.fields"]);
    let replaced = resolver
        .issue_type(&selected(&graph, ResourceKind::Type, "types.replaced"))
        .unwrap();
    let fields = replaced.fields.unwrap();
    assert_eq!(
        fields
            .value
            .iter()
            .map(trk_core::config_v2::Name::as_str)
            .collect::<Vec<_>>(),
        ["evidence"]
    );
    assert_eq!(
        origin_fields(&fields),
        ["types.base.fields", "types.replaced.fields"]
    );
    let cleared = resolver
        .issue_type(&selected(&graph, ResourceKind::Type, "types.cleared"))
        .unwrap();
    assert_eq!(
        cleared
            .lineage
            .iter()
            .map(|reference| reference.identity.name.as_str())
            .collect::<Vec<_>>(),
        ["base", "inherited", "replaced", "cleared"]
    );
    assert_eq!(
        cleared.lineage[0].origin.field,
        ["types", "inherited", "extends"]
    );
    assert_eq!(
        cleared.lineage[1].origin.field,
        ["types", "replaced", "extends"]
    );
    assert_eq!(
        cleared.lineage[2].origin.field,
        ["types", "cleared", "extends"]
    );
    let fields = cleared.fields.unwrap();
    assert_eq!(fields.value, [] as [trk_core::config_v2::Name; 0]);
    assert_eq!(
        origin_fields(&fields),
        [
            "types.base.fields",
            "types.replaced.fields",
            "types.cleared.fields"
        ]
    );
    let description = cleared.description.unwrap();
    assert_eq!(description.value, "base description");
    assert_eq!(origin_fields(&description), ["types.base.description"]);
    for origin in &fields.origins {
        assert_eq!(origin.bundle, graph.root);
        assert!(origin.line > 0);
    }
    assert_eq!(
        &graph.source(&graph.root)[fields.origins[2].span.clone()],
        "[]"
    );
}

#[test]
fn effective_fields_are_required_and_duplicates_point_to_the_replacement() {
    let fixture = Fixture::new();
    let path = fixture.write(
        "config.toml",
        r#"schema = 2
[types.abstract]
[types.concrete]
extends = "types.abstract"
fields = []
[types.base]
fields = ["answer"]
[types.duplicate]
extends = "types.base"
fields = ["evidence", "evidence"]
[types.inherited_duplicate]
extends = "types.duplicate"
"#,
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let resolver = Resolver::new(&graph);
    let error = resolver
        .issue_type(&selected(&graph, ResourceKind::Type, "types.abstract"))
        .unwrap_err();
    assert!(error.message.contains("declare or inherit fields"));
    assert_eq!(error.origin.unwrap().field, ["types", "abstract", "fields"]);
    assert_eq!(
        resolver
            .issue_type(&selected(&graph, ResourceKind::Type, "types.concrete"))
            .unwrap()
            .fields
            .unwrap()
            .value,
        [] as [trk_core::config_v2::Name; 0]
    );
    let error = resolver
        .issue_type(&selected(
            &graph,
            ResourceKind::Type,
            "types.inherited_duplicate",
        ))
        .unwrap_err();
    assert!(
        error
            .message
            .contains("duplicate creation field \"evidence\"")
    );
    assert_eq!(
        error.origin.unwrap().field,
        ["types", "duplicate", "fields"]
    );
}

#[test]
fn invalid_creation_field_names_are_rejected_by_the_typed_parser() {
    for invalid in ["", " ", "bad name", "9answer", "answer.path"] {
        let text = format!("schema = 2\n[types.invalid]\nfields = [{invalid:?}]\n");
        let error = Manifest::parse(std::path::Path::new("config.toml"), &text).unwrap_err();
        assert!(error.message.contains("expected a name"), "{error}");
    }
}

#[test]
fn guidance_preserves_order_duplicates_replacements_and_explicit_clears() {
    let fixture = Fixture::new();
    let path = fixture.write(
        "config.toml",
        r#"schema = 2
[prompts.a]
source = "inline"
text = "A"
[prompts.b]
source = "inline"
text = "B"
[prompts.c]
source = "inline"
text = "C"
[agents.base]
instructions = ["prompts.a", "prompts.b"]
guidance = ["prompts.a"]
append_guidance = ["prompts.b", "prompts.a"]
[agents.inherited]
extends = "agents.base"
append_guidance = ["prompts.c", "prompts.b"]
[agents.replaced]
extends = "agents.inherited"
instructions = []
guidance = ["prompts.c"]
append_guidance = ["prompts.a", "prompts.c"]
[agents.cleared]
extends = "agents.replaced"
guidance = []
[types.base]
fields = []
guidance = ["prompts.a"]
[types.child]
extends = "types.base"
append_guidance = ["prompts.b"]
[workflows.base]
guidance = ["prompts.a"]
[workflows.child]
extends = "workflows.base"
append_guidance = ["prompts.b"]
[landings.base]
guidance = ["prompts.a"]
[landings.child]
extends = "landings.base"
guidance = []
append_guidance = ["prompts.b"]
"#,
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let resolver = Resolver::new(&graph);
    let inherited = resolver
        .agent(&selected(&graph, ResourceKind::Agent, "agents.inherited"))
        .unwrap();
    assert_eq!(names(inherited.instructions.as_ref().unwrap()), ["a", "b"]);
    let guidance = inherited.guidance.unwrap();
    assert_eq!(names(&guidance), ["a", "b", "a", "c", "b"]);
    assert_eq!(
        origin_fields(&guidance),
        [
            "agents.base.guidance",
            "agents.base.append_guidance",
            "agents.inherited.append_guidance"
        ]
    );
    let replaced = resolver
        .agent(&selected(&graph, ResourceKind::Agent, "agents.replaced"))
        .unwrap();
    assert_eq!(
        replaced.instructions.unwrap().value,
        [] as [trk_core::config_v2::graph::ResolvedReference; 0]
    );
    let guidance = replaced.guidance.unwrap();
    assert_eq!(names(&guidance), ["c", "a", "c"]);
    assert_eq!(
        origin_fields(&guidance),
        [
            "agents.base.guidance",
            "agents.base.append_guidance",
            "agents.inherited.append_guidance",
            "agents.replaced.guidance",
            "agents.replaced.append_guidance"
        ]
    );
    let cleared = resolver
        .agent(&selected(&graph, ResourceKind::Agent, "agents.cleared"))
        .unwrap();
    assert_eq!(
        cleared.guidance.unwrap().value,
        [] as [trk_core::config_v2::graph::ResolvedReference; 0]
    );
    let issue_type = resolver
        .issue_type(&selected(&graph, ResourceKind::Type, "types.child"))
        .unwrap();
    assert_eq!(names(issue_type.guidance.as_ref().unwrap()), ["a", "b"]);
    let workflow = resolver
        .workflow(&selected(&graph, ResourceKind::Workflow, "workflows.child"))
        .unwrap();
    assert_eq!(names(workflow.guidance.as_ref().unwrap()), ["a", "b"]);
    let landing = resolver
        .landing(&selected(&graph, ResourceKind::Landing, "landings.child"))
        .unwrap();
    assert_eq!(names(landing.guidance.as_ref().unwrap()), ["b"]);
}

#[test]
fn authority_and_adapter_fields_replace_whole_without_union() {
    let fixture = Fixture::new();
    let path = fixture.write("config.toml", r#"schema = 2
[agents.base]
tools = { mode = "allow", tools = ["Read", "Write"] }
integrations = { old = { transport = "stdio", command = "old", args = ["--privileged"], env = { SECRET = "old" } } }
[agents.child]
extends = "agents.base"
tools = { mode = "allow", tools = ["Read"] }
integrations = { new = { transport = "http", url = "https://example.invalid" } }
[agents.cleared]
extends = "agents.child"
tools = { mode = "none" }
integrations = {}
[harnesses.base]
command = "adapter"
args = ["--dangerous", "--model", "old"]
args_json = "[\"old\"]"
env = { OLD = "1", KEEP = "base" }
files = { old = "old" }
model_args = ["--old-model"]
reasoning_args = { high = ["--old-high"], low = ["--old-low"] }
models = { old = ["high"], shared = ["high", "low"] }
tool_policy = { unrestricted = ["--all"], allow = ["--old-allow"] }
integrations = ["stdio", "http"]
briefing = "arg"
[harnesses.child]
extends = "harnesses.base"
args = ["--safe"]
args_json = "[]"
env = { NEW = "2" }
files = {}
model_args = []
reasoning_args = { low = ["--low"] }
models = { shared = ["low"] }
tool_policy = { allow = ["--allow"] }
integrations = []
briefing = "send"
[harnesses.inherited]
extends = "harnesses.child"
"#);
    let graph = ImportGraph::load(&path, &()).unwrap();
    let resolver = Resolver::new(&graph);
    let child = resolver
        .agent(&selected(&graph, ResourceKind::Agent, "agents.child"))
        .unwrap();
    assert!(matches!(child.tools.unwrap().value, ToolPolicy::Allow { tools } if tools == ["Read"]));
    assert_eq!(
        child
            .integrations
            .unwrap()
            .value
            .keys()
            .map(trk_core::config_v2::Name::as_str)
            .collect::<Vec<_>>(),
        ["new"]
    );
    let cleared = resolver
        .agent(&selected(&graph, ResourceKind::Agent, "agents.cleared"))
        .unwrap();
    assert!(matches!(cleared.tools.unwrap().value, ToolPolicy::None {}));
    assert!(cleared.integrations.unwrap().value.is_empty());
    let harness = resolver
        .harness(&selected(
            &graph,
            ResourceKind::Harness,
            "harnesses.inherited",
        ))
        .unwrap();
    assert_eq!(harness.command.unwrap().value, "adapter");
    let args = harness.args.unwrap();
    assert_eq!(args.value, ["--safe"]);
    assert_eq!(
        origin_fields(&args),
        ["harnesses.base.args", "harnesses.child.args"]
    );
    assert_eq!(harness.args_json.unwrap().value, "[]");
    assert_eq!(
        harness.env.unwrap().value,
        BTreeMap::from([("NEW".into(), "2".into())])
    );
    assert!(harness.files.unwrap().value.is_empty());
    assert_eq!(
        harness.model_args.unwrap().value,
        [] as [std::string::String; 0]
    );
    assert_eq!(
        harness.reasoning_args.unwrap().value,
        BTreeMap::from([(Reasoning::Low, vec!["--low".into()])])
    );
    let models = harness.models.unwrap();
    assert_eq!(
        models.value,
        BTreeMap::from([("shared".into(), vec![Reasoning::Low])])
    );
    assert_eq!(
        origin_fields(&models),
        ["harnesses.base.models", "harnesses.child.models"]
    );
    assert_eq!(
        harness
            .tool_policy
            .unwrap()
            .value
            .values()
            .collect::<Vec<_>>(),
        [&vec!["--allow".to_owned()]]
    );
    assert_eq!(
        harness.integrations.unwrap().value,
        [] as [trk_core::config_v2::IntegrationTransport; 0]
    );
    assert!(matches!(
        harness.briefing.unwrap().value,
        trk_core::config_v2::Briefing::Send
    ));
}

#[test]
fn prompt_content_replacement_keeps_origins_owner_and_inherited_append_order() {
    let fixture = Fixture::new();
    let library = fixture.write(
        "library.toml",
        r#"schema = 2
[exports.prompts]
base = "prompts.base"
[prompts.note]
source = "inline"
text = "note"
[prompts.base]
source = "file"
path = "private/base.md.j2"
append_guidance = ["prompts.note", "prompts.note"]
"#,
    );
    let path = fixture.write(
        "config.toml",
        r#"schema = 2
[imports]
lib = "library.toml"
[prompts.note]
source = "inline"
text = "local note"
[prompts.inherited]
source = "extends"
extends = "lib.prompts.base"
append_guidance = ["prompts.note"]
[prompts.replaced]
source = "inline"
text = "replacement"
extends = "prompts.inherited"
append_guidance = ["prompts.note"]
[prompts.file_replaced]
source = "file"
path = "local.md.j2"
extends = "prompts.replaced"
"#,
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let resolver = Resolver::new(&graph);
    let inherited = resolver
        .prompt(&selected(&graph, ResourceKind::Prompt, "prompts.inherited"))
        .unwrap();
    assert_eq!(
        inherited.content.value,
        PromptContent::File {
            path: "private/base.md.j2".into(),
            owner: BundleId::File(library.clone())
        }
    );
    let guidance = inherited.guidance.unwrap();
    assert_eq!(names(&guidance), ["note", "note", "note"]);
    assert_eq!(
        guidance
            .value
            .iter()
            .map(|reference| &reference.identity.bundle)
            .collect::<Vec<_>>(),
        [
            &BundleId::File(library.clone()),
            &BundleId::File(library.clone()),
            &graph.root
        ]
    );
    let replaced = resolver
        .prompt(&selected(&graph, ResourceKind::Prompt, "prompts.replaced"))
        .unwrap();
    assert_eq!(
        replaced.content.value,
        PromptContent::Inline("replacement".into())
    );
    assert_eq!(
        origin_fields(&replaced.content),
        ["prompts.base.path", "prompts.replaced.text"]
    );
    assert_eq!(
        names(replaced.guidance.as_ref().unwrap()),
        ["note", "note", "note", "note"]
    );
    let file = resolver
        .prompt(&selected(
            &graph,
            ResourceKind::Prompt,
            "prompts.file_replaced",
        ))
        .unwrap();
    assert_eq!(
        file.content.value,
        PromptContent::File {
            path: "local.md.j2".into(),
            owner: graph.root.clone()
        }
    );
    assert_eq!(
        origin_fields(&file.content),
        [
            "prompts.base.path",
            "prompts.replaced.text",
            "prompts.file_replaced.path"
        ]
    );
}

#[test]
fn imported_fields_resolve_in_the_declaring_bundle_and_retain_exports() {
    let fixture = Fixture::new();
    let library = fixture.write("library.toml", r#"schema = 2
[exports.compositions]
public = "compositions.private"
[exports.compute]
normal = "compute.private"
[exports.prompts]
public = "prompts.private"
[compositions.private]
extends = "compositions.internal"
[compositions.internal]
types = { work = "types.private" }
routes = { work = { type = "types.private", agent = "agents.private", workflow = "workflows.private" } }
bindings = { landing = { "workflows.private" = "landings.private" } }
compute = { default = "compute.private", by_difficulty = { hard = "compute.private" } }
default_type = "work"
[types.private]
fields = []
guidance = ["prompts.private"]
[agents.private]
instructions = ["prompts.private"]
[workflows.private]
workspace = "issue_worktree"
deliverable = "branch"
[landings.private]
kind = "local_merge"
[compute.profiles.private]
harness = "harnesses.private"
model = "private-model"
reasoning = "high"
[harnesses.private]
command = "private-adapter"
[prompts.private]
source = "inline"
text = "private"
"#);
    let path = fixture.write(
        "config.toml",
        r#"schema = 2
[imports]
lib = "library.toml"
[compositions.child]
extends = "lib.compositions.public"
[compute.profiles.child]
extends = "lib.compute.normal"
model = "child-model"
[agents.local]
instructions = ["lib.prompts.public"]
[harnesses.private]
command = "wrong-local-adapter"
[prompts.private]
source = "inline"
text = "wrong-local-prompt"
"#,
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let resolver = Resolver::new(&graph);
    let composition = resolver
        .composition(&selected(
            &graph,
            ResourceKind::Composition,
            "compositions.child",
        ))
        .unwrap();
    assert_eq!(
        composition
            .lineage
            .iter()
            .map(|reference| reference.identity.name.as_str())
            .collect::<Vec<_>>(),
        ["internal", "private", "child"]
    );
    assert_eq!(
        composition.lineage[0].origin.field,
        ["compositions", "private", "extends"]
    );
    assert_eq!(
        composition.lineage[1].exports[0].field,
        ["exports", "compositions", "public"]
    );
    assert_eq!(composition.lineage[1].import_chain[0].alias, "lib");
    let types = composition.types.unwrap();
    let type_ref = types.value.values().next().unwrap();
    assert_eq!(type_ref.identity.bundle, BundleId::File(library.clone()));
    assert_eq!(
        type_ref.origin.field,
        ["compositions", "internal", "types", "work"]
    );
    let issue_type = resolver.issue_type(type_ref).unwrap();
    assert_eq!(
        issue_type.guidance.unwrap().value[0].identity.bundle,
        BundleId::File(library.clone())
    );
    let routes = composition.routes.unwrap();
    let route = routes.value.values().next().unwrap();
    assert_eq!(route.agent.identity.bundle, BundleId::File(library.clone()));
    assert_eq!(
        resolver
            .agent(&route.agent)
            .unwrap()
            .instructions
            .unwrap()
            .value[0]
            .identity
            .bundle,
        BundleId::File(library.clone())
    );
    let workflow = resolver.workflow(&route.workflow).unwrap();
    assert!(matches!(
        workflow.workspace.unwrap().value,
        Workspace::IssueWorktree
    ));
    assert!(matches!(
        workflow.deliverable.unwrap().value,
        Deliverable::Branch
    ));
    let bindings = composition.bindings.unwrap();
    let binding = bindings.value.get(&route.workflow.identity).unwrap();
    assert!(matches!(
        resolver
            .landing(&binding.landing)
            .unwrap()
            .kind
            .unwrap()
            .value,
        LandingKind::LocalMerge
    ));
    let compute = resolver
        .compute(&selected(&graph, ResourceKind::Compute, "compute.child"))
        .unwrap();
    let model = compute.model.unwrap();
    assert_eq!(model.value, "child-model");
    assert_eq!(
        origin_fields(&model),
        [
            "compute.profiles.private.model",
            "compute.profiles.child.model"
        ]
    );
    let harness = compute.harness.unwrap();
    assert_eq!(harness.value.identity.bundle, BundleId::File(library));
    assert_eq!(
        resolver
            .harness(&harness.value)
            .unwrap()
            .command
            .unwrap()
            .value,
        "private-adapter"
    );
    let agent = resolver
        .agent(&selected(&graph, ResourceKind::Agent, "agents.local"))
        .unwrap();
    let instructions = agent.instructions.unwrap();
    assert_eq!(
        instructions.value[0].exports[0].field,
        ["exports", "prompts", "public"]
    );
    assert_eq!(instructions.value[0].import_chain[0].alias, "lib");
    assert_eq!(
        instructions.value[0].origin.field,
        ["agents", "local", "instructions", "0"]
    );
}

#[test]
fn composition_maps_and_compute_selection_replace_whole_and_helpers_resolve_root_fields() {
    let fixture = Fixture::new();
    let path = fixture.write(
        "config.toml",
        r#"schema = 2
[routes.root]
type = "types.a"
agent = "agents.a"
workflow = "workflows.a"
[bindings.landing]
"workflows.a" = "landings.a"
[compute]
default = "compute.a"
[compute.by_difficulty]
small = "compute.a"
standard = "compute.b"
hard = "compute.b"
[compositions.base]
description = "base"
types = { a = "types.a", b = "types.b" }
routes = { a = { agent = "agents.a", workflow = "workflows.a" } }
bindings = { landing = { "workflows.a" = "landings.a" } }
compute = { default = "compute.a", by_difficulty = { small = "compute.a", hard = "compute.b" } }
default_type = "a"
[compositions.child]
extends = "compositions.base"
types = { b = "types.b" }
routes = { b = { type = "types.b", agent = "agents.b", workflow = "workflows.b" } }
bindings = { landing = {} }
compute = { by_difficulty = { standard = "compute.b" } }
default_type = "b"
[compositions.cleared]
extends = "compositions.child"
types = {}
routes = {}
compute = {}
[types.a]
fields = []
[types.b]
fields = []
[agents.a]
[agents.b]
[workflows.a]
[workflows.b]
[landings.a]
[compute.profiles.a]
[compute.profiles.b]
"#,
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let resolver = Resolver::new(&graph);
    let child = resolver
        .composition(&selected(
            &graph,
            ResourceKind::Composition,
            "compositions.child",
        ))
        .unwrap();
    let types = child.types.unwrap();
    assert_eq!(
        types
            .value
            .keys()
            .map(trk_core::config_v2::Name::as_str)
            .collect::<Vec<_>>(),
        ["b"]
    );
    assert_eq!(
        origin_fields(&types),
        ["compositions.base.types", "compositions.child.types"]
    );
    let routes = child.routes.unwrap();
    assert_eq!(
        routes
            .value
            .keys()
            .map(trk_core::config_v2::Name::as_str)
            .collect::<Vec<_>>(),
        ["b"]
    );
    assert_eq!(
        routes.value.values().next().unwrap().agent.identity.name,
        "b"
    );
    assert!(child.bindings.unwrap().value.is_empty());
    assert_eq!(child.default_type.unwrap().value.as_str(), "b");
    let compute = child.compute.unwrap();
    assert!(compute.value.default.is_none());
    assert!(compute.value.small.is_none());
    assert!(compute.value.hard.is_none());
    assert_eq!(
        compute.value.standard.as_ref().unwrap().value.identity.name,
        "b"
    );
    assert_eq!(
        origin_fields(&compute),
        ["compositions.base.compute", "compositions.child.compute"]
    );
    let cleared = resolver
        .composition(&selected(
            &graph,
            ResourceKind::Composition,
            "compositions.cleared",
        ))
        .unwrap();
    assert!(cleared.types.unwrap().value.is_empty());
    assert!(cleared.routes.unwrap().value.is_empty());
    assert!(cleared.compute.unwrap().value.standard.is_none());
    let manifest = graph.manifest(&graph.root);
    let route = manifest.routes.iter().next().unwrap();
    let route = resolve_route(&graph, &graph.root, route.1, &["routes", route.0.as_str()]).unwrap();
    assert_eq!(route.issue_type.unwrap().identity.name, "a");
    assert_eq!(route.origin.field, ["routes", "root"]);
    let bindings =
        resolve_bindings(&graph, &graph.root, &manifest.bindings, &["bindings"]).unwrap();
    assert_eq!(
        bindings
            .get(&route.workflow.identity)
            .unwrap()
            .landing
            .identity
            .name,
        "a"
    );
    let selection = ComputeSelection {
        default: manifest.compute.default.clone(),
        by_difficulty: manifest.compute.by_difficulty.clone(),
    };
    let compute = resolve_compute_selection(&graph, &graph.root, &selection, &["compute"]).unwrap();
    assert_eq!(compute.default.unwrap().value.identity.name, "a");
    assert_eq!(compute.small.unwrap().value.identity.name, "a");
    assert_eq!(compute.standard.unwrap().value.identity.name, "b");
    let hard = compute.hard.unwrap();
    assert_eq!(hard.value.identity.name, "b");
    assert_eq!(origin_fields(&hard), ["compute.by_difficulty.hard"]);
}

#[test]
fn cycles_are_identity_based_across_aliases_and_report_full_chain_at_extends() {
    let fixture = Fixture::new();
    fixture.write(
        "library.toml",
        r#"schema = 2
[exports.agents]
a = "agents.a"
[agents.entry]
extends = "agents.a"
[agents.a]
extends = "agents.b"
[agents.b]
extends = "agents.a"
[exports.prompts]
a = "prompts.a"
[prompts.a]
source = "extends"
extends = "prompts.b"
[prompts.b]
source = "extends"
extends = "prompts.a"
"#,
    );
    let path = fixture.write(
        "config.toml",
        r#"schema = 2
[imports]
first = "library.toml"
second = "./library.toml"
[agents.entry]
extends = "first.agents.a"
"#,
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let resolver = Resolver::new(&graph);
    for alias in ["first", "second"] {
        let reference = selected(&graph, ResourceKind::Agent, &format!("{alias}.agents.a"));
        let error = resolver.agent(&reference).unwrap_err();
        assert!(error.message.contains("resource inheritance cycle"));
        assert!(error.message.contains("agents.a ->"));
        assert!(error.message.contains("agents.b ->"));
        assert_eq!(error.origin.unwrap().field, ["agents", "b", "extends"]);
        assert_eq!(error.import_chain[0].alias, alias);
    }
    let error = resolver
        .agent(&selected(&graph, ResourceKind::Agent, "agents.entry"))
        .unwrap_err();
    assert!(error.message.contains("agents.entry ->"));
    let error = resolver
        .prompt(&selected(&graph, ResourceKind::Prompt, "first.prompts.a"))
        .unwrap_err();
    assert!(error.message.contains("prompts.a ->"));
    assert!(error.message.contains("prompts.b ->"));
    assert_eq!(error.origin.unwrap().field, ["prompts", "b", "extends"]);
}

#[test]
fn inheritance_cannot_bypass_private_names_or_private_transitive_aliases() {
    let fixture = Fixture::new();
    fixture.write(
        "vendor.toml",
        r#"schema = 2
[exports.agents]
public = "agents.private"
[agents.private]
"#,
    );
    fixture.write(
        "library.toml",
        r#"schema = 2
[imports]
vendor = "vendor.toml"
[exports.agents]
public = "vendor.agents.public"
[agents.private]
"#,
    );
    let path = fixture.write(
        "config.toml",
        r#"schema = 2
[imports]
lib = "library.toml"
[agents.private_guess]
extends = "lib.agents.private"
[agents.valid]
extends = "lib.agents.public"
"#,
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let resolver = Resolver::new(&graph);
    let error = resolver
        .agent(&selected(
            &graph,
            ResourceKind::Agent,
            "agents.private_guess",
        ))
        .unwrap_err();
    assert!(error.message.contains("private reference"));
    assert_eq!(
        error.origin.unwrap().field,
        ["agents", "private_guess", "extends"]
    );
    let error = graph
        .resolve(
            &graph.root,
            ResourceKind::Agent,
            "lib.vendor.agents.public",
            &["agents", "transitive_guess", "extends"],
        )
        .unwrap_err();
    assert!(error.message.contains("transitive imports are private"));
    assert_eq!(
        error.origin.unwrap().field,
        ["agents", "transitive_guess", "extends"]
    );
    assert!(
        resolver
            .agent(&selected(&graph, ResourceKind::Agent, "agents.valid"))
            .unwrap()
            .tools
            .is_none()
    );
}

#[test]
fn duplicate_landing_bindings_through_public_aliases_are_diagnosed() {
    let fixture = Fixture::new();
    fixture.write(
        "library.toml",
        r#"schema = 2
[exports.workflows]
a = "workflows.same"
b = "workflows.same"
[workflows.same]
"#,
    );
    let path = fixture.write(
        "config.toml",
        r#"schema = 2
[imports]
lib = "library.toml"
[landings.local]
[bindings.landing]
"lib.workflows.a" = "landings.local"
"lib.workflows.b" = "landings.local"
"#,
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let error = resolve_bindings(
        &graph,
        &graph.root,
        &graph.manifest(&graph.root).bindings,
        &["bindings"],
    )
    .unwrap_err();
    assert!(error.message.contains("duplicate landing binding"));
    assert_eq!(
        error.origin.unwrap().field,
        ["bindings", "landing", "lib.workflows.b"]
    );
}

#[test]
fn every_resource_kind_rejects_a_same_kind_inheritance_cycle() {
    let fixture = Fixture::new();
    for kind in [
        ResourceKind::Composition,
        ResourceKind::Type,
        ResourceKind::Agent,
        ResourceKind::Workflow,
        ResourceKind::Landing,
        ResourceKind::Compute,
        ResourceKind::Harness,
        ResourceKind::Prompt,
        ResourceKind::Gate,
    ] {
        let namespace = kind.namespace();
        let table = if kind == ResourceKind::Compute {
            "compute.profiles"
        } else {
            namespace
        };
        let source = if kind == ResourceKind::Prompt {
            "source = \"extends\"\n"
        } else {
            ""
        };
        let text = format!(
            "schema = 2\n[exports.{namespace}]\ncycle = \"{namespace}.a\"\n[{table}.a]\n{source}extends = \"{namespace}.b\"\n[{table}.b]\n{source}extends = \"{namespace}.a\"\n"
        );
        let path = fixture.write("cycle.toml", &text);
        let graph = ImportGraph::load(&path, &()).unwrap();
        let inspections = graph.inspect_exports();
        let inspection_error = inspections[0].as_ref().unwrap_err();
        assert!(
            inspection_error
                .message
                .contains("resource inheritance cycle")
        );
        assert_eq!(inspection_error.origin.as_ref().unwrap().bundle, graph.root);
        let resolver = Resolver::new(&graph);
        let reference = selected(&graph, kind, &format!("{namespace}.a"));
        let result = match kind {
            ResourceKind::Composition => resolver.composition(&reference).map(|_| ()),
            ResourceKind::Type => resolver.issue_type(&reference).map(|_| ()),
            ResourceKind::Agent => resolver.agent(&reference).map(|_| ()),
            ResourceKind::Workflow => resolver.workflow(&reference).map(|_| ()),
            ResourceKind::Landing => resolver.landing(&reference).map(|_| ()),
            ResourceKind::Compute => resolver.compute(&reference).map(|_| ()),
            ResourceKind::Harness => resolver.harness(&reference).map(|_| ()),
            ResourceKind::Prompt => resolver.prompt(&reference).map(|_| ()),
            ResourceKind::Gate => resolver.gate(&reference).map(|_| ()),
        };
        let error = result.unwrap_err();
        assert!(
            error.message.contains("resource inheritance cycle"),
            "{error}"
        );
        assert!(
            error.message.contains(&format!("{namespace}.a ->")),
            "{error}"
        );
        assert!(
            error.message.contains(&format!("{namespace}.b ->")),
            "{error}"
        );
        let origin = error.origin.unwrap();
        let expected = if kind == ResourceKind::Compute {
            vec!["compute", "profiles", "b", "extends"]
        } else {
            vec![namespace, "b", "extends"]
        };
        assert_eq!(origin.field, expected);
        assert_eq!(
            &graph.source(&graph.root)[origin.span],
            format!("\"{namespace}.a\"")
        );
    }
}
