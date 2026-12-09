//! Harness capability validation and launcher shell helpers.

use std::collections::BTreeMap;
use std::path::Path;

use trk_core::error::{Code, Error, Result};

use trk_core::config_v2::{Harness, IntegrationTransport, Reasoning, ToolMode};

#[path = "harness_template.rs"]
pub(crate) mod template;
/// Check a resolved schema-2 binding before rendering or executing anything.
/// Overrides must be checked again with the final model and adapter.
pub fn validate_binding(
    adapter: &Harness,
    model: Option<&str>,
    reasoning: Option<Reasoning>,
    tools: ToolMode,
    integrations: &[IntegrationTransport],
) -> Result<()> {
    let invalid = |message: String| Error::new(Code::ConfigInvalid, message);
    if !adapter
        .tool_policy
        .as_ref()
        .is_some_and(|policies| policies.contains_key(&tools))
    {
        return Err(invalid(format!(
            "adapter cannot enforce tool mode {tools:?}"
        )));
    }
    for transport in integrations {
        if !adapter.integrations.as_ref().is_some_and(|supported| {
            supported.iter().any(|candidate| {
                matches!(
                    (candidate, transport),
                    (IntegrationTransport::Stdio, IntegrationTransport::Stdio)
                        | (IntegrationTransport::Http, IntegrationTransport::Http)
                )
            })
        }) {
            return Err(invalid(format!(
                "adapter cannot deliver {transport:?} integrations"
            )));
        }
    }
    if let Some(models) = &adapter.models {
        let model = model.ok_or_else(|| invalid("adapter requires an explicit model".into()))?;
        if !models.contains_key(model) {
            return Err(invalid(format!("adapter does not support model '{model}'"))
                .with_hint("select a declared model, or explicitly extend the adapter's models capability map"));
        }
    }
    if let Some(level) = reasoning {
        if !adapter
            .reasoning_args
            .as_ref()
            .and_then(|levels| levels.get(&level))
            .is_some_and(|args| !args.is_empty())
        {
            return Err(invalid(format!(
                "adapter cannot express reasoning {level:?}"
            )));
        }
        let supported = model
            .and_then(|model| adapter.models.as_ref()?.get(model))
            .is_some_and(|levels| levels.contains(&level));
        if !supported {
            return Err(invalid(format!(
                "adapter has no model capability for reasoning {level:?} with model {model:?}"
            )));
        }
    }
    Ok(())
}

/// Is `cmd` an executable on PATH (or an existing path)?
pub fn installed(cmd: &str) -> bool {
    if cmd.contains('/') {
        return Path::new(cmd).exists();
    }
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
        .unwrap_or(false)
}

pub fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Expand placeholders in the template only; inserted values remain literal.
pub fn subst(s: &str, vars: &BTreeMap<&str, String>) -> String {
    let mut out = String::with_capacity(s.len());
    for part in s.split_inclusive('}') {
        let substitution = part
            .strip_suffix('}')
            .and_then(|part| part.rsplit_once('{'))
            .and_then(|(literal, key)| vars.get(key).map(|value| (literal, value.as_str())));
        let (literal, value) = substitution.unwrap_or(("", part));
        out.push_str(literal);
        out.push_str(value);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(sh_quote("abc"), "abc");
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
        assert_eq!(sh_quote(""), "''");
    }

    #[test]
    fn substitution() {
        let mut v = BTreeMap::new();
        v.insert("name", "trk-x".to_string());
        assert_eq!(subst("--name={name} {other}", &v), "--name=trk-x {other}");
    }

    #[test]
    fn substitution_does_not_expand_inserted_values() {
        let keys = ["cwd", "name", "shell_command", "text", "title"];
        let value = "{name} {text} {title} {cwd} {shell_command} '\"; $(echo literal)\n雪";
        for key in keys {
            let mut vars = BTreeMap::from(keys.map(|key| (key, format!("expanded-{key}"))));
            vars.insert(key, value.to_owned());
            assert_eq!(
                subst(&format!("before {{{key}}} after"), &vars),
                format!("before {value} after")
            );
        }
    }

    #[test]
    fn substitution_preserves_literal_braces_and_unknown_placeholders() {
        let vars = BTreeMap::from([("name", "雪".to_owned()), ("empty", String::new())]);
        assert_eq!(
            subst(
                "é {other} {name}{empty}{name} {{name}} { unfinished {name",
                &vars
            ),
            "é {other} 雪雪 {雪} { unfinished {name"
        );
    }
}
