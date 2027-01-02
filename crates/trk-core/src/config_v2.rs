//! Schema-2 authoring contract. Parsing is pure: no imports, commands, defaults,
//! settings layers or resources are resolved here.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Deserializer, Serialize};

pub mod catalog;
pub mod effective;
pub mod effective_settings;
pub mod gate_discovery;
pub mod gate_execution;
pub mod gates;
pub mod graph;
pub mod resources;
pub mod settings;

pub use gates::{Gate, GateParameter, GatePurpose};

/// Configuration grammar version, independent of JSON/SQLite and bundle API.
pub const CONFIG_SCHEMA_VERSION: u32 = 2;

/// Identifier shared by aliases, public names, and local resource names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(transparent)]
#[schemars(transparent)]
pub struct Name(#[schemars(regex(pattern = "^[A-Za-z_][A-Za-z0-9_-]*$"))] String);

impl Name {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for Name {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        if valid_name(&s) {
            Ok(Self(s))
        } else {
            Err(serde::de::Error::custom(
                "expected a name matching [A-Za-z_][A-Za-z0-9_-]*",
            ))
        }
    }
}

fn valid_name(s: &str) -> bool {
    let mut chars = s.bytes();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

macro_rules! reference {
    ($name:ident, $kind:literal) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            #[must_use] pub fn as_str(&self) -> &str { &self.0 }
            #[must_use] pub fn alias(&self) -> Option<&str> {
                let mut parts = self.0.split('.');
                let first = parts.next()?;
                parts.next()?;
                parts.next().map(|_| first)
            }
            #[must_use] pub fn name(&self) -> &str { self.0.rsplit_once('.').map_or(&self.0, |(_, name)| name) }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let s = String::deserialize(d)?;
                let mut parts = s.split('.');
                let valid = match (parts.next(), parts.next(), parts.next(), parts.next()) {
                    (Some(kind), Some(name), None, None) => kind == $kind && valid_name(name),
                    (Some(alias), Some(kind), Some(name), None) => valid_name(alias) && kind == $kind && valid_name(name),
                    _ => false,
                };
                if valid { Ok(Self(s)) } else {
                    Err(serde::de::Error::custom(concat!("expected ", $kind, ".<name> or <alias>.", $kind, ".<name>")))
                }
            }
        }

        impl JsonSchema for $name {
            fn schema_name() -> std::borrow::Cow<'static, str> { stringify!($name).into() }
            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                schemars::json_schema!({
                    "type": "string",
                    "pattern": concat!("^([A-Za-z_][A-Za-z0-9_-]*\\.)?", $kind, "\\.[A-Za-z_][A-Za-z0-9_-]*$")
                })
            }
        }
    };
}

reference!(CompositionRef, "compositions");
reference!(TypeRef, "types");
reference!(AgentRef, "agents");
reference!(ComputeRef, "compute");
reference!(HarnessRef, "harnesses");
reference!(WorkflowRef, "workflows");
reference!(LandingRef, "landings");
reference!(PromptRef, "prompts");
reference!(GateRef, "gates");

/// Explicit TOML file path or a versioned embedded bundle identifier. This does
/// not assert that the file/bundle exists. No expansion or I/O happens in parsing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ImportSource(String);

impl ImportSource {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for ImportSource {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let builtin = s
            .strip_prefix("builtin:")
            .and_then(|s| s.split_once('@'))
            .is_some_and(|(name, api)| {
                valid_name(name)
                    && !api.starts_with('0')
                    && !api.is_empty()
                    && api.bytes().all(|c| c.is_ascii_digit())
            });
        // This is the case-sensitive grammar suffix, including the filename `.toml`.
        let path = s.strip_suffix(".toml").is_some()
            && !s
                .chars()
                .any(|c| c.is_control() || ":~$*?[]{}`\\".contains(c));
        if builtin || path {
            Ok(Self(s))
        } else {
            Err(serde::de::Error::custom(
                "expected an explicit .toml path without expansion or builtin:<name>@<positive API version>",
            ))
        }
    }
}

