//! Named terminal launcher profiles.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;
use trk_agent::harness::subst;
use trk_app::tracking::Caller;
use trk_core::config_v2::settings;
use trk_core::error::{Code, Error, Result};
use trk_core::model::Claim;

use crate::env::Env;

#[derive(Debug, Clone, Default)]
pub(crate) struct Launcher {
    /// Selected profile key, distinct from the profile's terminal name template.
    pub name: Option<String>,
    pub profile: settings::LauncherProfile,
    /// Exact project label and server attestation for a new browser or worker launch.
    pub(crate) project_session: Option<crate::rex::ProjectSession>,
    /// Replacement of a worker session must not follow a later rebind.
    pub(crate) replacement_target: Option<trk_core::rex::RexTarget>,
    /// Custom argv runs in the recorded primary checkout or installation, never caller cwd.
    pub cwd: Option<PathBuf>,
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
        project_session: None,
        replacement_target: None,
        cwd: None,
        send_delay: profile.send_delay.or(defaults.send_delay),
        send_retries: profile.send_retries.or(defaults.send_retries),
        send_retry_delay: profile.send_retry_delay.or(defaults.send_retry_delay),
    }
}

/// Select the first usable profile; a selected Rex endpoint never falls through.
pub(crate) fn select<'a>(
    candidates: impl IntoIterator<Item = (&'a str, &'a settings::LauncherProfile)>,
    env: &Env,
    observe: impl FnMut(&str, bool),
) -> Result<Launcher> {
    select_available(candidates, &env.schema2.catalog.settings.launcher, observe, launch_cwd(env), env.caller.as_ref())?.ok_or_else(|| {
        Error::new(Code::ConfigInvalid, "launcher.use: no available launcher")
            .with_hint("select a usable named profile in [launcher] use, for example [\"tmux\"] or [\"hc\"], or configure a qualified local Rex endpoint; `trk run --foreground` needs no launcher")
    })
}

fn select_available<'a>(
    candidates: impl IntoIterator<Item = (&'a str, &'a settings::LauncherProfile)>,
    defaults: &settings::Launcher,
    mut observe: impl FnMut(&str, bool),
    cwd: &Path,
    caller: Option<&Caller>,
) -> Result<Option<Launcher>> {
    for (name, profile) in candidates {
        let mut launcher = from_schema2(name, profile, defaults);
        launcher.cwd = Some(cwd.to_owned());
        // Rex is qualified on the chosen endpoint, without launcher fallback.
        let available = launcher.is_rex() || launcher.is_available(caller);
        observe(name, available);
        if !available {
            continue;
        }
        launcher.check_start(name)?;
        return Ok(Some(launcher));
    }
    Ok(None)
}

/// Only profiles in the effective launch order may be selected. Do not run a
/// configured availability probe until the launch has matched its preview.
pub(crate) fn explicit(env: &Env, name: &str) -> Result<Launcher> {
    let profiles = &env.schema2.catalog.settings.launcher;
    if !profiles
        .use_profiles
        .iter()
        .flatten()
        .any(|candidate| candidate.as_str() == name)
    {
        return Err(trk_core::error::bad_args(
            "select a profile from this issue's launcher.use",
        ));
    }
    let launcher = named(profiles, name, launch_cwd(env))?;
    launcher.check_start(name)?;
    Ok(launcher)
}

pub(crate) fn launch_cwd(env: &Env) -> &Path {
    env.loc
        .project_git
        .as_ref()
        .map_or(&env.loc.home.dir, |git| &git.primary)
}

/// Inspect selection before worker enablement. Unavailable legacy launchers leave
/// intent admissible; dispatch still reports their ordinary availability failure.
pub(crate) fn selected(config: &crate::schema2::Schema2, cwd: &Path) -> Result<Option<Launcher>> {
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
        cwd,
        None,
    )
}

fn named(profiles: &settings::Launcher, name: &str, cwd: &Path) -> Result<Launcher> {
    let (_, profile) = profiles
        .profiles
        .iter()
        .find(|(key, _)| key.as_str() == name)
        .ok_or_else(|| invalid(format!("missing launcher.profiles.{name}")))?;
    let mut launcher = from_schema2(name, profile, profiles);
    launcher.cwd = Some(cwd.to_owned());
    Ok(launcher)
}

