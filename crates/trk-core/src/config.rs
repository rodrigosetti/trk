//! Runtime settings projected from the selected catalog.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::{Code, Error, Result};

#[derive(Debug, Clone)]
pub struct ConfigDir {
    pub path: PathBuf,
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
    #[serde(default)]
    pub views: BTreeMap<String, View>,
    /// Workers defined by this root. Merely configuring a worker starts nothing.
    #[serde(default)]
    pub workers: BTreeMap<String, Worker>,
    /// Tag names and instructions from the effective catalog.
    #[serde(default)]
    pub tags: BTreeMap<String, String>,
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

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct UserSection {
    pub email: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SkillSection {
    /// Relative to the user's home directory, or absolute. Empty disables installation.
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
    /// Type assigned to issues created without an explicit type.
    #[serde(default = "default_type")]
    pub default_type: String,
}

impl Default for IssuesSection {
    fn default() -> Self {
        IssuesSection {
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
    /// Maximum simultaneous gates across the installation, separate from worker slots.
    pub concurrency: usize,
    pub pools: BTreeMap<String, usize>,
    /// How often a waiting condition runs when it does not say, e.g. "5m".
    pub interval: String,
    /// How long one condition may run before it counts as an error, e.g. "10m".
    pub timeout: String,
    /// Maximum failed-condition wakes per session; zero disables waking.
    #[serde(default = "default_max_wakes")]
    pub max_wakes: u32,
    /// Start an eligible replacement when a queue wake confirms the original is gone.
    pub start_if_gone: bool,
    /// Clean up resources for closed, done issues after each full queue pass.
    #[serde(default = "default_check_gc")]
    pub gc: bool,
    /// Minimum time closed before automatic cleanup; zero means immediately.
    #[serde(default = "default_gc_grace")]
    pub gc_grace: String,
}

// The compiler verifies each capacity when evaluating the constant.
#[allow(
    clippy::expect_used,
    reason = "a zero built-in capacity fails compilation, not execution"
)]
pub(crate) const DEFAULT_POOLS: [(&str, std::num::NonZeroUsize); 3] = [
    (
        "build",
        std::num::NonZeroUsize::new(2).expect("positive build capacity"),
    ),
    (
        "github",
        std::num::NonZeroUsize::new(4).expect("positive GitHub capacity"),
    ),
    (
        "production",
        std::num::NonZeroUsize::new(2).expect("positive production capacity"),
    ),
];

impl Default for CheckSection {
    fn default() -> Self {
        CheckSection {
            concurrency: 8,
            pools: DEFAULT_POOLS
                .into_iter()
                .map(|(name, limit)| (name.into(), limit.get()))
                .collect(),
            interval: default_check_interval(),
            timeout: default_check_timeout(),
            max_wakes: default_max_wakes(),
            start_if_gone: true,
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
    /// tracker home.
    pub worktrees: String,
    /// Branch new issue branches start from and conditions land on; detected when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Shell command for verifying the merged tree before local landing.
    #[serde(default)]
    pub verify: String,
}

impl Default for RunSection {
    fn default() -> Self {
        RunSection {
            worktrees: "worktrees".into(),
            base: None,
            verify: String::new(),
        }
    }
}

/// A worker's ready-issue selection and outstanding-session cap.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Worker {
    pub query: String,
    pub slots: NonZeroUsize,
    #[serde(default)]
    pub rex_routing: crate::config_v2::settings::WorkerRexRouting,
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

/// Legacy settings location, for explicit migration inventory only.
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

impl ConfigDir {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        ConfigDir { path: path.into() }
    }
}

/// Parse a duration like `30m`, `2h`, `90s`, `1d`.
///
/// # Errors
/// Rejects invalid numbers, unknown units and durations that overflow seconds.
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
    let seconds_per_unit = match unit {
        "s" | "" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        "w" => 7 * 86400,
        _ => return Err(bad()),
    };
    let secs = n.checked_mul(seconds_per_unit).ok_or_else(bad)?;
    Ok(jiff::SignedDuration::from_secs(secs))
}

/// The shortest exact rendering of a number of seconds: `90s`, `5m`, `2h`, `1d`.
#[must_use]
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
        let issues: IssuesSection = toml::from_str("default_type = \"investigation\"").unwrap();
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
