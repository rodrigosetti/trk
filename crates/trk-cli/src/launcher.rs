//! Named terminal launcher profiles.

use std::collections::BTreeMap;
use std::process::{Command, Stdio};

use serde::Deserialize;
use trk_agent::harness::subst;
use trk_core::config_v2::settings;
use trk_core::error::{Code, Error, Result};
use trk_core::model::Claim;

use crate::env::Env;

#[derive(Debug, Clone, Default)]
pub struct Launcher {
    /// Selected profile key, distinct from the profile's terminal name template.
    pub name: Option<String>,
    pub profile: settings::LauncherProfile,
    pub send_delay: Option<u64>,
    pub send_retries: Option<u64>,
    pub send_retry_delay: Option<u64>,
}

fn invalid(reason: impl std::fmt::Display) -> Error {
    Error::new(
        Code::ConfigInvalid,
        format!("config.toml [launcher]: {reason}"),
    )
}

/// Adapt a resolved typed profile without probing availability or invoking any
/// operation. Lifecycle callers retain the claim's exact profile selection.
pub(crate) fn from_schema2(
    name: &str,
    profile: &settings::LauncherProfile,
    defaults: &settings::Launcher,
) -> Launcher {
    Launcher {
        name: Some(name.to_owned()),
        profile: profile.clone(),
        send_delay: profile.send_delay.or(defaults.send_delay),
        send_retries: profile.send_retries.or(defaults.send_retries),
        send_retry_delay: profile.send_retry_delay.or(defaults.send_retry_delay),
    }
}

/// Select the first usable profile; a selected Rex endpoint never falls through.
pub(crate) fn select<'a>(
    candidates: impl IntoIterator<Item = (&'a str, &'a settings::LauncherProfile)>,
    defaults: &settings::Launcher,
    observe: impl FnMut(&str, bool),
) -> Result<Launcher> {
    select_available(candidates, defaults, observe)?.ok_or_else(|| {
        Error::new(Code::ConfigInvalid, "launcher.use: no available launcher")
            .with_hint("select a usable named profile in [launcher] use, for example [\"tmux\"] or [\"hc\"], or configure a qualified local Rex endpoint; `trk run --foreground` needs no launcher")
    })
}

fn select_available<'a>(
    candidates: impl IntoIterator<Item = (&'a str, &'a settings::LauncherProfile)>,
    defaults: &settings::Launcher,
    mut observe: impl FnMut(&str, bool),
) -> Result<Option<Launcher>> {
    for (name, profile) in candidates {
        let launcher = from_schema2(name, profile, defaults);
        // Rex qualification follows reservation for runs, or explicit human binding.
        let available = launcher.is_rex() || launcher.is_available();
        observe(name, available);
        if !available {
            continue;
        }
        if !launcher.is_herdr()
            && !launcher.is_rex()
            && launcher
                .profile
                .start
                .as_ref()
                .is_none_or(|argv| argv.is_empty())
        {
            return Err(Error::new(
                Code::ConfigInvalid,
                format!("launcher.{name}.start requires a nonempty argv"),
            ));
        }
        return Ok(Some(launcher));
    }
    Ok(None)
}

/// Inspect selection before worker enablement. Unavailable legacy launchers leave
/// intent admissible; dispatch still reports their ordinary availability failure.
pub(crate) fn selected(config: &crate::schema2::Schema2) -> Result<Option<Launcher>> {
    let defaults = &config.catalog.settings.launcher;
    let names = defaults.use_profiles.as_deref().unwrap_or_default();
    // Like compilation, reject every undefined reference, even after a usable entry.
    for name in names {
        if !defaults.profiles.contains_key(name) {
            return Err(Error::new(
                Code::ConfigInvalid,
                format!(
                    "launcher.use references undefined profile {}",
                    name.as_str()
                ),
            ));
        }
    }
    select_available(
        names
            .iter()
            .map(|name| (name.as_str(), &defaults.profiles[name])),
        defaults,
        |_, _| {},
    )
}