/// Only an explicitly selected, distinct checkout manifest is a repository layer.
pub(crate) fn repository_profile(env: &Env, name: &str) -> bool {
    let schema = &env.schema2;
    env.loc.project_git.is_some()
        && schema.user.is_some()
        && schema
            .project
            .manifest(&schema.project.root)
            .launcher
            .profiles
            .keys()
            .any(|key| key.as_str() == name)
}

fn user_profiles(env: &Env) -> &settings::Launcher {
    // A queue, worker or wait caller may already have selected a repository.
    // Its merged catalog can hide the installation profile entirely.
    if env.loc.project_git.is_some()
        && let Some(user) = &env.schema2.user
    {
        return &user.manifest(&user.root).launcher;
    }
    &env.schema2.catalog.settings.launcher
}

/// Pre-run claims have no repository binding. Never borrow an overlay's commands.
pub(crate) fn for_claim(env: &Env, name: Option<&str>) -> Result<Option<Launcher>> {
    let Some(name) = name.filter(|name| !name.is_empty()) else {
        return Ok(None);
    };
    if repository_profile(env, name) {
        return Err(invalid(format!("ambiguous historical launcher {name}")));
    }
    named(user_profiles(env), name, &env.loc.home.dir).map(Some)
}

/// Preserve the original repository-only digest format. Startup, selection and
/// naming rules are irrelevant once a terminal is bound. Never log argv or secrets.
fn control_pin(p: &settings::LauncherProfile) -> Result<String> {
    fingerprint(&(
        &p.driver, &p.server, &p.attach, &p.send, &p.exists, &p.focus, &p.close, &p.rename,
    ))
}

fn fingerprint(value: &impl serde::Serialize) -> Result<String> {
    use sha2::{Digest, Sha256};

    let bytes = serde_json::to_vec(value)?;
    let mut pin = String::from("sha256:");
    data_encoding::HEXLOWER.encode_append(&Sha256::digest(bytes), &mut pin);
    Ok(pin)
}

#[derive(serde::Serialize, Deserialize, PartialEq)]
#[serde(tag = "scope", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Pin {
    User {
        control: String,
    },
    Repository {
        repository_id: String,
        control: String,
    },
}

pub(crate) fn pin(env: &Env, launcher: &Launcher, repository_id: Option<&str>) -> Result<Pin> {
    let control = control_pin(&launcher.profile)?;
    if let Some(id) = repository_id
        && repository_profile(
            env,
            launcher
                .name
                .as_deref()
                .ok_or_else(|| invalid("missing selected launcher name"))?,
        )
    {
        Ok(Pin::Repository {
            repository_id: id.to_owned(),
            control,
        })
    } else {
        Ok(Pin::User { control })
    }
}

#[derive(Deserialize)]
struct Identity {
    launcher: String,
    launcher_pin: Option<Pin>,
    replacement_pin: Option<String>,
    repository_launcher: Option<String>,
}

fn recorded_pin(
    c: &trk_core::Ctx<'_>,
    run: &trk_core::run::RunRecord,
    name: &str,
) -> Result<(Option<Pin>, Option<String>)> {
    let mut stmt = c.conn.prepare(
        "SELECT json_extract(payload, '$.launch_plan.identity')
         FROM event WHERE issue_id = ?1 AND op = 'set'
         AND json_extract(payload, '$.launch_plan.run_id') = ?2",
    )?;
    let mut rows = stmt.query((&run.issue_id, &run.id))?;
    let Some(row) = rows.next()? else {
        if run.launch_intent.is_some() {
            return Err(invalid("missing recorded launcher identity"));
        }
        return Ok((None, None));
    };
    let identity: Identity = serde_json::from_str(
        row.get_ref(0)?
            .as_str()
            .map_err(|_| invalid("missing recorded launcher identity"))?,
    )
    .map_err(|_| invalid("invalid recorded launcher identity"))?;
    if rows.next()?.is_some() || identity.launcher != name {
        return Err(invalid("ambiguous recorded launcher identity"));
    }
    let pin = match (identity.launcher_pin, identity.repository_launcher) {
        (pin, None) => pin,
        (None, Some(control)) => Some(Pin::Repository {
            repository_id: run
                .repository_id
                .clone()
                .ok_or_else(|| invalid("missing recorded launcher repository"))?,
            control,
        }),
        (Some(_), Some(_)) => return Err(invalid("ambiguous recorded launcher pins")),
    };
    Ok((pin, identity.replacement_pin))
}

