//! Generic trusted gate declarations and pure validation. No handlers run here.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::effective::{EffectiveGate, Field};
use super::{GateRef, Name};

/// Omitted string limits remain bounded. Immutable script submissions always
/// retain the 16 KiB submission ceiling.
pub const DEFAULT_MAX_STRING_BYTES: usize = 16 * 1024;
pub const MAX_SCRIPT_BYTES: usize = 16 * 1024;

const RECEIPT_BINDINGS: &[&str] = &[
    "wait_id",
    "revision",
    "issue",
    "workflow",
    "landing",
    "repository",
    "repository_id",
    "worktree",
    "branch",
    "base",
    "head",
    "operation_id",
    "attempt_id",
    "policy_fingerprint",
    "definition_fingerprint",
    "executor_policy",
    "script_digest",
    "accepted_at",
    "deadline",
];

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Gate {
    pub extends: Option<GateRef>,
    pub locks: Option<Vec<GateLock>>,
    pub pool: Option<Name>,
    pub description: Option<String>,
    pub parameters: Option<BTreeMap<Name, GateParameter>>,
    pub handler: Option<GateHandler>,
    pub purpose: Option<GatePurpose>,
    pub completion_policy: Option<Name>,
    pub permissions: Option<Vec<String>>,
    pub display: Option<GateDisplay>,
    pub constraints: Option<GateConstraints>,
    pub schedule: Option<GateSchedule>,
    pub receipt: Option<GateReceipt>,
    pub interval: Option<String>,
    pub timeout: Option<String>,
}

/// Only the lock kind is authored. Checkout identities never come from TOML.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(transparent)]
#[schemars(transparent)]
pub struct GateLock(
    #[schemars(regex(
        pattern = "^(global|repository|worktree|base|resource:[A-Za-z_][A-Za-z0-9_-]*)$"
    ))]
    String,
);

impl GateLock {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for GateLock {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let key = String::deserialize(d)?;
        if matches!(key.as_str(), "global" | "repository" | "worktree" | "base")
            || key.strip_prefix("resource:").is_some_and(super::valid_name)
        {
            Ok(Self(key))
        } else {
            Err(serde::de::Error::custom(format!(
                "invalid gate lock {key:?}; expected global, repository, worktree, base or resource:NAME ([A-Za-z_][A-Za-z0-9_-]*)"
            )))
        }
    }
}

/// Stable scheduling policy. The installation's live slot counts are not pins.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GateRequirements {
    pub locks: Vec<GateLock>,
    pub locks_defaulted: bool,
    pub pool: Option<Name>,
}

impl GateRequirements {
    #[must_use]
    pub fn needs(&self, key: &str) -> bool {
        self.locks.iter().any(|lock| lock.as_str() == key)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GatePurpose {
    Completion,
    Prerequisite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GateOnPass {
    Close,
    Wake,
}

impl GatePurpose {
    #[must_use]
    pub fn default_on_pass(self) -> GateOnPass {
        match self {
            Self::Completion => GateOnPass::Close,
            Self::Prerequisite => GateOnPass::Wake,
        }
    }

    ///
    /// # Errors
    /// Rejects an on-pass action incompatible with this gate purpose.
    pub fn validate_on_pass(self, on_pass: GateOnPass) -> Result<(), GateValidationError> {
        if self == Self::Prerequisite && on_pass == GateOnPass::Close {
            return Err(invalid(
                "on_pass",
                "a prerequisite gate requires on_pass = wake",
            ));
        }
        Ok(())
    }
}

/// Defaults have the same concrete type as explicit inputs; no coercion is used.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum GateParameter {
    Integer {
        required: bool,
        description: String,
        #[serde(default)]
        default: Option<i64>,
        #[serde(default)]
        min: Option<i64>,
        #[serde(default)]
        max: Option<i64>,
    },
    String {
        required: bool,
        description: String,
        #[serde(default)]
        default: Option<String>,
        #[serde(default)]
        max_bytes: Option<usize>,
    },
    Duration {
        required: bool,
        description: String,
        #[serde(default)]
        default: Option<String>,
        #[serde(default)]
        min: Option<String>,
        #[serde(default)]
        max: Option<String>,
    },
    Instant {
        required: bool,
        description: String,
        #[serde(default)]
        default: Option<String>,
    },
    Script {
        required: bool,
        description: String,
        #[serde(default)]
        default: Option<ScriptSubmission>,
        #[serde(default)]
        max_bytes: Option<usize>,
    },
}

/// Immutable submitted bytes, never a path or executable command. Reading a file
/// into this value is an acceptance operation, not declaration/discovery I/O.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScriptSubmission {
    pub content: String,
    pub sha256: String,
}

impl GateParameter {
    pub(crate) fn resolve_defaults(&mut self) {
        match self {
            Self::String { max_bytes, .. } => {
                max_bytes.get_or_insert(DEFAULT_MAX_STRING_BYTES);
            }
            Self::Script { max_bytes, .. } => {
                max_bytes.get_or_insert(MAX_SCRIPT_BYTES);
            }
            _ => {}
        }
    }

