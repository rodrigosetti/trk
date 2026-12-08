//! Project configuration over an optional user layer. `trk install` writes every
//! setting explicitly; absent keys retain their built-in defaults.
//!
//! ```text
//! config.toml      settings, launcher templates, harness profiles, views
//! agents/*.toml    one file per agent (parsed by trk-agent)
//! prompts/*.j2     templates (rendered by trk-agent)
//! ```

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Code, Error, Result};

#[derive(Debug, Clone)]
pub struct ConfigDir {
    pub path: PathBuf,
    /// Shared configuration and resources, independent of the project database.
    pub user_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub level: Level,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Error,
    Warning,
}

impl Diagnostic {
    pub fn error(file: Option<&str>, message: impl Into<String>) -> Self {
        Diagnostic {
            level: Level::Error,
            file: file.map(String::from),
            message: message.into(),
        }
    }
    pub fn warning(file: Option<&str>, message: impl Into<String>) -> Self {
        Diagnostic {
            level: Level::Warning,
            file: file.map(String::from),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct UserConfig {
    #[serde(default)]
    pub user: UserSection,
    pub issues: IssuesSection,
    pub claims: ClaimsSection,
    pub wait: WaitSection,
    #[serde(rename = "queue")]
    pub check: CheckSection,
    pub run: RunSection,
    /// CLI skill locations; absent settings use the standard path without links.
    #[serde(default)]
    pub skill: SkillSection,
    /// Launcher templates; parsed by trk-cli.
    #[serde(default)]
    pub launcher: Option<toml::Value>,
    /// Harness profiles keyed by harness name; parsed by trk-agent.
    #[serde(default)]
    pub harness: BTreeMap<String, toml::Value>,
    #[serde(default)]
    pub views: BTreeMap<String, View>,
    /// Project-only worker definitions. Merely configuring a worker starts nothing.
    #[serde(default)]
    pub workers: BTreeMap<String, Worker>,
    /// Project-approved names and literal instructions; never inherited from users.
    #[serde(default)]
    pub tags: BTreeMap<String, String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ConfigInput {
    user: UserSection,
    issues: IssuesSection,
    claims: ClaimsSection,
    wait: WaitSection,
    queue: CheckSection,
    check: Option<serde::de::IgnoredAny>,
    run: RunSection,
    skill: SkillSection,
    launcher: Option<toml::Value>,
    harness: BTreeMap<String, toml::Value>,
    views: BTreeMap<String, View>,
    workers: BTreeMap<String, Worker>,
    #[serde(deserialize_with = "deserialize_tags")]
    tags: BTreeMap<String, String>,
}

impl<'de> Deserialize<'de> for UserConfig {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let mut input = ConfigInput::deserialize(deserializer)?;
        for profile in input
            .harness
            .values_mut()
            .filter_map(toml::Value::as_table_mut)
        {
            migrate_harness(profile);
        }
        if input.check.is_some() {
            return Err(serde::de::Error::custom(
                "[check] is no longer supported; rename it to [queue] and move verify to [run]",
            ));
        }
        Ok(Self {
            user: input.user,
            issues: input.issues,
            claims: input.claims,
            wait: input.wait,
            check: input.queue,
            run: input.run,
            skill: input.skill,
            launcher: input.launcher,
            harness: input.harness,
            views: input.views,
            workers: input.workers,
            tags: input.tags,
        })
    }
}

pub(crate) fn deserialize_tags<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, String>, D::Error> {
    use serde::de::Error;

    let value = toml::Value::deserialize(deserializer)?;
    let toml::Value::Table(table) = value else {
        return Err(D::Error::custom(
            "[tags] must be a table mapping lowercase kebab-case names to nonblank instruction strings",
        ));
    };
    let mut tags = BTreeMap::new();
    for (name, value) in table {
        let valid = name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            && name.split('-').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            });
        if !valid {
            return Err(D::Error::custom(format!(
                "tags key {name:?} must be lowercase kebab-case, starting with a letter (for example measure-first)"
            )));
        }
        let toml::Value::String(description) = value else {
            return Err(D::Error::custom(format!(
                "tags.{name} must be a nonblank instruction string"
            )));
        };
        if description.trim().is_empty() {
            return Err(D::Error::custom(format!(
                "tags.{name} must be a nonblank instruction string"
            )));
        }
        tags.insert(name, description);
    }
    Ok(tags)
}

/// Retire only known trk-owned integration settings. User MCP servers, models,
/// custom tool levels and other harness settings are not replaced by defaults.
fn migrate_harness(profile: &mut toml::Table) {
    profile.remove("server_instructions");
    let hides_skill = profile
        .get("files")
        .and_then(toml::Value::as_table)
        .and_then(|files| files.get("{{ session_dir }}/omp.yml"))
        .and_then(toml::Value::as_str)
        == Some("skills:\n  ignoredSkills: [trk]\n");
    if let Some(args) = profile.get_mut("args").and_then(toml::Value::as_array_mut) {
        let session_mcp = args
            .iter()
            .any(|arg| arg.as_str() == Some("{{ mcp_json_file }}"));
        let mut index = 0;
        while index < args.len() {
            if session_mcp && args[index].as_str() == Some("--strict-mcp-config") {
                args.remove(index);
            } else if hides_skill
                && args[index].as_str() == Some("--config")
                && args.get(index + 1).and_then(toml::Value::as_str)
                    == Some("{{ session_dir }}/omp.yml")
            {
                args.drain(index..index + 2);
            } else {
                if let Some(value) = args[index].as_str() {
                    let old = "Bash,Edit,Write,NotebookEdit{% for tool in trk_tools %},mcp__trk__{{ tool }}{% endfor %}";
                    if value == old {
                        args[index] = toml::Value::String("Bash,Edit,Write,NotebookEdit".into());
                    }
                }
                index += 1;
            }
        }
    }
    if let Some(files) = profile.get_mut("files").and_then(toml::Value::as_table_mut)
        && files
            .get("{{ session_dir }}/omp.yml")
            .and_then(toml::Value::as_str)
            == Some("skills:\n  ignoredSkills: [trk]\n")
    {
        files.remove("{{ session_dir }}/omp.yml");
    }
    if let Some(env) = profile.get_mut("env").and_then(toml::Value::as_table_mut)
        && env.get("PI_CODING_AGENT_DIR").and_then(toml::Value::as_str) == Some("{{ session_dir }}")
    {
        env.remove("PI_CODING_AGENT_DIR");
    }
    if let Some(levels) = profile
        .get_mut("builtin_tools")
        .and_then(toml::Value::as_table_mut)
    {
        let old = [
            "--tools",
            "read,grep,glob,lsp,todo,{% for tool in trk_tools %}mcp__trk_trk_{{ tool }}{% if not loop.last %},{% endif %}{% endfor %}",
        ];
        if levels
            .get("read-only")
            .and_then(toml::Value::as_array)
            .is_some_and(|args| {
                args.iter()
                    .map(toml::Value::as_str)
                    .eq(old.into_iter().map(Some))
            })
        {
            levels.remove("read-only");
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct UserSection {
    pub email: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SkillSection {
    /// Relative to the project root, or absolute. Empty disables installation.
    pub path: String,
    pub links: Vec<String>,
}

impl Default for SkillSection {
    fn default() -> Self {
        Self {
            path: ".agents/skills/trk".into(),
            links: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct IssuesSection {
    /// Prefix of new issue ids: `<prefix>-<base32>`.
    pub prefix: String,
    /// Type assigned to issues created without an explicit type.
    #[serde(default = "default_type")]
    pub default_type: String,
}

impl Default for IssuesSection {
    fn default() -> Self {
        IssuesSection {
            prefix: "trk".into(),
            default_type: default_type(),
        }
    }
}

fn default_type() -> String {
    crate::seed::DEFAULT_TYPE.into()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct ClaimsSection {
    /// Lease for agent claims, e.g. "30m".
    pub agent_lease: String,
}

impl Default for ClaimsSection {
    fn default() -> Self {
        ClaimsSection {
            agent_lease: default_lease(),
        }
    }
}

fn default_lease() -> String {
    "30m".into()
}

/// Settings for human chat resume after a wait without a condition.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct WaitSection {
    /// Let the waiting session report a human reply received in its own chat.
    pub chat_resume: bool,
}

impl Default for WaitSection {
    fn default() -> Self {
        Self { chat_resume: true }
    }
}

/// Settings for waiting conditions and `trk queue`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct CheckSection {
    /// How often a waiting condition runs when it does not say, e.g. "5m".
    pub interval: String,
    /// How long one condition may run before it counts as an error, e.g. "10m".
    pub timeout: String,
    /// Maximum failed-condition wakes per session; zero disables waking.
    #[serde(default = "default_max_wakes")]
    pub max_wakes: u32,
    /// Clean up resources for closed, done issues after each full queue pass.
    #[serde(default = "default_check_gc")]
    pub gc: bool,
    /// Minimum time closed before automatic cleanup; zero means immediately.
    #[serde(default = "default_gc_grace")]
    pub gc_grace: String,
}

impl Default for CheckSection {
    fn default() -> Self {
        CheckSection {
            interval: default_check_interval(),
            timeout: default_check_timeout(),
            max_wakes: default_max_wakes(),
            gc: default_check_gc(),
            gc_grace: default_gc_grace(),
        }
    }
}

fn default_max_wakes() -> u32 {
    5
}

fn default_check_gc() -> bool {
    true
}

fn default_gc_grace() -> String {
    "1h".into()
}

fn default_check_interval() -> String {
    "5m".into()
}

fn default_check_timeout() -> String {
    "10m".into()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct RunSection {
    /// Where `trk run` creates worktrees: absolute, `~/…`, or relative to the
    /// project root.
    pub worktrees: String,
    /// Branch new issue branches start from and conditions land on; detected when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Selects `prompts/_landing.<landing>.md.j2` for implementer instructions.
    #[serde(default = "default_landing")]
    pub landing: String,
    /// Shell command for verifying the merged tree before local landing.
    #[serde(default)]
    pub verify: String,
}

impl Default for RunSection {
    fn default() -> Self {
        RunSection {
            worktrees: ".trk/worktrees".into(),
            base: None,
            landing: default_landing(),
            verify: String::new(),
        }
    }
}

fn default_landing() -> String {
    "merge".into()
}

/// A project-local worker's ready-issue selection and outstanding-session cap.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Worker {
    pub query: String,
    pub slots: NonZeroUsize,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct View {
    pub query: String,
    #[serde(default)]
    pub fields: Option<Vec<String>>,
    #[serde(default)]
    pub sort: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

pub fn toml_to_json(v: &toml::Value) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).map_err(|e| {
        Error::new(
            Code::NotFound,
            format!("cannot read {}: {e}", path.display()),
        )
        .with_hint("run `trk install` to write the default config")
    })
}

fn parse_toml<T: serde::de::DeserializeOwned>(path: &Path, text: &str) -> Result<T> {
    toml::from_str(text)
        .map_err(|e| Error::new(Code::ConfigInvalid, format!("{}: {e}", path.display())))
}

/// The user layer is independent of project discovery, including for MCP sessions
/// started with only `TRK_DIR`.
pub fn user_dir() -> Option<PathBuf> {
    let path = std::env::var_os("TRK_USER_DIR")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("XDG_CONFIG_HOME")
                .filter(|p| !p.is_empty())
                .map(|p| PathBuf::from(p).join("trk"))
        })
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|p| !p.is_empty())
                .map(|p| PathBuf::from(p).join(".config").join("trk"))
        })?;
    Some(if path.is_absolute() {
        path
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path
    })
}

fn merge(base: &mut toml::Value, overlay: toml::Value) {
    match (base, overlay) {
        (toml::Value::Table(base), toml::Value::Table(overlay)) => {
            for (key, value) in overlay {
                match base.get_mut(&key) {
                    Some(existing) => merge(existing, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (base, overlay) => *base = overlay,
    }
}

impl ConfigDir {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self::with_user_dir(path, user_dir())
    }

    /// Explicit layer selection, also useful for isolated consumers and tests.
    pub fn with_user_dir(path: impl Into<PathBuf>, user_path: Option<PathBuf>) -> Self {
        ConfigDir {
            path: path.into(),
            user_path,
        }
    }

    pub fn exists(&self) -> bool {
        self.path.join("config.toml").is_file()
    }

    pub fn user_config(&self) -> Result<UserConfig> {
        let p = self.path.join("config.toml");
        if !p.is_file() {
            return Err(Error::new(
                Code::NotInstalled,
                format!("no trk config at {}", p.display()),
            )
            .with_hint("run `trk install` in the project's root directory"));
        }
        self.parse_user_config(&read(&p)?)
    }

    /// Resolve a proposed project config through the same user-layer merge and
    /// validation as an installed project, without writing it to disk.
    pub fn parse_user_config(&self, text: &str) -> Result<UserConfig> {
        let p = self.path.join("config.toml");
        let mut merged = toml::Value::Table(toml::Table::new());
        if let Some(user) = &self.user_path {
            let user = user.join("config.toml");
            match std::fs::read_to_string(&user) {
                Ok(text) => {
                    let mut user = parse_toml::<toml::Value>(&user, &text)?;
                    if let Some(table) = user.as_table_mut() {
                        table.remove("workers");
                        table.remove("tags");
                    }
                    merge(&mut merged, user);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(Error::new(
                        Code::ConfigInvalid,
                        format!("cannot read {}: {e}", user.display()),
                    ));
                }
            }
        }
        merge(&mut merged, parse_toml::<toml::Value>(&p, text)?);
        if merged.get("check").is_some() {
            return Err(Error::new(Code::ConfigInvalid, "[check] is no longer supported")
                .with_hint("rename [check] to [queue] and move verify to [run] in your user and project config.toml"));
        }
        merged.try_into().map_err(|e| {
            Error::new(
                Code::ConfigInvalid,
                format!("merged configuration for {}: {e}", p.display()),
            )
        })
    }

    /// Resolve a resource by relative filename. A missing resource retains its
    /// intended project path so callers can report a useful error.
    pub fn resolve(&self, relative: impl AsRef<Path>) -> PathBuf {
        let relative = relative.as_ref();
        let project = self.path.join(relative);
        if project.is_file() {
            return project;
        }
        if let Some(user) = &self.user_path {
            let path = user.join(relative);
            if path.is_file() {
                return path;
            }
        }
        project
    }

    pub fn source_layer(&self, path: &Path) -> &'static str {
        if path.starts_with(&self.path) {
            "project"
        } else if self
            .user_path
            .as_ref()
            .is_some_and(|user| path.starts_with(user))
        {
            "user"
        } else {
            "project"
        }
    }

    /// Files merged by filename, sorted; a project file shadows its user copy.
    pub fn files_in(&self, sub: &str, ext: &str) -> Vec<PathBuf> {
        let mut out = BTreeMap::new();
        for root in self.user_path.iter().chain(std::iter::once(&self.path)) {
            if let Ok(rd) = std::fs::read_dir(root.join(sub)) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_file() && p.extension().and_then(|x| x.to_str()) == Some(ext) {
                        out.insert(e.file_name(), p);
                    }
                }
            }
        }
        out.into_values().collect()
    }
}

/// Parse a duration like `30m`, `2h`, `90s`, `1d`.
pub fn parse_duration(s: &str) -> Result<jiff::SignedDuration> {
    let s = s.trim();
    let bad = || {
        Error::new(
            Code::BadArgs,
            format!("invalid duration '{s}' (expected e.g. 30m, 2h, 90s, 1d)"),
        )
    };
    if s.is_empty() {
        return Err(bad());
    }
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: i64 = num.parse().map_err(|_| bad())?;
    let secs = match unit {
        "s" | "" => n,
        "m" => n * 60,
        "h" => n * 3600,
        "d" => n * 86400,
        "w" => n * 7 * 86400,
        _ => return Err(bad()),
    };
    Ok(jiff::SignedDuration::from_secs(secs))
}

/// The shortest exact rendering of a number of seconds: `90s`, `5m`, `2h`, `1d`.
pub fn fmt_duration(secs: i64) -> String {
    for (unit, n) in [("d", 86400), ("h", 3600), ("m", 60)] {
        if secs >= n && secs % n == 0 {
            return format!("{}{unit}", secs / n);
        }
    }
    format!("{secs}s")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issues_config_preserves_configured_default_type() {
        let issues: IssuesSection =
            toml::from_str("prefix = \"custom\"\ndefault_type = \"investigation\"").unwrap();
        assert_eq!(issues.default_type, "investigation");
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("5m").unwrap().as_secs(), 300);
        assert_eq!(fmt_duration(300), "5m");
        assert_eq!(fmt_duration(90), "90s");
        assert_eq!(fmt_duration(86400), "1d");
        assert!(parse_duration("soon").is_err());
    }
}