// A replacement also executes the availability and start commands. Keep their
// fingerprint separate so edits to startup never disable live terminal control.
pub(crate) fn replacement_pin(launcher: &Launcher) -> Result<String> {
    fingerprint(&launcher.profile)
}

pub(crate) fn worker_replacement(
    env: &Env,
    c: &trk_core::Ctx<'_>,
    run: trk_core::run::RunRecord,
    repository_id: Option<&str>,
) -> Result<Option<Launcher>> {
    if run.worker.is_none() {
        return Ok(None);
    }
    let name = run
        .launcher
        .as_deref()
        .ok_or_else(|| invalid("missing worker launcher"))?;
    let mut launcher = explicit(env, name)?;
    let (recorded, replacement) = recorded_pin(c, &run, name)?;
    if run.repository_id.as_deref() != repository_id
        || run.rex.is_some() != launcher.is_rex()
        || recorded != Some(pin(env, &launcher, repository_id)?)
        || (replacement.is_some() && replacement != Some(replacement_pin(&launcher)?))
    {
        return Err(invalid(format!(
            "recorded worker launcher {name} changed; restore the original profile"
        )));
    }
    launcher.replacement_target = run.rex.map(|pin| trk_core::rex::RexTarget {
        endpoint: pin.endpoint,
        host_id: pin.host_id,
        instance_id: pin.instance_id,
        session_id: pin.session_id,
    });
    Ok(Some(launcher))
}

pub(crate) fn for_run(
    env: &Env,
    c: &trk_core::Ctx<'_>,
    run: &trk_core::run::RunRecord,
) -> Result<Option<Launcher>> {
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
    let Some(name) = run.launcher.as_deref().filter(|name| !name.is_empty()) else {
        return Ok(None);
    };
    let (pin, _) = recorded_pin(c, run, name)?;
    let cwd = match (&run.checkout, &run.repository_id) {
        (Some(checkout), Some(_)) => {
            checkout.check_metadata().map_err(invalid)?;
            Path::new(&checkout.primary_root)
        }
        (None, None) => &env.loc.home.dir,
        _ => return Err(invalid("missing recorded launcher checkout identity")),
    };
    let (launcher, control) = match pin {
        Some(Pin::User { control }) => (named(user_profiles(env), name, cwd)?, control),
        Some(Pin::Repository {
            repository_id,
            control,
        }) => {
            let checkout = run
                .checkout
                .as_ref()
                .filter(|_| run.repository_id.as_ref() == Some(&repository_id))
                .ok_or_else(|| invalid("recorded launcher repository does not match the run"))?;
            let selected = env.for_repository(checkout)?;
            if !repository_profile(&selected, name) {
                return Err(invalid(format!(
                    "missing recorded repository launcher {name}"
                )));
            }
            (
                named(&selected.schema2.catalog.settings.launcher, name, cwd)?,
                control,
            )
        }
        None => {
            // Before scoped pins, only repository replacements were fingerprinted.
            // A bare historical name cannot authorize a same-named overlay.
            if let Some(checkout) = &run.checkout
                && repository_profile(&env.for_repository(checkout)?, name)
            {
                return Err(invalid(format!("ambiguous historical launcher {name}")));
            }
            return named(user_profiles(env), name, cwd).map(Some);
        }
    };
    if control_pin(&launcher.profile)? != control {
        return Err(invalid(format!(
            "recorded launcher {name} changed; restore the original control operations"
        )));
    }
    Ok(Some(launcher))
}

pub(crate) fn recorded(
    env: &Env,
    run: Option<&str>,
    name: Option<&str>,
) -> Result<Option<Launcher>> {
    match run {
        Some(id) => env.store()?.read(None, |c| {
            let record = c.run_record(id)?;
            if record.rex.is_none() && record.launcher.as_deref() != name {
                return Err(invalid("claim and run disagree on the recorded launcher"));
            }
            if record.worker.is_some() && c.worker_route_unconfirmed(id)? {
                return Ok(None);
            }
            for_run(env, c, &record)
        }),
        None => for_claim(env, name),
    }
}