/// An unnamed claim has no known launcher ownership, not a default profile.
pub fn for_claim(env: &Env, name: Option<&str>) -> Result<Option<Launcher>> {
    name.filter(|name| !name.is_empty())
        .map(|name| {
            let launcher = &env.schema2.catalog.settings.launcher;
            let (_, profile) = launcher
                .profiles
                .iter()
                .find(|(key, _)| key.as_str() == name)
                .ok_or_else(|| invalid(format!("missing launcher.profiles.{name}")))?;
            Ok(from_schema2(name, profile, launcher))
        })
        .transpose()
}

/// An overlay can replace a whole installation profile with the same name.
/// Pin its control operations without logging commands or credentials.
pub(crate) fn repository_pin(env: &Env, launcher: &Launcher) -> Option<String> {
    use sha2::{Digest, Sha256};
    use trk_core::config_v2::effective_settings::SettingOrigin;

    let name = launcher.name.as_ref()?;
    let schema = &env.schema2;
    schema.user.as_ref()?;
    let key = vec!["launcher".into(), "profiles".into(), name.clone()];
    let SettingOrigin::Source(source) = schema.catalog.settings.provenance.get(&key)?.last()?
    else {
        return None;
    };
    if source.bundle != schema.project.root {
        return None;
    }
    let p = &launcher.profile;
    let route = (
        &p.driver, &p.server, &p.attach, &p.send, &p.exists, &p.focus, &p.close, &p.rename,
    );
    let bytes = serde_json::to_vec(&route).expect("serializable launcher operations");
    let mut pin = String::from("sha256:");
    data_encoding::HEXLOWER.encode_append(&Sha256::digest(bytes), &mut pin);
    Some(pin)
}

