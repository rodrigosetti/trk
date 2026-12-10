use serde_json::json;
use trk_core::error::{Code, Error, Result, bad_args};

use crate::env::Env;
use crate::render::Out;

pub(super) fn run(env: &Env, issue_type: Option<&str>, verbose: bool) -> Result<Out> {
    let schema = &env.schema2;
    let issue_type = issue_type.unwrap_or(&env.user.issues.default_type).trim();
    let active = schema.catalog.types.get(issue_type).ok_or_else(|| {
        Error::new(
            Code::InvalidField,
            format!("unknown active issue type '{issue_type}'"),
        )
        .with_detail(
            "allowed",
            json!(schema.catalog.types.keys().collect::<Vec<_>>()),
        )
        .with_hint("select an active type from the resolved catalog")
    })?;
    let fields = &schema.catalog.resources.types[&active.selection.value.identity]
        .fields
        .as_ref()
        .expect("resolved active types declare or inherit fields")
        .value;
    let mut text = format!("Required fields for {issue_type}:\n");
    if fields.is_empty() {
        text.push_str("  (no required fields)\n");
    } else {
        for name in fields {
            text.push_str(&format!("  --field {}=TEXT\n", name.as_str()));
        }
    }
    let mut data = json!({"type": issue_type, "fields": fields});
    if verbose {
        let detail = schema.type_field(issue_type).expect("active type");
        data["origin"] = detail.origin;
        text.push_str("Origin:\n");
        text.push_str(&serde_json::to_string_pretty(&data["origin"]).expect("serializable origin"));
        text.push('\n');
    }
    Ok(Out::Text(text, data))
}

pub(super) fn parse_answers(fields: Vec<String>) -> Result<Option<Vec<(String, String)>>> {
    if fields.is_empty() {
        return Ok(None);
    }
    fields
        .into_iter()
        .map(|field| {
            let (name, text) = field
                .split_once('=')
                .ok_or_else(|| bad_args("--field requires NAME=TEXT"))?;
            Ok((name.to_owned(), text.to_owned()))
        })
        .collect::<Result<_>>()
        .map(Some)
}