impl Launcher {
    fn check_start(&self, name: &str) -> Result<()> {
        if !self.is_herdr()
            && !self.is_rex()
            && self.profile.start.as_ref().is_none_or(Vec::is_empty)
        {
            return Err(Error::new(
                Code::ConfigInvalid,
                format!("launcher.{name}.start requires a nonempty argv"),
            ));
        }
        Ok(())
    }

    pub(crate) fn is_available(&self, caller: Option<&Caller>) -> bool {
        if let Some(probe) = &self.profile.available {
            let vars = BTreeMap::from([
                ("name", String::new()),
                ("text", String::new()),
                ("title", String::new()),
            ]);
            let Ok(mut command) = template_command(probe, &vars, self.cwd.as_deref()) else {
                return false;
            };
            // A configured probe may call trk before admission. Attribute it
            // to the requesting actor with the same managed authority fence.
            // Never install these variables on the server or a new session.
            if let Some(caller) = caller {
                if let Some(actor) = &caller.actor {
                    command.env("TRK_ACTOR", actor);
                }
                if let Some(run) = &caller.authority {
                    command.env("TRK_RUN_ID", run.run_id.as_str());
                    if let Some(generation) = run.generation {
                        command.env("TRK_AUTHORITY_GENERATION", generation.to_string());
                    }
                }
            }
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        } else if self.is_herdr() {
            crate::herdr::available().is_ok()
        } else {
            true
        }
    }

    pub(crate) fn terminal_name(&self, vars: &[(&str, &str)]) -> String {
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

    pub(crate) fn is_herdr(&self) -> bool {
        matches!(self.profile.driver, Some(settings::LauncherDriver::Herdr))
    }

    pub(crate) fn is_rex(&self) -> bool {
        matches!(self.profile.driver, Some(settings::LauncherDriver::Rex))
    }

    pub(crate) fn start_address(&self, stdout: &str) -> Result<Option<String>> {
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

    pub(crate) fn operation(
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
        run_template(template, &vars, inherit, self.cwd.as_deref()).map(Some)
    }

    pub(crate) fn exists(&self, name: &str) -> Option<bool> {
        if let Some(template) = &self.profile.exists {
            let vars = BTreeMap::from([("name", name.to_owned())]);
            let status = template_command(template, &vars, self.cwd.as_deref())
                .ok()?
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

    pub(crate) fn focus(&self, name: &str) -> Result<bool> {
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

    pub(crate) fn rename(&self, env: &Env, claim: &Claim, name: &str, title: &str) -> Result<()> {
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

pub(crate) struct Output {
    pub success: bool,
    pub stdout: String,
    pub text: String,
}

pub(crate) fn template_command(
    tmpl: &[String],
    vars: &BTreeMap<&str, String>,
    cwd: Option<&Path>,
) -> Result<Command> {
    let (program, args) = tmpl
        .split_first()
        .ok_or_else(|| invalid("empty launcher template"))?;
    let mut command = Command::new(subst(program, vars));
    crate::server::drain::launcher_continuation(&mut command);
    if let Some(cwd) = cwd {
        crate::env::clear_git_context(&mut command).current_dir(cwd);
    }
    command.args(args.iter().map(|arg| subst(arg, vars)));
    Ok(command)
}

pub(crate) fn capture(
    tmpl: &[String],
    vars: &BTreeMap<&str, String>,
    cwd: Option<&Path>,
) -> Result<Output> {
    let mut command = template_command(tmpl, vars, cwd)?;
    let out = command.output().map_err(|e| command_error(&command, &e))?;
    Ok(captured(&out))
}

pub(crate) fn captured(out: &std::process::Output) -> Output {
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut text = stdout.trim().to_owned();
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !stderr.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(stderr.trim());
    }
    Output {
        success: out.status.success(),
        stdout,
        text,
    }
}

fn command_error(command: &Command, error: &std::io::Error) -> Error {
    let program = command.get_program().to_string_lossy();
    Error::new(Code::Internal, format!("cannot run {program}: {error}"))
}

pub(crate) fn run_template(
    tmpl: &[String],
    vars: &BTreeMap<&str, String>,
    inherit: bool,
    cwd: Option<&Path>,
) -> Result<(bool, String)> {
    if !inherit {
        let out = capture(tmpl, vars, cwd)?;
        return Ok((out.success, out.text));
    }
    let mut command = template_command(tmpl, vars, cwd)?;
    let status = command.status().map_err(|e| command_error(&command, &e))?;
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