pub(crate) fn for_run(
    env: &Env,
    c: &trk_core::Ctx<'_>,
    run: &trk_core::run::RunRecord,
) -> Result<Option<Launcher>> {
    use rusqlite::OptionalExtension;

    if run.rex.is_some() {
        return Ok(Some(Launcher {
            name: run.launcher.clone(),
            profile: settings::LauncherProfile {
                driver: Some(settings::LauncherDriver::Rex),
                ..Default::default()
            },
            ..Default::default()
        }));
    }
    let name = run.launcher.as_deref();
    let Some(checkout) = run.checkout.as_ref().filter(|_| name.is_some()) else {
        return for_claim(env, name);
    };
    let pin: Option<String> = c
        .conn
        .query_row(
            "SELECT json_extract(payload, '$.launch_plan.identity.repository_launcher')
         FROM event WHERE issue_id = ?1 AND op = 'set'
         AND json_extract(payload, '$.launch_plan.run_id') = ?2 LIMIT 1",
            [&run.issue_id, &run.id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let Some(pin) = pin else {
        return for_claim(env, name);
    };
    checkout.check_metadata().map_err(invalid)?;
    let selected = env.for_repository(checkout)?;
    let launcher = for_claim(&selected, name)?;
    if launcher
        .as_ref()
        .and_then(|l| repository_pin(&selected, l))
        .as_ref()
        != Some(&pin)
    {
        return Err(invalid(
            "recorded repository launcher changed or was removed; restore the original profile",
        ));
    }
    Ok(launcher)
}

pub(crate) fn recorded(
    env: &Env,
    run: Option<&str>,
    name: Option<&str>,
) -> Result<Option<Launcher>> {
    match run {
        Some(id) => env
            .store()?
            .read(None, |c| for_run(env, c, &c.run_record(id)?)),
        None => for_claim(env, name),
    }
}

impl Launcher {
    pub fn is_available(&self) -> bool {
        if let Some(probe) = &self.profile.available {
            self.operation(Some(probe), "", None, false)
                .is_ok_and(|out| out.is_some_and(|out| out.0))
        } else if self.is_herdr() {
            crate::herdr::available().is_ok()
        } else {
            true
        }
    }

    pub fn terminal_name(&self, vars: &[(&str, &str)]) -> String {
        let template = self.profile.name.as_deref().unwrap_or("trk-{id}");
        let allowed = self.profile.name_chars.as_deref().unwrap_or("a-z0-9_-");
        let max = self.profile.name_max.unwrap_or(32);
        let mut name = String::with_capacity(max.min(32));
        let mut count = 0;
        // Expand once, streaming directly into the sanitized, bounded name.
        for part in template.split_inclusive('}') {
            let substitution = part
                .strip_suffix('}')
                .and_then(|part| part.split_once('{'))
                .and_then(|(literal, key)| {
                    vars.iter()
                        .find(|(name, _)| *name == key)
                        .map(|(_, value)| (literal, *value))
                });
            let (literal, value) = substitution.unwrap_or(("", part));
            for c in literal.chars().chain(value.chars()) {
                if count == max {
                    return name;
                }
                let c = c.to_ascii_lowercase();
                name.push(if name_char_allowed(allowed, c) {
                    c
                } else {
                    '-'
                });
                count += 1;
            }
        }
        name
    }

    pub fn is_herdr(&self) -> bool {
        matches!(self.profile.driver, Some(settings::LauncherDriver::Herdr))
    }

    pub fn is_rex(&self) -> bool {
        matches!(self.profile.driver, Some(settings::LauncherDriver::Rex))
    }

    pub fn start_address(&self, stdout: &str) -> Result<Option<String>> {
        match self
            .profile
            .start_output
            .unwrap_or(settings::StartOutput::Line)
        {
            settings::StartOutput::Line => Ok(stdout
                .lines()
                .next()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)),
            settings::StartOutput::Json => {
                #[derive(Deserialize)]
                struct Address {
                    address: String,
                }
                let parsed: Address = serde_json::from_str(stdout).map_err(|error| {
                    Error::new(
                        Code::Internal,
                        format!("launcher start returned invalid JSON address: {error}"),
                    )
                })?;
                if parsed.address.trim().is_empty() {
                    return Err(Error::new(
                        Code::Internal,
                        "launcher start returned an empty JSON address",
                    ));
                }
                Ok(Some(parsed.address))
            }
        }
    }

    pub fn operation(
        &self,
        template: Option<&[String]>,
        name: &str,
        text: Option<&str>,
        inherit: bool,
    ) -> Result<Option<(bool, String)>> {
        let Some(template) = template.filter(|t| !t.is_empty()) else {
            return Ok(None);
        };
        let vars = BTreeMap::from([
            ("name", name.to_owned()),
            ("text", text.unwrap_or_default().to_owned()),
            ("title", text.unwrap_or_default().to_owned()),
        ]);
        run_template(template, &vars, inherit).map(Some)
    }

    pub fn exists(&self, name: &str) -> Option<bool> {
        if let Some(template) = &self.profile.exists {
            let (program, args) = template.split_first()?;
            let vars = BTreeMap::from([("name", name.to_owned())]);
            let status = Command::new(subst(program, &vars))
                .args(args.iter().map(|arg| subst(arg, &vars)))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .ok()?;
            return status.code().map(|code| code == 0);
        }
        self.is_herdr()
            .then(|| crate::herdr::has_terminal(name).ok())
            .flatten()
    }

    pub fn focus(&self, name: &str) -> Result<bool> {
        if self.profile.focus.is_some() {
            return self
                .operation(self.profile.focus.as_deref(), name, None, false)
                .map(|result| result.is_some_and(|out| out.0));
        }
        if self.is_herdr() {
            return crate::herdr::focus(name).map_err(|reason| Error::new(Code::Internal, reason));
        }
        Ok(false)
    }

    pub fn rename(&self, env: &Env, claim: &Claim, name: &str, title: &str) -> Result<()> {
        if let Some((ok, out)) =
            self.operation(self.profile.rename.as_deref(), name, Some(title), false)?
        {
            if !ok {
                return Err(Error::new(
                    Code::Internal,
                    format!("launcher rename failed: {out}"),
                ));
            }
        } else if self.is_herdr() {
            crate::herdr::mark_closed(env, claim)
                .map_err(|reason| Error::new(Code::Internal, reason))?;
        }
        Ok(())
    }
}

/// Character sets contain inclusive ranges and literals; a trailing '-' is literal.
fn name_char_allowed(spec: &str, c: char) -> bool {
    let mut chars = spec.chars().peekable();
    while let Some(start) = chars.next() {
        let end = if chars.peek() == Some(&'-') {
            chars.next();
            match chars.next() {
                Some(end) => end,
                None => return c == start || c == '-',
            }
        } else {
            start
        };
        if (start..=end).contains(&c) {
            return true;
        }
    }
    false
}

pub struct Output {
    pub success: bool,
    pub stdout: String,
    pub text: String,
}

pub fn capture(tmpl: &[String], vars: &BTreeMap<&str, String>) -> Result<Output> {
    let argv: Vec<String> = tmpl.iter().map(|a| subst(a, vars)).collect();
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| invalid("empty launcher template"))?;
    let out = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| Error::new(Code::Internal, format!("cannot run {program}: {e}")))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut text = stdout.trim().to_owned();
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !stderr.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(stderr.trim());
    }
    Ok(Output {
        success: out.status.success(),
        stdout,
        text,
    })
}

