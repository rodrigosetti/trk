use serde_json::json;
use trk_core::error::{Code, Error, Result, bad_args};

use crate::env::Env;
use crate::render::Out;

pub(super) fn run(env: &Env, issue_type: Option<&str>) -> Result<Out> {
    let schema = env.schema2.as_ref().ok_or_else(|| {
        Error::new(
            Code::InvalidField,
            "named fields require schema-2 configuration",
        )
        .with_hint("legacy projects use trk create TITLE -d DESCRIPTION")
    })?;
    let issue_type = issue_type.unwrap_or(&env.user.issues.default_type).trim();
    let fields = schema.type_field(issue_type).ok_or_else(|| {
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
    let mut text = format!("Required fields for {issue_type}:\n");
    if fields.fields.is_empty() {
        text.push_str("  (no required fields)\n");
    } else {
        for name in &fields.fields {
            text.push_str(&format!("  --field {name}=TEXT\n"));
        }
    }
    Ok(Out::Text(
        text,
        json!({"type": issue_type, "fields": fields.fields, "origin": fields.origin}),
    ))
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
