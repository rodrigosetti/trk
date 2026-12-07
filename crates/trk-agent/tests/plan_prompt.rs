use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use trk_agent::agent::AgentDef;
use trk_agent::plan_prompt::PlanRenderer;
use trk_agent::prompt::{self, PromptInput, issue_context, issue_text, rendering_context};
use trk_core::config::{ConfigDir, UserConfig};
use trk_core::config_v2::graph::{ImportGraph, ResolvedReference, ResourceKind};
use trk_core::config_v2::resources::{AssetIdentity, EmbeddedBundle};

fn put(root: &Path, name: &str, text: &str) -> PathBuf {
    let path = root.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

fn selected(graph: &ImportGraph<'_>, name: &str) -> ResolvedReference {
    graph
        .resolve(
            &graph.root,
            ResourceKind::Prompt,
            name,
            &["agents", "writer", "instructions"],
        )
        .unwrap()
}

#[test]
fn project_and_user_cannot_shadow_bundle_includes() {
    let dir = tempfile::tempdir().unwrap();
    let path = put(
        dir.path(),
        "project/config.toml",
        "schema = 2\n[imports]\nlib = '../library/bundle.toml'\n",
    );
    let user = put(dir.path(), "user/config.toml", "schema = 2\n");
    put(
        dir.path(),
        "library/bundle.toml",
        r#"schema = 2
[exports.prompts]
public = 'prompts.private'
[prompts.private]
source = 'file'
path = 'templates/main.j2'
"#,
    );
    let main = put(
        dir.path(),
        "library/templates/main.j2",
        "{% include 'rules.j2' %}",
    );
    let rules = put(dir.path(), "library/rules.j2", "library {{ issue.id }}");
    put(dir.path(), "project/rules.j2", "project shadow");
    put(dir.path(), "user/rules.j2", "user shadow");
    let graph = ImportGraph::load(&path, &()).unwrap();
    let user = ImportGraph::load(&user, &()).unwrap();
    let reference = selected(&graph, "lib.prompts.public");
    let fragments = PlanRenderer::new(Some(&user), &graph)
        .render(&reference, &json!({"issue": {"id": "trk-123"}}))
        .unwrap();
    assert_eq!(fragments[0].text, "library trk-123");
    assert_eq!(
        fragments[0].sources[0].identity,
        Some(AssetIdentity::File(main.canonicalize().unwrap()))
    );
    assert_eq!(
        fragments[0].sources[1].identity,
        Some(AssetIdentity::File(rules.canonicalize().unwrap()))
    );
    assert!(
        fragments[0]
            .sources
            .iter()
            .all(|source| source.bundle == reference.identity.bundle)
    );
}

#[test]
fn inherited_content_includes_stay_with_the_content_owner() {
    let dir = tempfile::tempdir().unwrap();
    let parent = put(
        dir.path(),
        "parent/bundle.toml",
        r#"schema = 2
[exports.prompts]
inline = 'prompts.inline'
file = 'prompts.file'
[prompts.inline]
source = 'inline'
text = "{% include 'rules.j2' %}"
[prompts.file]
source = 'file'
path = 'main.j2'
"#,
    );
    put(dir.path(), "parent/main.j2", "{% include 'rules.j2' %}");
    put(dir.path(), "parent/rules.j2", "parent rules");
    let path = put(
        dir.path(),
        "child/config.toml",
        r#"schema = 2
[imports]
parent = '../parent/bundle.toml'
[prompts.inline]
source = 'extends'
extends = 'parent.prompts.inline'
[prompts.file]
source = 'extends'
extends = 'parent.prompts.file'
[prompts.replaced]
source = 'inline'
extends = 'parent.prompts.inline'
text = "{% include 'rules.j2' %}"
"#,
    );
    put(dir.path(), "child/rules.j2", "child rules");
    let graph = ImportGraph::load(&path, &()).unwrap();
    let renderer = PlanRenderer::new(None, &graph);
    for name in ["prompts.inline", "prompts.file"] {
        let fragments = renderer
            .render(&selected(&graph, name), &json!({}))
            .unwrap();
        assert_eq!(fragments[0].text, "parent rules");
        assert_eq!(fragments[0].lineage.len(), 2);
        assert_eq!(
            fragments[0].origins.last().unwrap().bundle,
            trk_core::config_v2::graph::BundleId::File(parent.canonicalize().unwrap())
        );
    }
    let fragments = renderer
        .render(&selected(&graph, "prompts.replaced"), &json!({}))
        .unwrap();
    assert_eq!(fragments[0].text, "child rules");
    assert_eq!(fragments[0].origins.len(), 2);
    assert_eq!(
        fragments[0].sources[0].identity,
        Some(AssetIdentity::File(path.canonicalize().unwrap()))
    );
}

#[test]
fn recursive_guidance_is_depth_first_ordered_and_allows_shared_fragments() {
    let dir = tempfile::tempdir().unwrap();
    let path = put(
        dir.path(),
        "config.toml",
        r#"schema = 2
[prompts.root]
source = 'inline'
text = 'root'
append_guidance = ['prompts.left', 'prompts.right']
[prompts.left]
source = 'inline'
text = 'left'
append_guidance = ['prompts.shared']
[prompts.right]
source = 'inline'
text = 'right'
append_guidance = ['prompts.shared']
[prompts.shared]
source = 'inline'
text = 'shared'
"#,
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let fragments = PlanRenderer::new(None, &graph)
        .render(&selected(&graph, "prompts.root"), &json!({}))
        .unwrap();
    assert_eq!(
        fragments
            .iter()
            .map(|fragment| fragment.text.as_str())
            .collect::<Vec<_>>(),
        ["root", "left", "shared", "right", "shared"]
    );
}

#[test]
fn guidance_cycles_report_the_complete_reference_path_and_origin() {
    let dir = tempfile::tempdir().unwrap();
    let path = put(
        dir.path(),
        "config.toml",
        r#"schema = 2
[prompts.first]
source = 'inline'
text = 'first'
append_guidance = ['prompts.second']
[prompts.second]
source = 'inline'
text = 'second'
append_guidance = ['prompts.first']
"#,
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let error = PlanRenderer::new(None, &graph)
        .render(&selected(&graph, "prompts.first"), &json!({}))
        .unwrap_err();
    let detail = error.to_json();
    assert!(error.to_string().contains("prompt guidance cycle"));
    assert!(error.to_string().contains("append_guidance.0"));
    assert_eq!(
        detail["reference_chain"]
            .as_array()
            .unwrap()
            .iter()
            .map(|reference| reference["identity"]["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["first", "second", "first"]
    );
    assert!(detail["hint"].as_str().unwrap().contains("append_guidance"));
}

#[test]
fn strict_variables_and_missing_absolute_assets_are_actionable() {
    let dir = tempfile::tempdir().unwrap();
    let path = put(
        dir.path(),
        "config.toml",
        r#"schema = 2
[prompts.undefined]
source = 'inline'
text = '{{ absent }}'
[prompts.include]
source = 'inline'
text = "{% include 'missing.j2' %}"
[prompts.file]
source = 'file'
path = 'missing.j2'
"#,
    );
    let graph = ImportGraph::load(&path, &()).unwrap();
    let renderer = PlanRenderer::new(None, &graph);
    let error = renderer
        .render(&selected(&graph, "prompts.undefined"), &json!({}))
        .unwrap_err();
    assert!(error.to_string().contains("undefined"));
    for name in ["prompts.include", "prompts.file"] {
        let error = renderer
            .render(&selected(&graph, name), &json!({}))
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains(dir.path().join("missing.j2").to_str().unwrap()),
            "{error}"
        );
        assert!(
            error.to_string().contains("agents.writer.instructions"),
            "{error}"
        );
        assert!(!error.to_json()["origins"].as_array().unwrap().is_empty());
    }
}

#[test]
fn user_graph_prompts_resolve_without_a_project_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let path = put(dir.path(), "project/config.toml", "schema = 2\n");
    let user_path = put(
        dir.path(),
        "user/config.toml",
        "schema = 2\n[prompts.local]\nsource = 'inline'\ntext = \"{% include 'only-project.j2' %}\"\n",
    );
    put(dir.path(), "project/only-project.j2", "must not leak");
    let graph = ImportGraph::load(&path, &()).unwrap();
    let user = ImportGraph::load(&user_path, &()).unwrap();
    let error = PlanRenderer::new(Some(&user), &graph)
        .render(&selected(&user, "prompts.local"), &json!({}))
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains(dir.path().join("user/only-project.j2").to_str().unwrap()),
        "{error}"
    );
}

#[test]
fn embedded_templates_keep_binary_asset_identity_without_host_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let path = put(
        dir.path(),
        "config.toml",
        "schema = 2\n[imports]\nlib = 'builtin:fixture@1'\n",
    );
    put(dir.path(), "rules.j2", "host shadow");
    let bundle = EmbeddedBundle {
        identifier: "builtin:fixture@1".into(),
        version: "1.2.3".into(),
        binary: "fixture-binary".into(),
        manifest: "bundle/config.toml".into(),
        files: BTreeMap::from([
            (PathBuf::from("bundle/config.toml"), "schema = 2\n[exports.prompts]\npublic = 'prompts.main'\n[prompts.main]\nsource = 'inline'\ntext = \"{% include 'rules.j2' %}\"\n".into()),
            (PathBuf::from("bundle/rules.j2"), "embedded".into()),
        ]),
    };
    let identity = bundle.identity();
    let provider = BTreeMap::from([(bundle.identifier.clone(), bundle)]);
    let graph = ImportGraph::load(&path, &provider).unwrap();
    let fragments = PlanRenderer::new(None, &graph)
        .render(&selected(&graph, "lib.prompts.public"), &json!({}))
        .unwrap();
    assert_eq!(fragments[0].text, "embedded");
    for (source, path) in fragments[0]
        .sources
        .iter()
        .zip(["bundle/config.toml", "bundle/rules.j2"])
    {
        assert_eq!(
            source.identity,
            Some(AssetIdentity::Embedded {
                bundle: identity.clone(),
                path: PathBuf::from(path)
            })
        );
    }
}

fn briefing(issue: &Value, template: Option<&str>) -> String {
    let dir = tempfile::tempdir().unwrap();
    let config = UserConfig::default();
    let agent: AgentDef = serde_json::from_value(
        json!({"name": "writer", "briefing": template.map(|_| "briefing.j2")}),
    )
    .unwrap();
    if let Some(template) = template {
        put(dir.path(), "briefing.j2", template);
    }
    let input = PromptInput {
        issue,
        epics: &[],
        project_root: dir.path(),
        config: &config,
        issue_type: "historical",
        type_description: "catalog metadata is not an answer",
        type_guidance: None,
        agent: &agent,
        worktree: None,
        base: "main",
        verify: "",
        actor: "agent:test",
        harness: None,
    };
    prompt::briefing(&ConfigDir::with_user_dir(dir.path(), None), &input, None).unwrap()
}

#[test]
fn named_answers_preserve_originals_order_and_literal_template_text_without_description() {
    let literal = "  {{ issue.id }}\n{% include 'not-executed' %}\n# Markdown remains\n";
    let issue = json!({
        "id": "trk-123", "title": "Historical issue", "description": "must not leak",
        "content": {"kind": "fields", "fields": ["z_first", "a_second", "retired"],
            "origin": {"manifest": "old.toml"},
            "answers": {"a_second": "second", "retired": "historical answer", "z_first": literal, "unlisted": "retain this too"}}
    });
    let context = issue_context(&issue);
    assert_eq!(context["content"], issue["content"]);
    assert!(context.get("description").is_none());
    assert_eq!(issue["description"], "must not leak");
    assert_eq!(
        rendering_context(&issue, json!({"issue": "stale", "actor": "agent:test"}))["issue"],
        context
    );
    let text = format!(
        "## z_first\n\n{literal}\n\n## a_second\n\nsecond\n\n## retired\n\nhistorical answer\n\n## unlisted\n\nretain this too"
    );
    assert_eq!(issue_text(&issue), text);
    assert!(briefing(&issue, None).starts_with(&format!(
        "Work on trk-123 \"Historical issue\".\n\n{text}\n"
    )));
    let template = "{{ issue.content.answers.z_first }}|{{ issue.content.answers.retired }}|{% if issue.description is defined %}unexpected description{% else %}absent{% endif %}";
    assert!(
        briefing(&issue, Some(template))
            .starts_with(&format!("{literal}|historical answer|absent"))
    );
}

#[test]
fn legacy_text_stays_verbatim_in_tagged_and_description_only_contexts() {
    let text = "  Original {{ untouched }}\n{% include 'not-executed' %}\n\n";
    let old = json!({"id": "trk-123", "title": "Legacy", "description": text});
    let tagged = json!({"id": "trk-123", "title": "Legacy", "content": {"kind": "legacy_description", "text": text}});
    for issue in [&old, &tagged] {
        assert_eq!(issue_text(issue), text);
        let context = issue_context(issue);
        assert_eq!(context["description"], text);
        assert_eq!(context["content"]["text"], text);
        assert!(
            briefing(
                issue,
                Some("{{ issue.description }}|{{ issue.content.text }}")
            )
            .starts_with(&format!("{text}|{text}"))
        );
        assert!(
            briefing(issue, None).starts_with(&format!("Work on trk-123 \"Legacy\".\n\n{text}\n"))
        );
    }
    let empty = json!({"description": "not a fallback", "content": {"kind": "fields", "fields": [], "answers": {}, "origin": null}});
    assert_eq!(issue_text(&empty), "");
    assert!(issue_context(&empty).get("description").is_none());
}

#[test]
fn issue_content_is_inserted_as_unescaped_data_in_plan_templates() {
    let dir = tempfile::tempdir().unwrap();
    let path = put(
        dir.path(),
        "config.toml",
        "schema = 2\n[prompts.main]\nsource = 'file'\npath = 'prompt.html'\n",
    );
    put(
        dir.path(),
        "prompt.html",
        "{{ issue.title }}|{{ issue.content.kind }}|{% if issue.content.kind == 'fields' %}{% for field in issue.content.fields %}{{ issue.content.answers[field] }}{% endfor %}{% else %}{{ issue.content.text }}{% endif %}|{% if issue.description is defined %}{{ issue.description }}{% else %}absent{% endif %}",
    );
    let original = "  <repro> & {{ undefined }}\n{% include 'never-read.j2' %}\n";
    let graph = ImportGraph::load(&path, &()).unwrap();
    for (issue, expected) in [
        (
            json!({
                "title": "Independent title",
                "description": "not a schema-2 prompt input",
                "content": {
                    "kind": "fields",
                    "fields": ["filing"],
                    "origin": {"manifest": "historical.toml"},
                    "answers": {"filing": original}
                }
            }),
            format!("Independent title|fields|{original}|absent"),
        ),
        (
            json!({
                "title": "No answers",
                "description": "not an empty-fields fallback",
                "content": {"kind": "fields", "fields": [], "origin": null, "answers": {}}
            }),
            "No answers|fields||absent".into(),
        ),
        (
            json!({
                "title": "Tagged legacy",
                "description": "not the authoritative legacy text",
                "content": {"kind": "legacy_description", "text": original}
            }),
            format!("Tagged legacy|legacy_description|{original}|{original}"),
        ),
        (
            json!({"title": "Old reader", "description": original}),
            format!("Old reader|legacy_description|{original}|{original}"),
        ),
    ] {
        let context = rendering_context(&issue, json!({}));
        let fragments = PlanRenderer::new(None, &graph)
            .render(&selected(&graph, "prompts.main"), &context)
            .unwrap();
        assert_eq!(fragments[0].text, expected);
    }
}

#[test]
fn guidance_expansion_has_no_arbitrary_depth_cutoff() {
    let dir = tempfile::tempdir().unwrap();
    let mut manifest = String::from("schema = 2\n");
    for index in 0..160 {
        manifest.push_str(&format!(
            "[prompts.step_{index}]\nsource = 'inline'\ntext = '{index}'\n"
        ));
        if index < 159 {
            manifest.push_str(&format!(
                "append_guidance = ['prompts.step_{}']\n",
                index + 1
            ));
        }
    }
    let path = put(dir.path(), "config.toml", &manifest);
    let graph = ImportGraph::load(&path, &()).unwrap();
    let fragments = PlanRenderer::new(None, &graph)
        .render(&selected(&graph, "prompts.step_0"), &json!({}))
        .unwrap();
    assert_eq!(
        fragments
            .iter()
            .map(|fragment| fragment.text.as_str())
            .collect::<Vec<_>>(),
        (0..160).map(|index| index.to_string()).collect::<Vec<_>>()
    );
}