pub fn run_template(
    tmpl: &[String],
    vars: &BTreeMap<&str, String>,
    inherit: bool,
) -> Result<(bool, String)> {
    if !inherit {
        let out = capture(tmpl, vars)?;
        return Ok((out.success, out.text));
    }
    let argv: Vec<String> = tmpl.iter().map(|a| subst(a, vars)).collect();
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| invalid("empty launcher template"))?;
    let status = Command::new(program)
        .args(args)
        .status()
        .map_err(|e| Error::new(Code::Internal, format!("cannot run {program}: {e}")))?;
    Ok((status.success(), String::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_terminal_names_are_sanitized_and_bounded() {
        let launcher = Launcher::default();
        for (id, expected) in [
            ("004kq", "trk-004kq"),
            ("ABC_09-!é", "trk-abc_09---"),
            (
                "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789",
                "trk-abcdefghijklmnopqrstuvwxyz01",
            ),
        ] {
            assert_eq!(launcher.terminal_name(&[("id", id)]), expected);
        }
    }

    #[test]
    fn terminal_name_limits_characters_and_honors_custom_ranges_and_literals() {
        let profile = toml::from_str(
            r#"
name = "{project}.{id}_!"
name_max = 9
name_chars = "a-c0-2._é-"
"#,
        )
        .unwrap();
        let launcher = from_schema2("selected", &profile, &settings::Launcher::default());
        assert_eq!(launcher.name.as_deref(), Some("selected"));
        assert_eq!(
            launcher.terminal_name(&[("project", "AéD"), ("id", "0123XYZ")]),
            "aé-.012--"
        );
    }

    #[test]
    fn terminal_name_does_not_expand_substituted_values() {
        let profile = toml::from_str(
            r#"
name = "{project}-{id}"
name_chars = "a-z0-9_{}-"
"#,
        )
        .unwrap();
        let launcher = from_schema2("selected", &profile, &settings::Launcher::default());
        assert_eq!(
            launcher.terminal_name(&[("project", "{id}"), ("id", "abc")]),
            "{id}-abc"
        );
    }

    #[test]
    fn typed_profile_output_modes_and_retry_overrides() {
        let defaults = settings::Launcher {
            send_delay: Some(5),
            send_retries: Some(10),
            send_retry_delay: Some(2),
            ..Default::default()
        };
        for overrides in [
            "",
            "send_delay = 0\nsend_retries = 1\nsend_retry_delay = 0\n",
        ] {
            let profile = toml::from_str(overrides).unwrap();
            let launcher = from_schema2("retained", &profile, &defaults);
            assert_eq!(
                (
                    launcher.send_delay,
                    launcher.send_retries,
                    launcher.send_retry_delay
                ),
                if overrides.is_empty() {
                    (Some(5), Some(10), Some(2))
                } else {
                    (Some(0), Some(1), Some(0))
                }
            );
            assert_eq!(
                launcher.start_address("  terminal-1  \nignored\n").unwrap(),
                Some("terminal-1".into())
            );
            assert_eq!(launcher.start_address("\nignored").unwrap(), None);
        }
        let profile = toml::from_str("start_output = 'json'").unwrap();
        let launcher = from_schema2("retained", &profile, &defaults);
        assert_eq!(
            launcher
                .start_address(r#"{"address":"worker/t147"}"#)
                .unwrap(),
            Some("worker/t147".into())
        );
        for output in ["not json", r#"{"address":" "}"#] {
            assert_eq!(
                launcher.start_address(output).unwrap_err().code(),
                Code::Internal
            );
        }
    }
}