impl JsonSchema for ImportSource {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ImportSource".into()
    }
    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        schemars::json_schema!({
            "type": "string",
            "pattern": "^(builtin:[A-Za-z_][A-Za-z0-9_-]*@[1-9][0-9]*|[^:~$*?\\[\\]{}`\\\\\\x00-\\x1f\\x7f-\\x9f]*\\.toml)$"
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(into = "u32")]
pub struct SchemaVersion;

impl From<SchemaVersion> for u32 {
    fn from(_: SchemaVersion) -> Self {
        CONFIG_SCHEMA_VERSION
    }
}
impl<'de> Deserialize<'de> for SchemaVersion {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if u32::deserialize(d)? == CONFIG_SCHEMA_VERSION {
            Ok(Self)
        } else {
            Err(serde::de::Error::custom(
                "unsupported configuration schema; expected schema = 2",
            ))
        }
    }
}
impl JsonSchema for SchemaVersion {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ConfigSchemaVersion".into()
    }
    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        schemars::json_schema!({"type": "integer", "const": 2})
    }
}

/// User configuration, optional repository overrides and imported bundles share this grammar.
/// Imports expose names; only `use` activates a composition. Missing fields are
/// omissions, not effective defaults. A resolver supplies defaults and inheritance.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: SchemaVersion,
    #[serde(default, rename = "use", skip_serializing_if = "Option::is_none")]
    pub use_composition: Option<CompositionRef>,
    #[serde(default)]
    pub imports: BTreeMap<Name, ImportSource>,
    #[serde(default)]
    pub exports: Exports,
    #[serde(default)]
    pub compositions: BTreeMap<Name, Composition>,
    #[serde(default)]
    pub types: BTreeMap<Name, IssueType>,
    #[serde(default)]
    pub agents: BTreeMap<Name, Agent>,
    #[serde(default)]
    pub prompts: BTreeMap<Name, Prompt>,
    #[serde(default)]
    pub workflows: BTreeMap<Name, Workflow>,
    #[serde(default)]
    pub landings: BTreeMap<Name, Landing>,
    #[serde(default)]
    pub gates: BTreeMap<Name, Gate>,
    /// Grants come only from the selected root (repository manifest if present,
    /// otherwise user manifest), never from imports or a lower layer.
    #[serde(default)]
    pub gate_execution: BTreeMap<GateRef, gate_execution::GateExecution>,
    #[serde(default)]
    pub gate_executors: BTreeMap<Name, gate_execution::GateExecutorProfile>,
    #[serde(default)]
    pub harnesses: BTreeMap<Name, Harness>,
    #[serde(default)]
    pub compute: Compute,
    #[serde(default)]
    pub bindings: Bindings,
    #[serde(default)]
    pub routes: BTreeMap<Name, Route>,
    #[serde(default)]
    pub user: settings::User,
    #[serde(default)]
    pub issues: settings::Issues,
    #[serde(default)]
    pub claims: settings::Claims,
    #[serde(default)]
    pub wait: settings::Wait,
    #[serde(default)]
    pub queue: settings::Queue,
    #[serde(default)]
    pub capacity: settings::Capacity,
    #[serde(default)]
    pub run: settings::Run,
    #[serde(default)]
    pub skill: settings::Skill,
    #[serde(default)]
    pub launcher: settings::Launcher,
    #[serde(default)]
    pub views: BTreeMap<Name, settings::View>,
    /// Workers belong to their defining root; imported workers are inert.
    #[serde(default)]
    pub workers: BTreeMap<Name, settings::Worker>,
    /// Literal instructions from the selected root only: repository manifest
    /// if present, otherwise user manifest. Tags do not merge across roots.
    #[serde(default, deserialize_with = "crate::config::deserialize_tags")]
    pub tags: BTreeMap<String, String>,
}

/// Local references export definitions; alias-qualified references explicitly
/// re-export an imported public name. Transitive aliases are never consumer paths.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Exports {
    pub compositions: BTreeMap<Name, CompositionRef>,
    pub types: BTreeMap<Name, TypeRef>,
    pub agents: BTreeMap<Name, AgentRef>,
    pub compute: BTreeMap<Name, ComputeRef>,
    pub harnesses: BTreeMap<Name, HarnessRef>,
    pub workflows: BTreeMap<Name, WorkflowRef>,
    pub landings: BTreeMap<Name, LandingRef>,
    pub prompts: BTreeMap<Name, PromptRef>,
    pub gates: BTreeMap<Name, GateRef>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Composition {
    pub extends: Option<CompositionRef>,
    pub description: Option<String>,
    pub types: Option<BTreeMap<Name, TypeRef>>,
    pub routes: Option<BTreeMap<Name, Route>>,
    pub bindings: Option<Bindings>,
    pub compute: Option<ComputeSelection>,
    pub default_type: Option<Name>,
    pub default_type_without_repository: Option<Name>,
}

