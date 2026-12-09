//! Harness capability validation and launcher shell helpers.

use std::collections::BTreeMap;
use std::ffi::OsStr;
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

/// Is `cmd` executable using the ambient PATH and current directory?
pub fn installed(cmd: &str) -> bool {
    std::env::current_dir()
        .is_ok_and(|cwd| executable(cmd, std::env::var_os("PATH").as_deref(), &cwd))
}

/// Discover an executable without running it, using an explicit PATH and absolute cwd.
pub fn executable(cmd: &str, path: Option<&OsStr>, cwd: &Path) -> bool {
    if cmd.contains('/') {
        return which::which_in(cmd, None::<&OsStr>, cwd).is_ok();
    }
    path.is_some_and(|path| {
        std::env::split_paths(path).any(|entry| {
            // Resolve before which sees the candidate: PATH tildes are literal
            // during exec, whereas which's PATH search expands them. Passing
            // candidates directly also handles cwd names containing PATH separators.
            let mut candidate = if entry.is_absolute() {
                entry
            } else {
                cwd.join(entry)
            };
            candidate.push(cmd);
            which::which_in(candidate, None::<&OsStr>, cwd).is_ok()
        })
    })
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

    #[cfg(unix)]
    #[test]
    fn executable_discovery_matches_execution() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let temp = tempfile::Builder::new()
            .prefix("trk:discovery-")
            .tempdir()
            .unwrap();
        let cwd = temp.path();
        for dir in ["directory", "blocked", "bin", "~/bin"] {
            std::fs::create_dir_all(cwd.join(dir)).unwrap();
        }
        std::fs::create_dir(cwd.join("directory/tool")).unwrap();
        std::fs::write(cwd.join("blocked/tool"), "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(
            cwd.join("blocked/tool"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        for name in ["tool", "bin/tool", "~/bin/tool"] {
            std::fs::write(cwd.join(name), "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(cwd.join(name), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        for (cmd, path, expected) in [
            ("tool", Some("directory:blocked:bin"), true),
            ("tool", Some("directory:blocked"), false),
            ("./directory/tool", None, false),
            ("./blocked/tool", None, false),
            ("./bin/tool", None, true),
            ("tool", Some("bin"), true),
            ("tool", Some(""), true),
            ("tool", Some("missing:"), true),
            ("tool", Some(":missing"), true),
            ("tool", Some("~/bin"), true),
            ("~/bin/tool", None, true),
            ("tool", None, false),
        ] {
            assert_eq!(
                executable(cmd, path.map(OsStr::new), cwd),
                expected,
                "{cmd} {path:?}"
            );
            // Explicit paths need no PATH; bare commands without PATH have
            // platform-defined defaults, outside this discovery contract.
            if path.is_some() || cmd.contains('/') {
                let mut child = Command::new(cmd);
                child.current_dir(cwd).env_remove("PATH");
                if let Some(path) = path {
                    child.env("PATH", path);
                }
                assert_eq!(
                    child.status().is_ok_and(|status| status.success()),
                    expected,
                    "execution: {cmd} {path:?}"
                );
            }
        }
        let absolute = cwd.join("bin/tool");
        assert!(executable(absolute.to_str().unwrap(), None, cwd));
        std::fs::remove_file(cwd.join("~/bin/tool")).unwrap();
        assert!(!executable("tool", Some(OsStr::new("~/bin")), cwd));
    }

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
