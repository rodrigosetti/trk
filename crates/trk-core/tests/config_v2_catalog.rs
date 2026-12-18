use std::{fs, path::PathBuf};

use tempfile::TempDir;
use trk_core::config_v2::{
    RepositoryPolicy, ToolPolicy,
    catalog::Catalog,
    graph::{ImportGraph, ResourceKind},
};

struct Fixture(TempDir);
#[allow(
    clippy::unwrap_used,
    reason = "Fixture setup failures must fail the test"
)]
impl Fixture {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.path().join(name);
        fs::write(&path, text).unwrap();
        path
    }
}

const RESOURCES: &str = r#"
[types.task]
fields = ["request", "testing"]
[types.unrouted]
fields = []
[agents.reader]
tools = { mode = "none" }
[agents.writer]
tools = { mode = "allow", tools = ["Read", "Write"] }
[workflows.notes]
workspace = "session_directory"
deliverable = "notes"
[workflows.branch]
workspace = "issue_worktree"
deliverable = "branch"
[landings.local]
kind = "local_merge"
[harnesses.test]
command = "not-executed"
args = ["--read-only"]
tool_policy = { none = [], allow = [] }
[compute.profiles.normal]
harness = "harnesses.test"
model = "normal"
[compute.profiles.deep]
extends = "compute.normal"
model = "deep"
"#;

fn custom(extra: &str) -> String {
    format!("schema = 2\n{extra}\n{RESOURCES}\n[compute]\ndefault = 'compute.normal'\n")
}

const COMPOSITION: &str = r#"
[compositions.local]
types = { task = "types.task" }
default_type = "task"
[compositions.local.routes.task]
agent = "agents.reader"
workflow = "workflows.notes"
[compositions.local.compute]
default = "compute.normal"
by_difficulty = { small = "compute.normal", standard = "compute.normal", hard = "compute.deep" }
"#;