    #[must_use]
    pub fn required(&self) -> bool {
        match self {
            Self::Integer { required, .. }
            | Self::String { required, .. }
            | Self::Duration { required, .. }
            | Self::Instant { required, .. }
            | Self::Script { required, .. } => *required,
        }
    }

    #[must_use]
    pub fn description(&self) -> &str {
        match self {
            Self::Integer { description, .. }
            | Self::String { description, .. }
            | Self::Duration { description, .. }
            | Self::Instant { description, .. }
            | Self::Script { description, .. } => description,
        }
    }

    #[must_use]
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Integer { .. } => "integer",
            Self::String { .. } => "string",
            Self::Duration { .. } => "duration",
            Self::Instant { .. } => "instant",
            Self::Script { .. } => "script",
        }
    }

    pub fn default_value(&self) -> Option<Value> {
        match self {
            Self::Integer { default, .. } => default.map(Value::from),
            Self::String { default, .. }
            | Self::Duration { default, .. }
            | Self::Instant { default, .. } => default.as_ref().map(|s| Value::String(s.clone())),
            Self::Script { default, .. } => default.as_ref().map(|s| {
                serde_json::json!({
                    "content": s.content, "sha256": s.sha256,
                })
            }),
        }
    }

    fn validate_declaration(&self, field: &str) -> Result<(), GateValidationError> {
        nonblank(field, self.description())?;
        match self {
            Self::Integer {
                min: Some(min),
                max: Some(max),
                ..
            } if min > max => {
                return Err(invalid(field, "minimum exceeds maximum"));
            }
            Self::Duration { min, max, .. } => {
                let min = min
                    .as_deref()
                    .map(parse_duration)
                    .transpose()
                    .map_err(|e| invalid(field, e.message))?;
                let max = max
                    .as_deref()
                    .map(parse_duration)
                    .transpose()
                    .map_err(|e| invalid(field, e.message))?;
                if matches!((min, max), (Some(min), Some(max)) if min > max) {
                    return Err(invalid(field, "minimum duration exceeds maximum"));
                }
            }
            Self::Script {
                max_bytes: Some(max),
                ..
            } if *max > MAX_SCRIPT_BYTES => {
                return Err(invalid(
                    field,
                    "script max_bytes exceeds the 16 KiB submission limit",
                ));
            }
            _ => {}
        }
        if let Some(default) = self.default_value() {
            self.validate_value(field, default)?;
        }
        Ok(())
    }

    /// Validate one input and return the same representation used in accepted waits.
    ///
    /// # Errors
    /// Rejects values outside the parameter's declared type or bounds.
    pub fn validate_value(&self, field: &str, value: Value) -> Result<Value, GateValidationError> {
        let wrong_type = || invalid(field, format!("expected {} input", self.type_name()));
        match self {
            Self::Integer { min, max, .. } => {
                let n = value.as_i64().ok_or_else(wrong_type)?;
                if min.is_some_and(|min| n < min) || max.is_some_and(|max| n > max) {
                    return Err(invalid(field, "integer is outside declared bounds"));
                }
            }
            Self::String { max_bytes, .. } => {
                let text = value.as_str().ok_or_else(wrong_type)?;
                if text.len() > max_bytes.unwrap_or(DEFAULT_MAX_STRING_BYTES) {
                    return Err(invalid(field, "string exceeds max_bytes"));
                }
            }
            Self::Duration { min, max, .. } => {
                let duration = parse_duration(value.as_str().ok_or_else(wrong_type)?)
                    .map_err(|e| invalid(field, e.message))?;
                for (bound, lower) in [(min, true), (max, false)] {
                    if let Some(bound) = bound {
                        let bound = parse_duration(bound).map_err(|e| invalid(field, e.message))?;
                        if (lower && duration < bound) || (!lower && duration > bound) {
                            return Err(invalid(field, "duration is outside declared bounds"));
                        }
                    }
                }
            }
            Self::Instant { .. } => {
                let instant = parse_instant(value.as_str().ok_or_else(wrong_type)?)
                    .map_err(|e| invalid(field, e.message))?;
                return Ok(Value::String(instant.to_string()));
            }
            Self::Script { max_bytes, .. } => {
                let script = value.as_object().ok_or_else(wrong_type)?;
                if script.len() != 2 {
                    return Err(wrong_type());
                }
                let content = script
                    .get("content")
                    .and_then(Value::as_str)
                    .ok_or_else(wrong_type)?;
                let sha256 = script
                    .get("sha256")
                    .and_then(Value::as_str)
                    .ok_or_else(wrong_type)?;
                if content.len() > max_bytes.unwrap_or(MAX_SCRIPT_BYTES) {
                    return Err(invalid(field, "script exceeds max_bytes"));
                }
                let digest = Sha256::digest(content.as_bytes());
                let mut expected = [0u8; 64];
                data_encoding::HEXLOWER.encode_mut(&digest, &mut expected);
                if sha256.as_bytes() != expected {
                    return Err(invalid(
                        field,
                        "script sha256 does not match immutable content",
                    ));
                }
            }
        }
        Ok(value)
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct GateConstraints {
    pub exactly_one: Vec<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GateHandler {
    BlockersSatisfied {},
    Executable {
        argv: Vec<String>,
        protocol: GateProtocol,
        #[serde(default)]
        context: BTreeMap<String, Value>,
        /// Explicit trusted capability executors, never selected from agent inputs.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        brokers: BTreeMap<String, GateBroker>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolver: Option<GateResolver>,
    },
}

/// Fixed arguments for read-only target resolution by this gate's executable.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GateResolver {
    #[schemars(length(min = 1))]
    pub args: Vec<String>,
    pub capability: String,
}

impl GateResolver {
    fn validate(
        &self,
        purpose: GatePurpose,
        permissions: &[String],
    ) -> Result<(), GateValidationError> {
        if purpose != GatePurpose::Completion {
            return Err(invalid(
                "handler.resolver",
                "only completion gates can resolve targets",
            ));
        }
        if self.args.is_empty()
            || self.args.iter().any(|arg| {
                arg.trim().is_empty()
                    || arg.contains('\0')
                    || ["{{", "{%", "${", "$("]
                        .iter()
                        .any(|token| arg.contains(token))
            })
        {
            return Err(invalid(
                "handler.resolver.args",
                "expected nonempty fixed arguments without templates or NUL bytes",
            ));
        }
        if !permissions.contains(&self.capability)
            || !self.capability.strip_suffix(":read").is_some_and(|scope| {
                !scope.is_empty() && !scope.chars().any(|c| c.is_whitespace() || c.is_control())
            })
        {
            return Err(invalid(
                "handler.resolver.capability",
                "resolver requires a declared <name>:read permission",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GateBroker {
    pub argv: Vec<String>,
    /// A durable operation reconciler may inspect an interrupted attempt.
    #[serde(default)]
    pub recoverable: bool,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema)]
pub enum GateProtocol {
    #[serde(rename = "gate-v1")]
    GateV1,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct GateSchedule {
    pub deadline_from: Option<GateDeadlineFrom>,
    pub first: GateFirstCheck,
    pub repeat: bool,
}

impl Default for GateSchedule {
    fn default() -> Self {
        Self {
            deadline_from: None,
            first: GateFirstCheck::Immediate,
            repeat: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GateDeadlineFrom {
    pub after: String,
    pub at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GateFirstCheck {
    Immediate,
    Deadline,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GateDisplay {
    pub fields: Vec<GateDisplayField>,
    pub link_hosts: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GateDisplayField {
    pub key: Name,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: GateFactType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GateFactType {
    String,
    Integer,
    Number,
    Boolean,
    Instant,
    Link,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GateReceipt {
    pub bindings: Vec<String>,
    pub evidence: BTreeMap<Name, GateFactType>,
    pub attestations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field}: {message}")]
pub struct GateValidationError {
    pub field: String,
    pub message: String,
}

fn invalid(field: &str, message: impl Into<String>) -> GateValidationError {
    GateValidationError {
        field: field.into(),
        message: message.into(),
    }
}

fn nonblank(field: &str, value: &str) -> Result<(), GateValidationError> {
    if value.trim().is_empty() {
        return Err(invalid(field, "must not be blank"));
    }
    Ok(())
}

fn unique<'a>(
    field: &str,
    values: impl IntoIterator<Item = &'a str>,
) -> Result<(), GateValidationError> {
    let mut seen = BTreeSet::new();
    for value in values {
        nonblank(field, value)?;
        if !seen.insert(value) {
            return Err(invalid(field, format!("duplicate value {value:?}")));
        }
    }
    Ok(())
}

fn required<'a, T>(field: &str, value: Option<&'a Field<T>>) -> Result<&'a T, GateValidationError> {
    value
        .map(|field| &field.value)
        .ok_or_else(|| invalid(field, "effective gate must declare or inherit this field"))
}

impl EffectiveGate {
    #[must_use]
    pub fn requirements(&self) -> GateRequirements {
        let mut locks = self.locks.as_ref().map_or_else(
            || vec![GateLock("global".into())],
            |field| field.value.clone(),
        );
        if self.permissions.as_ref().is_some_and(|field| {
            field
                .value
                .iter()
                .any(|permission| permission == "branch:land")
        }) && !locks.iter().any(|key| key.as_str() == "repository")
        {
            locks.push(GateLock("repository".into()));
        }
        GateRequirements {
            locks,
            locks_defaulted: self.locks.is_none(),
            pool: self.pool.as_ref().map(|field| field.value.clone()),
        }
    }

    /// Validate only effective fields: incomplete abstract parents are permitted.
    ///
    /// # Errors
    /// Reports missing fields and inconsistent handler, input, schedule or receipt policy.
    pub fn validate_definition(&self) -> Result<(), GateValidationError> {
        nonblank(
            "description",
            required("description", self.description.as_ref())?,
        )?;
        if let Some(locks) = &self.locks {
            unique("locks", locks.value.iter().map(GateLock::as_str))?;
        }
        let parameters = required("parameters", self.parameters.as_ref())?;
        let purpose = required("purpose", self.purpose.as_ref())?;
        let permissions = required("permissions", self.permissions.as_ref())?;
        unique("permissions", permissions.iter().map(String::as_str))?;
        for (name, parameter) in parameters {
            parameter.validate_declaration(&format!("parameters.{}", name.as_str()))?;
        }
        let mut scripts = parameters
            .values()
            .filter(|parameter| matches!(parameter, GateParameter::Script { .. }));
        if let Some(script) = scripts.next() {
            if scripts.next().is_some()
                || !matches!(
                    script,
                    GateParameter::Script {
                        required: true,
                        default: None,
                        ..
                    }
                )
            {
                return Err(invalid(
                    "parameters",
                    "script gates require exactly one required script parameter without a default",
                ));
            }
            if *purpose != GatePurpose::Prerequisite {
                return Err(invalid(
                    "purpose",
                    "script gates must be wake-only prerequisites",
                ));
            }
            if permissions.len() != 1 || permissions[0] != "script:observe" {
                return Err(invalid(
                    "permissions",
                    "script gates require only script:observe; mutation and other capabilities are forbidden",
                ));
            }
        }
        if matches!(
            required("handler", self.handler.as_ref())?,
            GateHandler::BlockersSatisfied {}
        ) && (*purpose != GatePurpose::Prerequisite
            || !parameters.is_empty()
            || !permissions.is_empty()
            || !required("display", self.display.as_ref())?
                .fields
                .is_empty()
            || self.interval.is_some()
            || self.timeout.is_some()
            || self.schedule.is_some())
        {
            return Err(invalid(
                "handler",
                "blockers_satisfied is a parameterless prerequisite without permissions, display fields or a schedule",
            ));
        }
        self.validate_handler(*purpose, permissions)?;
        self.validate_display()?;
        self.validate_schedule(parameters)?;
        self.validate_receipt(*purpose, permissions)?;
        for (name, field) in [("interval", &self.interval), ("timeout", &self.timeout)] {
            if let Some(field) = field {
                parse_duration(&field.value).map_err(|e| invalid(name, e.message))?;
            }
        }
        Ok(())
    }

    fn validate_handler(
        &self,
        purpose: GatePurpose,
        permissions: &[String],
    ) -> Result<(), GateValidationError> {
        let GateHandler::Executable {
            argv,
            context,
            brokers,
            resolver,
            ..
        } = required("handler", self.handler.as_ref())?
        else {
            return Ok(());
        };
        let executable = argv
            .first()
            .ok_or_else(|| invalid("handler", "argv must contain an explicit executable path"))?;
        let path = Path::new(executable);
        if executable.is_empty()
            || (!path.is_absolute() && !executable.contains('/'))
            || path.components().any(|c| matches!(c, Component::ParentDir))
            || argv.iter().any(|arg| arg.contains('\0'))
        {
            return Err(invalid(
                "handler",
                "argv requires an explicit executable path without parent traversal or NUL bytes; PATH search is forbidden",
            ));
        }
        if let Some(resolver) = resolver {
            resolver.validate(purpose, permissions)?;
        }
        for (capability, broker) in brokers {
            if !permissions.contains(capability) {
                return Err(invalid(
                    "handler",
                    "broker capability must be a declared permission",
                ));
            }
            let executable = broker
                .argv
                .first()
                .ok_or_else(|| invalid("handler", "broker argv is empty"))?;
            let path = Path::new(executable);
            if (!path.is_absolute() && !executable.contains('/'))
                || path.components().any(|c| matches!(c, Component::ParentDir))
                || broker.argv.iter().any(|arg| arg.contains('\0'))
            {
                return Err(invalid(
                    "handler",
                    "broker requires an explicit executable path without traversal or NUL",
                ));
            }
        }
        for name in RECEIPT_BINDINGS.iter().copied().chain([
            "execution",
            "inputs",
            "started_at",
            "primary_worktree",
            "git_identity",
            "worktree_identity",
            "workspace",
            "run_id",
            "head_oid",
            "completion_policy",
            "display_fields",
            "provider",
            "target",
            "source_repository",
            "destination_repository",
            "work_binding",
            "verify",
            "operation_dir",
        ]) {
            if context.contains_key(name) {
                return Err(invalid(
                    "handler",
                    format!("context cannot replace runner-owned {name:?}"),
                ));
            }
        }
        Ok(())
    }

    fn validate_display(&self) -> Result<(), GateValidationError> {
        let display = required("display", self.display.as_ref())?;
        if display.fields.len() > 20 {
            return Err(invalid(
                "display",
                "at most 20 display fields are permitted",
            ));
        }
        unique(
            "display",
            display.fields.iter().map(|field| field.key.as_str()),
        )?;
        for field in &display.fields {
            nonblank("display", &field.label)?;
            if field.label.len() > 128 || field.label.chars().any(char::is_control) {
                return Err(invalid(
                    "display",
                    "labels must be plain text of at most 128 UTF-8 bytes",
                ));
            }
        }
        unique("display", display.link_hosts.iter().map(String::as_str))?;
        let mut hosts = BTreeSet::new();
        for host in &display.link_hosts {
            if !valid_host(host) || !hosts.insert(host.to_ascii_lowercase()) {
                return Err(invalid(
                    "display",
                    "link_hosts must contain unique normalized hostnames, not URLs",
                ));
            }
        }
        Ok(())
    }

    fn validate_schedule(
        &self,
        parameters: &BTreeMap<Name, GateParameter>,
    ) -> Result<(), GateValidationError> {
        if let Some(constraints) = &self.constraints {
            for group in &constraints.value.exactly_one {
                unique("constraints", group.iter().map(String::as_str))?;
                if group.is_empty() {
                    return Err(invalid(
                        "constraints",
                        "exactly_one groups require parameter names",
                    ));
                }
                let mut guaranteed = 0;
                for name in group {
                    let parameter = parameter(parameters, name).ok_or_else(|| {
                        invalid("constraints", format!("unknown parameter {name:?}"))
                    })?;
                    guaranteed +=
                        usize::from(parameter.required() || parameter.default_value().is_some());
                }
                if guaranteed > 1 {
                    return Err(invalid(
                        "constraints",
                        "exactly_one group has multiple required/defaulted parameters",
                    ));
                }
            }
        }
        if let Some(schedule) = &self.schedule {
            if let Some(deadline) = &schedule.value.deadline_from {
                let after = parameter(parameters, &deadline.after);
                let at = parameter(parameters, &deadline.at);
                if !matches!(
                    after,
                    Some(GateParameter::Duration {
                        required: false,
                        ..
                    })
                ) || !matches!(
                    at,
                    Some(GateParameter::Instant {
                        required: false,
                        ..
                    })
                ) {
                    return Err(invalid(
                        "schedule",
                        "deadline_from requires optional duration after and optional instant at parameters",
                    ));
                }
                let constrained = self.constraints.as_ref().is_some_and(|constraints| {
                    constraints.value.exactly_one.iter().any(|group| {
                        group.len() == 2
                            && group.contains(&deadline.after)
                            && group.contains(&deadline.at)
                    })
                });
                if !constrained {
                    return Err(invalid(
                        "schedule",
                        "deadline_from parameters require an exactly_one constraint",
                    ));
                }
            } else if schedule.value.first == GateFirstCheck::Deadline || !schedule.value.repeat {
                return Err(invalid(
                    "schedule",
                    "deadline scheduling requires deadline_from",
                ));
            }
        }
        Ok(())
    }

    fn validate_receipt(
        &self,
        purpose: GatePurpose,
        permissions: &[String],
    ) -> Result<(), GateValidationError> {
        if purpose == GatePurpose::Completion && self.receipt.is_none() {
            return Err(invalid(
                "receipt",
                "completion gates require a receipt contract",
            ));
        }
        if let Some(receipt) = &self.receipt {
            unique("receipt", receipt.value.bindings.iter().map(String::as_str))?;
            unique(
                "receipt",
                receipt.value.attestations.iter().map(String::as_str),
            )?;
            if !["wait_id", "revision"]
                .iter()
                .all(|key| receipt.value.bindings.iter().any(|binding| binding == key))
            {
                return Err(invalid(
                    "receipt",
                    "receipt bindings must include wait_id and revision",
                ));
            }
            if receipt
                .value
                .bindings
                .iter()
                .any(|binding| !RECEIPT_BINDINGS.contains(&binding.as_str()))
            {
                return Err(invalid(
                    "receipt",
                    "receipt bindings must name runner-owned context",
                ));
            }
            if purpose == GatePurpose::Completion
                && !["repository", "base", "head"]
                    .iter()
                    .all(|key| receipt.value.bindings.iter().any(|binding| binding == key))
            {
                return Err(invalid(
                    "receipt",
                    "completion receipt bindings must include repository, base and head",
                ));
            }
            if receipt.value.evidence.is_empty() || receipt.value.attestations.is_empty() {
                return Err(invalid(
                    "receipt",
                    "receipt evidence and attestations must not be empty",
                ));
            }
            if receipt
                .value
                .attestations
                .iter()
                .any(|capability| !permissions.contains(capability))
            {
                return Err(invalid(
                    "receipt",
                    "receipt attestations must be declared permissions",
                ));
            }
        }
        Ok(())
    }

    /// An iterator deliberately retains duplicate input names until validation.
    /// Values and defaults are normalized once for the accepted snapshot.
    ///
    /// # Errors
    /// Rejects invalid definitions and missing, duplicate, unknown or invalid inputs.
    pub fn validate_inputs(
        &self,
        inputs: impl IntoIterator<Item = (String, Value)>,
    ) -> Result<BTreeMap<String, Value>, GateValidationError> {
        self.validate_definition()?;
        let parameters = required("parameters", self.parameters.as_ref())?;
        let mut values = BTreeMap::new();
        for (name, value) in inputs {
            let parameter = parameter(parameters, &name)
                .ok_or_else(|| invalid("inputs", format!("unknown parameter {name:?}")))?;
            if values.contains_key(&name) {
                return Err(invalid("inputs", format!("duplicate parameter {name:?}")));
            }
            let value = parameter.validate_value(&format!("inputs.{name}"), value)?;
            values.insert(name, value);
        }
        for (name, parameter) in parameters {
            if !values.contains_key(name.as_str()) {
                if let Some(default) = parameter.default_value() {
                    let value =
                        parameter.validate_value(&format!("inputs.{}", name.as_str()), default)?;
                    values.insert(name.as_str().into(), value);
                } else if parameter.required() {
                    return Err(invalid(
                        "inputs",
                        format!("missing required parameter {:?}", name.as_str()),
                    ));
                }
            }
        }
        if let Some(constraints) = &self.constraints {
            for group in &constraints.value.exactly_one {
                if group
                    .iter()
                    .filter(|name| values.contains_key(*name))
                    .count()
                    != 1
                {
                    return Err(invalid(
                        "inputs",
                        format!("exactly one of {} is required", group.join(", ")),
                    ));
                }
            }
        }
        Ok(values)
    }

    /// Compute a deadline from already validated inputs and the acceptance clock.
    /// Relative delays use checked arithmetic and are never recomputed on retry.
    ///
    /// # Errors
    /// Rejects malformed or ambiguous deadlines and timestamps outside the supported range.
    pub fn deadline(
        &self,
        inputs: &BTreeMap<String, Value>,
        accepted_at: jiff::Timestamp,
    ) -> Result<Option<jiff::Timestamp>, GateValidationError> {
        let Some(deadline) = self
            .schedule
            .as_ref()
            .and_then(|schedule| schedule.value.deadline_from.as_ref())
        else {
            return Ok(None);
        };
        match (inputs.get(&deadline.after), inputs.get(&deadline.at)) {
            (Some(after), None) => {
                let after = parse_duration(
                    after
                        .as_str()
                        .ok_or_else(|| invalid("schedule", "after must be a duration"))?,
                )?;
                accepted_at
                    .checked_add(after)
                    .map(Some)
                    .map_err(|_| invalid("schedule", "deadline overflows supported instant range"))
            }
            (None, Some(at)) => parse_instant(
                at.as_str()
                    .ok_or_else(|| invalid("schedule", "at must be an instant"))?,
            )
            .map(Some),
            _ => Err(invalid(
                "schedule",
                "deadline requires exactly one after/at value",
            )),
        }
    }

    /// A nonrepeating deadline cannot become polling through a wait override.
    ///
    /// # Errors
    /// Rejects invalid durations and polling overrides for nonrepeating gates.
    pub fn validate_every(
        &self,
        every: Option<&str>,
    ) -> Result<Option<jiff::SignedDuration>, GateValidationError> {
        if every.is_some()
            && (matches!(
                self.handler.as_ref().map(|field| &field.value),
                Some(GateHandler::BlockersSatisfied {})
            ) || self
                .schedule
                .as_ref()
                .is_some_and(|schedule| !schedule.value.repeat))
        {
            return Err(invalid(
                "every",
                "this gate does not permit repeating checks",
            ));
        }
        every.map(parse_duration).transpose()
    }
}

fn parameter<'a>(
    parameters: &'a BTreeMap<Name, GateParameter>,
    name: &str,
) -> Option<&'a GateParameter> {
    parameters
        .iter()
        .find_map(|(key, value)| (key.as_str() == name).then_some(value))
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.is_ascii()
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

/// Positive fixed durations, bounded by i64 milliseconds. Calendar units are not
/// deadlines; integer ms/s/m/h/d/w units have checked conversion and no overflow.
///
/// # Errors
/// Rejects malformed, nonpositive or overflowing millisecond durations.
pub fn parse_duration(raw: &str) -> Result<jiff::SignedDuration, GateValidationError> {
    let end = raw.bytes().take_while(u8::is_ascii_digit).count();
    let amount = raw[..end].parse::<i64>().map_err(|_| {
        invalid(
            "duration",
            "expected a positive bounded duration with ms/s/m/h/d/w unit",
        )
    })?;
    let multiplier = match &raw[end..] {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        "w" => 604_800_000,
        _ => return Err(invalid("duration", "expected ms/s/m/h/d/w duration unit")),
    };
    let millis = amount
        .checked_mul(multiplier)
        .filter(|amount| *amount > 0)
        .ok_or_else(|| {
            invalid(
                "duration",
                "duration must be positive and must not overflow",
            )
        })?;
    Ok(jiff::SignedDuration::from_millis(millis))
}

/// Restrict Jiff's broader parser to RFC3339 with an explicit numeric offset/Z.
///
/// # Errors
/// Rejects invalid or ambiguous instants, including leap seconds and unknown offsets.
pub fn parse_instant(raw: &str) -> Result<jiff::Timestamp, GateValidationError> {
    let fail = || invalid("instant", "expected RFC3339 instant with explicit offset");
    let bytes = raw.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't')
        || bytes[13] != b':'
        || bytes[16] != b':'
        || ![0..4, 5..7, 8..10, 11..13, 14..16, 17..19]
            .iter()
            .all(|range| bytes[range.clone()].iter().all(u8::is_ascii_digit))
    {
        return Err(fail());
    }
    // RFC3339's unknown local offset is not an unambiguous deadline. Jiff
    // also normalizes leap seconds, which would move a submitted deadline early.
    if &bytes[17..19] == b"60" {
        return Err(fail());
    }
    let mut offset = 19;
    if bytes.get(offset) == Some(&b'.') {
        offset += 1;
        let start = offset;
        while bytes.get(offset).is_some_and(u8::is_ascii_digit) {
            offset += 1;
        }
        if offset == start || offset - start > 9 {
            return Err(fail());
        }
    }
    let zone = &bytes[offset..];
    if zone == b"-00:00" {
        return Err(fail());
    }
    if !(matches!(zone, [b'Z' | b'z'])
        || zone.len() == 6
            && matches!(zone[0], b'+' | b'-')
            && zone[3] == b':'
            && zone[1..3]
                .iter()
                .chain(zone[4..6].iter())
                .all(u8::is_ascii_digit)
            && (zone[1] - b'0') * 10 + zone[2] - b'0' <= 23
            && (zone[4] - b'0') * 10 + zone[5] - b'0' <= 59)
    {
        return Err(fail());
    }
    raw.parse().map_err(|_| fail())
}