/// Checkout association, independent of the type's required answers and route.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RepositoryPolicy {
    #[default]
    Required,
    Optional,
    Forbidden,
}

impl RepositoryPolicy {
    #[must_use]
    pub fn allows(self, has_repository: bool) -> bool {
        self.rejection(has_repository).is_none()
    }

    pub(crate) fn rejection(self, has_repository: bool) -> Option<&'static str> {
        match (self, has_repository) {
            (Self::Required, false) => Some("requires a repository; use --repo . or --repo PATH"),
            (Self::Forbidden, true) => Some("forbids a repository; omit --repo"),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Optional => "optional",
            Self::Forbidden => "forbidden",
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct IssueType {
    pub extends: Option<TypeRef>,
    pub description: Option<String>,
    pub repository: Option<RepositoryPolicy>,
    /// Ordered required creation answers. Omitted inherits; a list replaces whole.
    pub fields: Option<Vec<Name>>,
    pub guidance: Option<Vec<PromptRef>>,
    pub append_guidance: Vec<PromptRef>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Agent {
    pub extends: Option<AgentRef>,
    pub description: Option<String>,
    pub instructions: Option<Vec<PromptRef>>,
    pub guidance: Option<Vec<PromptRef>>,
    pub append_guidance: Vec<PromptRef>,
    pub tools: Option<ToolPolicy>,
    pub integrations: Option<BTreeMap<Name, Integration>>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolPolicy {
    Unrestricted {},
    Allow { tools: Vec<String> },
    Deny { tools: Vec<String> },
    None {},
}

impl ToolPolicy {
    #[must_use]
    pub fn mode(&self) -> ToolMode {
        match self {
            Self::Unrestricted {} => ToolMode::Unrestricted,
            Self::Allow { .. } => ToolMode::Allow,
            Self::Deny { .. } => ToolMode::Deny,
            Self::None {} => ToolMode::None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "transport", rename_all = "snake_case", deny_unknown_fields)]
pub enum Integration {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
}

impl Integration {
    #[must_use]
    pub fn transport(&self) -> IntegrationTransport {
        match self {
            Self::Stdio { .. } => IntegrationTransport::Stdio,
            Self::Http { .. } => IntegrationTransport::Http,
        }
    }
}

/// Exactly one source per fragment. Paths and includes are bundle-local.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
pub enum Prompt {
    Inline {
        text: String,
        #[serde(default)]
        extends: Option<PromptRef>,
        #[serde(default)]
        append_guidance: Vec<PromptRef>,
    },
    File {
        path: String,
        #[serde(default)]
        extends: Option<PromptRef>,
        #[serde(default)]
        append_guidance: Vec<PromptRef>,
    },
    Extends {
        extends: PromptRef,
        #[serde(default)]
        append_guidance: Vec<PromptRef>,
    },
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Workflow {
    pub extends: Option<WorkflowRef>,
    pub description: Option<String>,
    pub workspace: Option<Workspace>,
    pub deliverable: Option<Deliverable>,
    pub guidance: Option<Vec<PromptRef>>,
    pub append_guidance: Vec<PromptRef>,
    pub gates: Option<Vec<GateRef>>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Workspace {
    IssueWorktree,
    ProjectRoot,
    SessionDirectory,
    RepositoryOrSession,
    TrackerConfiguration,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Deliverable {
    Branch,
    Notes,
    ServiceOperation,
    ProjectConfiguration,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Landing {
    pub extends: Option<LandingRef>,
    pub description: Option<String>,
    pub kind: Option<Name>,
    pub setup: Option<LandingSetup>,
    pub guidance: Option<Vec<PromptRef>>,
    pub append_guidance: Vec<PromptRef>,
    pub gate: Option<GateRef>,
}

/// Presentation and availability hints only. A landing's gate defines its authority.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct LandingSetup {
    pub label: Option<String>,
    /// Short name used in the setup preview and `config.run.landing` prompt context.
    pub mode: Option<Name>,
    pub authentication: Option<Name>,
    pub command: Option<Name>,
    pub notice: Option<String>,
    pub empty_verify_warning: Option<String>,
}

/// Bind landing to the referenced workflow, not to every route in a composition.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Bindings {
    pub landing: BTreeMap<WorkflowRef, LandingRef>,
}

/// A route is one complete replacement, never a privilege-bearing deep merge.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Route {
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub issue_type: Option<TypeRef>,
    pub agent: AgentRef,
    pub workflow: WorkflowRef,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Compute {
    pub default: Option<ComputeRef>,
    pub by_difficulty: Option<ByDifficulty>,
    pub profiles: BTreeMap<Name, ComputeProfile>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ComputeSelection {
    pub default: Option<ComputeRef>,
    pub by_difficulty: Option<ByDifficulty>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ByDifficulty {
    pub small: Option<ComputeRef>,
    pub standard: Option<ComputeRef>,
    pub hard: Option<ComputeRef>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ComputeProfile {
    pub extends: Option<ComputeRef>,
    pub description: Option<String>,
    pub harness: Option<HarnessRef>,
    pub model: Option<String>,
    pub reasoning: Option<Reasoning>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Reasoning {
    None,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
}

/// Adapter templates use the existing MiniJinja convention. Lists/maps replace
/// whole fields through extends. No model, tools or role defaults live here.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Harness {
    pub extends: Option<HarnessRef>,
    pub description: Option<String>,
    pub command: Option<String>,
    pub args: Option<Vec<String>>,
    pub args_json: Option<String>,
    pub env: Option<BTreeMap<String, String>>,
    pub files: Option<BTreeMap<String, String>>,
    pub model_args: Option<Vec<String>>,
    pub reasoning_args: Option<BTreeMap<Reasoning, Vec<String>>>,
    /// Exact model IDs and their supported reasoning levels. Whole-map replacement.
    /// An empty level list supports model selection without explicit reasoning.
    pub models: Option<BTreeMap<String, Vec<Reasoning>>>,
    pub tool_policy: Option<BTreeMap<ToolMode, Vec<String>>>,
    /// Supported transports; absence inherits, explicit empty supports none.
    pub integrations: Option<Vec<IntegrationTransport>>,
    pub briefing: Option<Briefing>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ToolMode {
    Unrestricted,
    Allow,
    Deny,
    None,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Briefing {
    Arg,
    Send,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IntegrationTransport {
    Stdio,
    Http,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grammar {
    Legacy,
    V2,
}

/// Original origin and a byte span into the original UTF-8 TOML source. Display
/// includes one-based line/column; callers can retain the span for editor links.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{path}:{line}:{column}: {message}")]
pub struct ParseError {
    pub path: PathBuf,
    pub span: Range<usize>,
    pub line: usize,
    pub column: usize,
    pub message: String,
}

fn parse<T: serde::de::DeserializeOwned>(path: &Path, text: &str) -> Result<T, ParseError> {
    toml::from_str(text).map_err(|e: toml::de::Error| {
        let span = e.span().unwrap_or(0..0);
        let prefix = &text[..span.start.min(text.len())];
        ParseError {
            path: path.into(),
            line: prefix.bytes().filter(|c| *c == b'\n').count() + 1,
            column: prefix.rsplit('\n').next().unwrap_or("").chars().count() + 1,
            span,
            message: e.message().into(),
        }
    })
}

/// Detect mode without touching files, interpreting imports or migrating legacy
/// settings. Any explicit unsupported version is an error, not legacy fallback.
///
/// # Errors
/// Returns a parse error for malformed TOML or an unsupported schema version.
pub fn detect_grammar(path: &Path, text: &str) -> Result<Grammar, ParseError> {
    #[derive(Deserialize)]
    struct Probe {
        schema: Option<SchemaVersion>,
    }
    let probe: Probe = parse(path, text)?;
    Ok(if probe.schema.is_some() {
        Grammar::V2
    } else {
        Grammar::Legacy
    })
}

impl Manifest {
    ///
    /// # Errors
    /// Rejects malformed TOML and values that do not satisfy the schema-2 grammar.
    pub fn parse(path: &Path, text: &str) -> Result<Self, ParseError> {
        parse(path, text)
    }
}

/// Machine-readable structural contract; semantic reference/capability checks
/// belong to the resolver. Generate with the `config-schema` Cargo example.
#[must_use]
pub fn schema() -> Schema {
    let mut schema = schemars::schema_for!(Manifest);
    schema.insert(
        "$id".into(),
        serde_json::json!("https://rodrigosetti.github.io/trk/schema/config-v2.schema.json"),
    );
    schema
}