#[test]
fn import_only_and_unselected_definitions_activate_nothing() {
    let f = Fixture::new();
    f.write(
        "bundle.toml",
        &format!("schema = 2\n[exports.types]\ntask = 'types.task'\n{RESOURCES}\n{COMPOSITION}"),
    );
    let path = f.write(
        "project.toml",
        "schema = 2\n[imports]\nteam = 'bundle.toml'\n",
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let catalog = Catalog::resolve(None, &graph).unwrap();
    assert!(catalog.types.is_empty());
    assert!(catalog.resources.agents.is_empty());
    assert!(catalog.compute.default.is_none());
    assert!(
        catalog
            .select_type(Some("task"))
            .unwrap_err()
            .message
            .contains("inactive")
    );
    assert!(
        catalog
            .select_type(None)
            .unwrap_err()
            .message
            .contains("no default")
    );
}

#[test]
fn custom_note_and_branch_routes_need_no_composition_or_standard_names() {
    let f = Fixture::new();
    let path = f.write(
        "project.toml",
        &custom(
            r#"
[issues]
default_type = "investigation"
[routes.investigation]
type = "types.task"
agent = "agents.reader"
workflow = "workflows.notes"
[routes.delivery]
type = "types.task"
agent = "agents.writer"
workflow = "workflows.branch"
[bindings.landing]
"workflows.branch" = "landings.local"
"#,
        ),
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let catalog = Catalog::resolve(None, &graph).unwrap();
    assert!(catalog.composition.is_none());
    let (active, definition) = catalog.select_type(None).unwrap();
    assert_eq!(active.route.value.agent.identity.name, "reader");
    assert_eq!(
        definition
            .fields
            .as_ref()
            .unwrap()
            .value
            .iter()
            .map(trk_core::config_v2::Name::as_str)
            .collect::<Vec<_>>(),
        ["request", "testing"]
    );
    let (delivery, same_type) = catalog.select_type(Some("delivery")).unwrap();
    assert!(std::ptr::eq(definition, same_type));
    assert_eq!(delivery.route.value.workflow.identity.name, "branch");
    assert_eq!(catalog.bindings.len(), 1);
    assert!(!catalog.types.contains_key("unrouted"));
}

#[test]
fn explicit_custom_route_activates_same_named_local_type_only() {
    let f = Fixture::new();
    let path = f.write(
        "project.toml",
        &custom(
            r#"
[routes.task]
agent = "agents.reader"
workflow = "workflows.notes"
"#,
        ),
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let catalog = Catalog::resolve(None, &graph).unwrap();
    assert_eq!(catalog.types["task"].selection.value.identity.name, "task");
    assert!(!catalog.types.contains_key("unrouted"));
}

#[test]
fn project_route_replaces_binding_without_silent_type_or_compute_changes() {
    let f = Fixture::new();
    f.write("bundle.toml", &format!("schema = 2\n[exports.compositions]\nlocal = 'compositions.local'\n[exports.agents]\nwriter = 'agents.writer'\n[exports.workflows]\nnotes = 'workflows.notes'\n[exports.compute]\ndeep = 'compute.deep'\n{RESOURCES}\n{COMPOSITION}"));
    let path = f.write(
        "project.toml",
        r#"
schema = 2
use = "team.compositions.local"
[imports]
team = "bundle.toml"
# Defining the same local name MUST NOT silently replace the selected type.
[types.task]
fields = ["different"]
[routes.task]
agent = "team.agents.writer"
workflow = "team.workflows.notes"
[compute.by_difficulty]
hard = "team.compute.deep"
"#,
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let catalog = Catalog::resolve(None, &graph).unwrap();
    let (active, definition) = catalog.select_type(None).unwrap();
    assert_ne!(active.selection.value.identity.bundle, graph.root);
    assert_eq!(
        definition.fields.as_ref().unwrap().value[0].as_str(),
        "request"
    );
    assert_eq!(active.route.origins.len(), 2);
    assert_eq!(active.route.value.agent.identity.name, "writer");
    assert_eq!(
        catalog
            .compute
            .default
            .as_ref()
            .unwrap()
            .value
            .identity
            .name,
        "normal"
    );
    assert_eq!(
        catalog.compute.small.as_ref().unwrap().value.identity.name,
        "normal"
    );
    assert_eq!(catalog.compute.hard.as_ref().unwrap().origins.len(), 2);
    let writer = &catalog.resources.agents[&active.route.value.agent.identity];
    assert!(
        matches!(&writer.tools.as_ref().unwrap().value, ToolPolicy::Allow { tools } if tools == &["Read", "Write"])
    );
}

#[test]
fn explicit_named_type_replacement_retains_both_origins() {
    let f = Fixture::new();
    let path = f.write("project.toml", &format!("schema = 2\nuse = 'compositions.local'\n[types.replacement]\nfields = []\n[routes.task]\ntype = 'types.replacement'\nagent = 'agents.writer'\nworkflow = 'workflows.notes'\n{RESOURCES}\n{COMPOSITION}"));
    let graph = ImportGraph::load(&path, &()).unwrap();
    let catalog = Catalog::resolve(None, &graph).unwrap();
    let (active, definition) = catalog.select_type(None).unwrap();
    assert_eq!(active.selection.value.identity.name, "replacement");
    assert_eq!(active.selection.origins.len(), 2);
    assert_eq!(
        definition.fields.as_ref().unwrap().value,
        [] as [trk_core::config_v2::Name; 0]
    );
}

#[test]
fn user_activation_is_fallback_and_project_use_replaces_composition_catalog() {
    let f = Fixture::new();
    let user = f.write("user.toml", &format!("schema = 2\nuse = 'compositions.local'\n[run]\nbase = 'user-base'\nverify = 'user-verify'\n{RESOURCES}\n{COMPOSITION}"));
    let user_graph = ImportGraph::load(&user, &()).unwrap();
    let project = f.write("project.toml", "schema = 2\n[run]\nbase = 'project-base'\n");
    let project_graph = ImportGraph::load(&project, &()).unwrap();
    let catalog = Catalog::resolve(Some(&user_graph), &project_graph).unwrap();
    assert_eq!(
        catalog.types["task"].selection.value.identity.bundle,
        user_graph.root
    );
    let project2 = f.write(
        "project2.toml",
        &custom(
            r#"
use = "compositions.other"
[compositions.other]
types = { audit = "types.task" }
default_type = "audit"
[compositions.other.routes.audit]
agent = "agents.reader"
workflow = "workflows.notes"
"#,
        ),
    );
    let override_graph = ImportGraph::load(&project2, &()).unwrap();
    let catalog = Catalog::resolve(Some(&user_graph), &override_graph).unwrap();
    assert_eq!(
        catalog.types.keys().map(String::as_str).collect::<Vec<_>>(),
        ["audit"]
    );
    assert_eq!(catalog.composition.as_ref().unwrap().origins.len(), 2);
    assert_eq!(catalog.default_type.as_ref().unwrap().value, "audit");
}

#[test]
fn root_user_and_project_routes_have_deterministic_complete_replacement() {
    let f = Fixture::new();
    let user = f.write(
        "user.toml",
        &custom(
            r#"
[routes.shared]
type = "types.task"
agent = "agents.writer"
workflow = "workflows.notes"
"#,
        ),
    );
    let project = f.write(
        "project.toml",
        &custom(
            r#"
[types.other]
fields = ["purpose"]
[routes.shared]
type = "types.other"
agent = "agents.reader"
workflow = "workflows.notes"
"#,
        ),
    );
    let user = ImportGraph::load(&user, &()).unwrap();
    let project = ImportGraph::load(&project, &()).unwrap();
    let catalog = Catalog::resolve(Some(&user), &project).unwrap();
    let active = &catalog.types["shared"];
    assert_eq!(active.selection.value.identity.bundle, project.root);
    assert_eq!(active.selection.value.identity.name, "other");
    assert_eq!(active.selection.origins.len(), 2);
    assert_eq!(active.route.origins.len(), 2);
    assert_eq!(active.route.value.agent.identity.bundle, project.root);
    assert_eq!(catalog.resources.agents.len(), 1);
}

#[test]
fn invalid_defaults_missing_routes_and_incompatible_landings_fail_at_origin() {
    let f = Fixture::new();
    for (name, extra, message) in [
        (
            "default",
            "[issues]\ndefault_type = 'missing'",
            "not active",
        ),
        (
            "route",
            "use = 'compositions.local'\n[compositions.local]\ntypes = { task = 'types.task' }",
            "requires an explicit",
        ),
        (
            "notes_landing",
            "[bindings.landing]\n'workflows.notes' = 'landings.local'",
            "branch landing requires",
        ),
        (
            "branch_landing",
            "[routes.task]\nagent = 'agents.reader'\nworkflow = 'workflows.branch'",
            "requires an explicit landing",
        ),
    ] {
        let path = f.write(&format!("{name}.toml"), &custom(extra));
        let graph = ImportGraph::load(&path, &()).unwrap();
        let error = Catalog::resolve(None, &graph).unwrap_err();
        assert!(error.message.contains(message), "{error}");
        assert!(error.origin.is_some());
    }
}

#[test]
fn inactive_exports_can_be_selected_only_by_explicit_public_reference() {
    let f = Fixture::new();
    f.write(
        "bundle.toml",
        &custom("[exports.types]\npublic = 'types.task'"),
    );
    let root = |reference: &str| {
        format!(
            "schema = 2\n[imports]\nteam = 'bundle.toml'\n[routes.custom]\ntype = '{reference}'\nagent = 'agents.reader'\nworkflow = 'workflows.notes'\n{RESOURCES}\n[compute]\ndefault = 'compute.normal'"
        )
    };
    for (name, reference, succeeds) in [
        ("public", "team.types.public", true),
        ("private", "team.types.task", false),
    ] {
        let path = f.write(&format!("{name}.toml"), &root(reference));
        let graph = ImportGraph::load(&path, &()).unwrap();
        let result = Catalog::resolve(None, &graph);
        if succeeds {
            assert_eq!(
                result.unwrap().types["custom"]
                    .selection
                    .value
                    .identity
                    .kind,
                ResourceKind::Type
            );
        } else {
            assert!(result.unwrap_err().message.contains("private"));
        }
    }
}

#[test]
fn compute_selection_never_changes_type_fields_or_agent_authority() {
    let f = Fixture::new();
    let path = f.write("project.toml", &format!("schema = 2\nuse = 'compositions.local'\n[compute]\ndefault = 'compute.deep'\n{RESOURCES}\n{COMPOSITION}"));
    let graph = ImportGraph::load(&path, &()).unwrap();
    let catalog = Catalog::resolve(None, &graph).unwrap();
    let (active, definition) = catalog.select_type(None).unwrap();
    assert_eq!(
        definition.fields.as_ref().unwrap().value[0].as_str(),
        "request"
    );
    assert!(matches!(
        catalog.resources.agents[&active.route.value.agent.identity]
            .tools
            .as_ref()
            .unwrap()
            .value,
        ToolPolicy::None {}
    ));
    assert_eq!(
        catalog
            .compute
            .default
            .as_ref()
            .unwrap()
            .value
            .identity
            .name,
        "deep"
    );
    assert_eq!(catalog.resources.harnesses.len(), 1);
}

#[test]
fn no_agent_tool_policy_is_not_unrestricted_authority() {
    let f = Fixture::new();
    let path = f.write("project.toml", &custom("[agents.unspecified]\n[routes.task]\nagent = 'agents.unspecified'\nworkflow = 'workflows.notes'"));
    let graph = ImportGraph::load(&path, &()).unwrap();
    assert!(
        Catalog::resolve(None, &graph)
            .unwrap_err()
            .message
            .contains("no unrestricted fallback")
    );
}

#[test]
fn dangling_imported_type_cannot_infer_a_route_from_another_name() {
    let f = Fixture::new();
    let path = f.write("project.toml", &custom("use = 'compositions.local'\n[compositions.local]\ntypes = { renamed = 'types.task' }\n[compositions.local.routes.task]\nagent = 'agents.reader'\nworkflow = 'workflows.notes'"));
    let graph = ImportGraph::load(&path, &()).unwrap();
    assert!(
        Catalog::resolve(None, &graph)
            .unwrap_err()
            .message
            .contains("renamed")
    );
}

#[test]
fn route_override_preserves_other_routes_and_branch_landing_binding() {
    let f = Fixture::new();
    let path = f.write(
        "project.toml",
        &format!(
            r#"
schema = 2
use = "compositions.delivery"
[compositions.delivery]
types = {{ task = "types.task", notes = "types.task" }}
default_type = "task"
compute = {{ default = "compute.normal" }}
[compositions.delivery.routes.task]
agent = "agents.writer"
workflow = "workflows.branch"
[compositions.delivery.routes.notes]
agent = "agents.reader"
workflow = "workflows.notes"
[compositions.delivery.bindings.landing]
"workflows.branch" = "landings.local"
[routes.task]
agent = "agents.reader"
workflow = "workflows.branch"
{RESOURCES}
"#
        ),
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let catalog = Catalog::resolve(None, &graph).unwrap();
    assert_eq!(catalog.types.len(), 2);
    let task = &catalog.types["task"];
    assert_eq!(task.route.value.agent.identity.name, "reader");
    assert_eq!(task.route.origins.len(), 2);
    assert_eq!(catalog.types["notes"].route.origins.len(), 1);
    assert!(
        catalog
            .bindings
            .contains_key(&task.route.value.workflow.identity)
    );
}

#[test]
fn imported_default_settings_do_not_override_project_settings() {
    let f = Fixture::new();
    f.write("bundle.toml", &format!("schema = 2\n[issues]\ndefault_type = 'not_active'\n[exports.compositions]\nlocal = 'compositions.local'\n{RESOURCES}\n{COMPOSITION}"));
    let path = f.write(
        "project.toml",
        "schema = 2\nuse = 'team.compositions.local'\n[imports]\nteam = 'bundle.toml'\n",
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let catalog = Catalog::resolve(None, &graph).unwrap();
    assert_eq!(catalog.default_type.as_ref().unwrap().value, "task");
}

#[test]
fn user_default_setting_is_not_silently_rebound_by_project_composition() {
    let f = Fixture::new();
    let user = f.write(
        "user.toml",
        "schema = 2\n[issues]\ndefault_type = 'user_only'\n",
    );
    let project = f.write(
        "project.toml",
        &format!("schema = 2\nuse = 'compositions.local'\n{RESOURCES}\n{COMPOSITION}"),
    );
    let user = ImportGraph::load(&user, &()).unwrap();
    let project = ImportGraph::load(&project, &()).unwrap();
    let error = Catalog::resolve(Some(&user), &project).unwrap_err();
    assert!(error.message.contains("user_only"));
    assert_eq!(error.origin.unwrap().bundle, user.root);
}

const POLICIES: &str = r#"
use = "compositions.selected"
[types.both]
extends = "types.task"
repository = "optional"
[types.personal]
extends = "types.both"
repository = "forbidden"
[types.child]
extends = "types.personal"
fields = ["repository"]
[workflows.either]
extends = "workflows.notes"
workspace = "repository_or_session"
[compositions.base]
default_type = "task"
default_type_without_repository = "both"
[compositions.base.routes]
task = { agent = "agents.reader", workflow = "workflows.notes" }
both = { agent = "agents.reader", workflow = "workflows.either" }
memo = { type = "types.child", agent = "agents.reader", workflow = "workflows.either" }
[compositions.selected]
extends = "compositions.base"
default_type_without_repository = "memo"
"#;

#[test]
fn filing_policy_is_inherited_replaced_and_independent_of_answers() {
    let f = Fixture::new();
    let path = f.write("project.toml", &custom(POLICIES));
    let graph = ImportGraph::load(&path, &()).unwrap();
    let catalog = Catalog::resolve(None, &graph).unwrap();
    for (name, policy, with, without) in [
        ("task", RepositoryPolicy::Required, true, false),
        ("both", RepositoryPolicy::Optional, true, true),
        ("memo", RepositoryPolicy::Forbidden, false, true),
    ] {
        let (_, ty) = catalog.select_type(Some(name)).unwrap();
        assert_eq!(ty.repository_policy(), policy);
        for (checkout, allowed) in [(false, without), (true, with)] {
            let result = catalog.select_for_filing(Some(name), checkout);
            if allowed {
                assert!(std::ptr::eq(result.unwrap().1, ty));
            } else {
                let hint = if checkout { "omit --repo" } else { "--repo ." };
                assert!(result.unwrap_err().message.contains(hint));
            }
        }
    }
    let (_, memo) = catalog.select_for_filing(None, false).unwrap();
    assert_eq!(
        memo.fields.as_ref().unwrap().value[0].as_str(),
        "repository"
    );
    let sources = &memo.repository.as_ref().unwrap().origins;
    assert_eq!(sources[0].field, ["types", "both", "repository"]);
    assert_eq!(sources[1].field, ["types", "personal", "repository"]);
    assert_eq!(catalog.default_for(false).unwrap().origins.len(), 2);
    assert_eq!(catalog.default_for(true).unwrap().value, "task");

    let project = f.write(
        "override.toml",
        "schema = 2\n[issues]\ndefault_type_without_repository = 'both'",
    );
    let overlay = ImportGraph::load(&project, &()).unwrap();
    let replaced = Catalog::resolve(Some(&graph), &overlay).unwrap();
    let default = replaced.default_for(false).unwrap();
    assert_eq!(default.value, "both");
    assert_eq!(default.origins[2].bundle, overlay.root);
    assert_eq!(replaced.default_for(true).unwrap().value, "task");
}

#[test]
fn omitted_defaults_never_select_an_incompatible_or_first_type() {
    let f = Fixture::new();
    let base = "[routes.task]\nagent = 'agents.reader'\nworkflow = 'workflows.notes'";
    for (settings, optional, with, without) in [
        ("", true, None, None),
        ("default_type = 'task'", false, Some("task"), None),
        ("default_type = 'task'", true, Some("task"), Some("task")),
        (
            "default_type_without_repository = 'task'",
            true,
            None,
            Some("task"),
        ),
    ] {
        let mut text = custom(&format!("[issues]\n{settings}\n{base}"));
        if optional {
            text = text.replace("[types.task]", "[types.task]\nrepository = 'optional'");
        }
        let path = f.write("defaults.toml", &text);
        let graph = ImportGraph::load(&path, &()).unwrap();
        let catalog = Catalog::resolve(None, &graph).unwrap();
        for (checkout, expected) in [(true, with), (false, without)] {
            assert_eq!(
                catalog.default_for(checkout).map(|f| f.value.as_str()),
                expected
            );
            assert_eq!(
                catalog.select_for_filing(None, checkout).is_ok(),
                expected.is_some()
            );
        }
    }
}

#[test]
fn activation_rejects_incompatible_contexts_and_missing_execution_before_launch() {
    let f = Fixture::new();
    let text = custom(POLICIES);
    for (candidate, reason) in [
        (
            text.replace("repository_or_session", "issue_worktree"),
            "issue_worktree",
        ),
        (
            text.replace("repository_or_session", "project_root"),
            "project_root",
        ),
        (
            text.replace("default_type = \"task\"", "default_type = \"memo\""),
            "with a repository",
        ),
        (
            text.replace("= \"memo\"", "= \"task\""),
            "without a repository",
        ),
        (text.replace("= \"memo\"", "= \"missing\""), "not active"),
        (
            text.replace("default = 'compute.normal'", ""),
            "default compute",
        ),
        (text.replace("none = [], ", ""), "cannot enforce tool mode"),
        (text.replace("not-executed", " "), "command"),
        (
            format!(
                "{text}\n[agents.reader.integrations.search]\ntransport = 'stdio'\ncommand = 'never'"
            ),
            "cannot deliver",
        ),
        (
            format!("{text}\n[bindings.landing]\n'workflows.either' = 'landings.local'"),
            "branch landing",
        ),
    ] {
        let path = f.write("invalid.toml", &candidate);
        let graph = ImportGraph::load(&path, &()).unwrap();
        let error = Catalog::resolve(None, &graph).unwrap_err();
        assert!(
            error.origin.is_some() && error.message.contains(reason),
            "{error}"
        );
    }
}
