use std::fmt::Write as _;

use serde::Deserialize;
use serde_json::{Value, json};
use trk_app::tracking::queries::Read;
use trk_core::config_v2::RepositoryPolicy;
use trk_core::error::{Code, Error, Result, bad_args};
use trk_core::repository::Checkout;

use crate::env::Env;
use crate::render::Out;

pub(super) fn discover(env: &Env, issue_type: Option<&str>, verbose: bool) -> Result<Value> {
    let schema = &env.schema2;
    let issue_type = issue_type.unwrap_or(&env.user.issues.default_type).trim();
    if issue_type.is_empty() {
        return Err(
            Error::new(Code::InvalidField, "no default type for this context")
                .with_hint("specify --type TYPE; for repository work use --repo . or --repo PATH"),
        );
    }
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
    let definition = &schema.catalog.resources.types[&active.selection.value.identity];
    let policy = definition.repository_policy();
    let fields = &definition
        .fields
        .as_ref()
        .ok_or_else(|| {
            Error::new(
                Code::ConfigInvalid,
                format!("missing fields for type '{issue_type}'"),
            )
        })?
        .value;
    let mut data = json!({"type": issue_type, "repository": policy, "fields": fields});
    if verbose {
        let detail = schema.type_field(issue_type)?;
        data["origin"] = detail.origin;
        data["context"] = env.catalog_context(issue_type);
    }
    Ok(data)
}

pub(super) fn run(
    env: &Env,
    checkout: Option<Checkout>,
    issue_type: Option<String>,
    verbose: bool,
) -> Result<Out> {
    #[derive(Deserialize)]
    struct Discovery<'a> {
        #[serde(rename = "type")]
        issue_type: &'a str,
        repository: RepositoryPolicy,
        fields: Vec<&'a str>,
    }
    let data: Value = crate::server::read(
        env,
        Read::Fields {
            checkout,
            issue_type,
            verbose,
        },
    )?;
    let Discovery {
        issue_type,
        repository: policy,
        fields,
    } = Discovery::deserialize(&data)?;
    let mut text = format!(
        "Repository: {}\nRequired fields for {issue_type}:\n",
        policy.as_str()
    );
    if fields.is_empty() {
        text.push_str("  (no required fields)\n");
    } else {
        for name in fields {
            let _ = writeln!(text, "  --field {name}=TEXT");
        }
    }
    if verbose {
        text.push_str("Origin:\n");
        text.push_str(&serde_json::to_string_pretty(&data["origin"])?);
        text.push('\n');
        text.push_str("Context:\n");
        text.push_str(&serde_json::to_string_pretty(&data["context"])?);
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
