//! Consumer-facing checks for the shipped authoring resources, not a second resolver.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use minijinja::{Environment, UndefinedBehavior};
use serde_json::{Value, json};
use trk_core::config_v2::{Manifest, Prompt};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn load_manifest(relative: &str) -> Manifest {
    let path = root().join(relative);
    Manifest::parse(&path, &std::fs::read_to_string(&path).unwrap()).unwrap()
}

fn contracts() -> Manifest {
    load_manifest("bundles/standard/contracts.toml")
}

fn environment() -> Environment<'static> {
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    env.set_loader(minijinja::path_loader(root().join("bundles/standard")));
    env
}

fn render_contract(
    env: &Environment<'_>,
    manifest: &Manifest,
    name: &str,
    issue: &Value,
) -> String {
    let (_, prompt) = manifest
        .prompts
        .iter()
        .find(|(key, _)| key.as_str() == format!("{name}_contract"))
        .unwrap();
    let Prompt::File { path, .. } = prompt else {
        panic!("contract must have a bundle-local template source");
    };
    env.get_template(path)
        .unwrap()
        .render(minijinja::value::Serde(json!({"issue": issue})))
        .unwrap()
}

#[test]
fn filing_examples_supply_exact_required_text_and_reach_every_contract() {
    let manifest = contracts();
    let examples: toml::Value = toml::from_str(
        &std::fs::read_to_string(root().join("examples/config-v2/standard-filings.toml")).unwrap(),
    )
    .unwrap();
    let examples = examples["examples"].as_table().unwrap();
    assert_eq!(examples.len(), manifest.types.len());
    let env = environment();
    for (name, definition) in &manifest.types {
        let name = name.as_str();
        let example = &examples[name];
        let fields = definition.fields.as_ref().unwrap();
        let expected = fields
            .iter()
            .map(|name| name.as_str())
            .collect::<BTreeSet<_>>();
        assert_eq!(expected.len(), fields.len(), "{name}: duplicate field");
        let answers = example["answers"].as_table().unwrap();
        assert_eq!(
            answers.keys().map(String::as_str).collect::<BTreeSet<_>>(),
            expected,
            "{name}: filing inputs must match the declared required fields"
        );
        assert!(!example["title"].as_str().unwrap().trim().is_empty());
        let issue = json!({
            "id": "sample-abc",
            "title": example["title"].as_str().unwrap(),
            "content": {
                "kind": "fields",
                "fields": fields.iter().map(|name| name.as_str()).collect::<Vec<_>>(),
                "answers": answers,
            }
        });
        let rendered = render_contract(&env, &manifest, name, &issue);
        for (field, answer) in answers {
            let answer = answer.as_str().unwrap();
            assert!(
                !answer.trim().is_empty(),
                "{name}.{field}: blank filing text"
            );
            assert!(
                rendered.contains(field),
                "{name}: lost answer label {field}"
            );
            assert!(
                rendered.contains(answer),
                "{name}: lost original text for {field}"
            );
        }
    }
}

#[test]
fn historical_and_template_looking_answers_are_preserved_as_data() {
    let manifest = contracts();
    let env = environment();
    let literal = "Run `{{ issue.id }}`.\n{% include \"not-a-template\" %}\nUnicode: café → ✓";
    let issue = json!({
        "id": "sample-abc",
        "title": "A historical bug report",
        "content": {
            "kind": "fields",
            "fields": ["testing_criteria", "how_to_reproduce", "retired_field"],
            "answers": {
                "how_to_reproduce": literal,
                "testing_criteria": "Preserve original Markdown and line breaks.",
                "retired_field": "Historical filing context remains readable.",
                "unrecognized_field": "Extra historical text must not be discarded."
            }
        }
    });
    let rendered = render_contract(&env, &manifest, "bug", &issue);
    for (field, answer) in issue["content"]["answers"].as_object().unwrap() {
        assert!(rendered.contains(field));
        assert!(rendered.contains(answer.as_str().unwrap()));
    }
    assert!(
        rendered.find("testing_criteria").unwrap() < rendered.find("how_to_reproduce").unwrap()
    );
    assert!(rendered.find("how_to_reproduce").unwrap() < rendered.find("retired_field").unwrap());
}

#[test]
fn legacy_content_needs_no_synthetic_named_answers() {
    let manifest = contracts();
    let env = environment();
    let text = "Historical description\n\n- Keep {{ this_literal }} unchanged.";
    for name in manifest.types.keys() {
        let rendered = render_contract(
            &env,
            &manifest,
            name.as_str(),
            &json!({
                "id": "sample-old",
                "title": "Legacy issue",
                "content": {"kind": "legacy_description", "text": text}
            }),
        );
        assert!(
            rendered.contains(text),
            "{} lost legacy text",
            name.as_str()
        );
    }
}

#[test]
fn field_answers_without_order_metadata_remain_readable() {
    let manifest = contracts();
    let env = environment();
    let rendered = render_contract(
        &env,
        &manifest,
        "research",
        &json!({
            "id": "sample-historical",
            "title": "Imported content",
            "content": {"kind": "fields", "answers": {
                "question": "Which persisted formats are supported?",
                "scope": "Published formats only.",
                "older_context": "Do not silently lose this older answer."
            }}
        }),
    );
    assert!(rendered.contains("Which persisted formats are supported?"));
    assert!(rendered.contains("Published formats only."));
    assert!(rendered.contains("Do not silently lose this older answer."));
}
