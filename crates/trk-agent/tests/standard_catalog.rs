//! Consumer-facing checks for the shipped authoring resources, not a second resolver.
#![forbid(unsafe_code)]
#![allow(
    clippy::unwrap_used,
    reason = "catalog fixtures must load and render successfully"
)]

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

#[allow(
    clippy::panic,
    reason = "a non-file contract fails this conformance test"
)]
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
            .map(trk_core::config_v2::Name::as_str)
            .collect::<BTreeSet<_>>();
        assert_eq!(expected.len(), fields.len(), "{name}: duplicate field");
        let answers = example["answers"].as_table().unwrap();
        assert_eq!(
            answers.keys().map(String::as_str).collect::<BTreeSet<_>>(),
            expected,
            "{name}: filing inputs must match the declared required fields"
        );
        assert_ne!(example["title"].as_str().unwrap().trim(), "");
        let issue = json!({
            "id": "sample-abc",
            "title": example["title"].as_str().unwrap(),
            "content": {
                "kind": "fields",
                "fields": fields.iter().map(trk_core::config_v2::Name::as_str).collect::<Vec<_>>(),
                "answers": answers,
            }
        });
        let rendered = render_contract(&env, &manifest, name, &issue);
        assert!(rendered.starts_with(&format!("# {name} task contract\n")));
        assert!(rendered.contains("## Completion evidence"));
        for (field, answer) in answers {
            let answer = answer.as_str().unwrap();
            assert!(
                !answer.trim().is_empty(),
                "{name}.{field}: blank filing text"
            );
            assert!(
                !rendered.contains(answer),
                "{name}: contract must not repeat original text for {field}"
            );
        }
    }
}
