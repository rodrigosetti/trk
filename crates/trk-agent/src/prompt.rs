//! Issue context and literal filing text shared by compiled prompts.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use trk_core::error::{Code, Error, Result};

/// Preserve both historical descriptions and structured answers in launch plans.
pub fn issue_context(issue: &Value) -> Value {
    let mut issue = issue.clone();
    let Some(object) = issue.as_object_mut() else {
        return issue;
    };
    match object
        .get("content")
        .and_then(|content| content["kind"].as_str())
    {
        Some("fields") => {
            object.remove("description");
        }
        Some("legacy_description") => {
            if let Some(text) = object["content"]["text"].as_str() {
                object.insert("description".into(), Value::String(text.to_owned()));
            }
        }
        None => {
            let text = object
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            object.insert(
                "content".into(),
                json!({"kind": "legacy_description", "text": text}),
            );
        }
        _ => {}
    }
    issue
}

/// Insert the same normalized issue into every rendering surface's variables.
///
/// # Errors
/// Returns a configuration error if the template variables are not a JSON object.
pub fn rendering_context(issue: &Value, mut variables: Value) -> Result<Value> {
    variables
        .as_object_mut()
        .ok_or_else(|| Error::new(Code::ConfigInvalid, "prompt variables must be an object"))?
        .insert("issue".into(), issue_context(issue));
    Ok(variables)
}

/// Render original filing text as data, never as `MiniJinja` source.
pub fn issue_text(issue: &Value) -> String {
    let content = &issue["content"];
    match content["kind"].as_str() {
        Some("legacy_description") => content["text"].as_str().unwrap_or("").to_owned(),
        Some("fields") => {
            let Some(answers) = content["answers"].as_object() else {
                return String::new();
            };
            let fields = content["fields"].as_array().map_or(&[][..], Vec::as_slice);
            let mut text = String::new();
            let mut append = |name: &str, answer: &str| {
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str("## ");
                text.push_str(name);
                text.push_str("\n\n");
                text.push_str(answer);
            };
            for name in fields.iter().filter_map(Value::as_str) {
                if let Some(answer) = answers.get(name).and_then(Value::as_str) {
                    append(name, answer);
                }
            }
            // Preserve historical answers even if their snapshot omitted the name.
            for (name, answer) in answers {
                if !fields
                    .iter()
                    .any(|field| field.as_str() == Some(name.as_str()))
                    && let Some(answer) = answer.as_str()
                {
                    append(name, answer);
                }
            }
            text
        }
        _ => issue["description"].as_str().unwrap_or("").to_owned(),
    }
}

/// Reject stale assignments before a launch acquires a claim or prepares work.
///
/// # Errors
/// Rejects non-string tag names and assignments with no matching project definition.
pub fn validate_assigned_tags(issue: &Value, tags: &BTreeMap<String, String>) -> Result<()> {
    for name in issue["tags"].as_array().into_iter().flatten() {
        let name = name
            .as_str()
            .ok_or_else(|| Error::new(Code::ConfigInvalid, "assigned tag names must be strings"))?;
        if !tags.contains_key(name) {
            let id = issue["id"].as_str().unwrap_or_default();
            return Err(Error::new(
                Code::ConfigInvalid,
                format!("assigned tag {name:?} has no project definition"),
            )
            .with_issue(id)
            .with_hint(format!(
                "remove it with `trk edit {id} --remove-tag {name}` or restore [tags].{name} in .trk/config.toml"
            )));
        }
    }
    Ok(())
}

/// Append project-approved descriptions as literal text in stable name order.
pub(crate) fn append_tag_instructions(
    briefing: &mut String,
    issue: &Value,
    tags: &BTreeMap<String, String>,
) -> Result<()> {
    validate_assigned_tags(issue, tags)?;
    let Some(assigned) = issue["tags"].as_array().filter(|names| !names.is_empty()) else {
        return Ok(());
    };
    briefing.push_str("\n\n## Tag instructions");
    for (name, description) in tags {
        if assigned
            .iter()
            .any(|assigned| assigned.as_str() == Some(name.as_str()))
        {
            briefing.push_str("\n\n### ");
            briefing.push_str(name);
            briefing.push_str("\n\n");
            briefing.push_str(description);
        }
    }
    Ok(())
}
