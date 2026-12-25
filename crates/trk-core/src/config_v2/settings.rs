//! Ordinary settings retain authored omissions; resolution supplies effective defaults.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::Name;

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct User {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(transparent)]
#[schemars(transparent)]
pub struct IssuePrefix(#[schemars(regex(pattern = "^[a-z0-9]{1,12}$"))] String);

impl IssuePrefix {
    pub(crate) const MAX_LEN: usize = 12;

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn is_valid(prefix: &str) -> bool {
        !prefix.is_empty()
            && prefix.len() <= Self::MAX_LEN
            && prefix
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    }
}

impl<'de> Deserialize<'de> for IssuePrefix {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let prefix = String::deserialize(d)?;
        if Self::is_valid(&prefix) {
            Ok(Self(prefix))
        } else {
            Err(serde::de::Error::custom(
                "issues.prefix must be 1–12 ASCII lowercase letters or digits",
            ))
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Issues {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_type: Option<Name>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_type_without_repository: Option<Name>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<IssuePrefix>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Claims {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_lease: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Wait {
    /// Deprecated: omit `true` (the default); keep `false` to require human CLI resume.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("deprecated" = true))]
    pub chat_resume: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Queue {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<std::num::NonZeroUsize>,
    /// Installation-wide concurrent gate limits, keyed by pool name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub pools: BTreeMap<Name, std::num::NonZeroUsize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_wakes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_if_gone: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gc: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gc_grace: Option<String>,
}

/// Installation-wide limit on outstanding worker attempts, across all scopes.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Capacity {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slots: Option<std::num::NonZeroUsize>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Run {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktrees: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verify: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Skill {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Launcher {
    pub profiles: BTreeMap<Name, LauncherProfile>,
    #[serde(rename = "use", skip_serializing_if = "Option::is_none")]
    pub use_profiles: Option<Vec<Name>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send_delay: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send_retries: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send_retry_delay: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct LauncherProfile {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_chars: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_max: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver: Option<LauncherDriver>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_output: Option<StartOutput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attach: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exists: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub close: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rename: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send_delay: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send_retries: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send_retry_delay: Option<u64>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LauncherDriver {
    Herdr,
    Rex,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StartOutput {
    Line,
    Json,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct View {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// Complete admission policy for one worker, never inherited per field.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Worker {
    pub query: String,
    pub slots: std::num::NonZeroUsize,
    #[serde(default)]
    pub rex_routing: WorkerRexRouting,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkerRexRouting {
    #[default]
    Repository,
    Fixed,
}
