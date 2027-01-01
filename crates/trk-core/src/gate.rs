//! Provider-independent, pinned gate-v1 evidence. No validation performs I/O.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use url::{Host, Url};

pub const MAX_REQUEST_BYTES: u64 = 128 * 1024;
pub const MAX_STDOUT_BYTES: usize = 16 * 1024;
pub const MAX_STDERR_BYTES: usize = 16 * 1024;
pub const MAX_SUMMARY_BYTES: usize = 2 * 1024;
pub const MAX_FACTS: usize = 20;
pub const MAX_FACT_VALUE_BYTES: usize = 1024;
pub const MAX_LABEL_BYTES: usize = 128;
pub const MAX_URL_BYTES: usize = 2 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct GateProtocolError {
    pub message: String,
}

fn invalid(message: impl Into<String>) -> GateProtocolError {
    GateProtocolError {
        message: message.into(),
    }
}

pub type Result<T, E = GateProtocolError> = std::result::Result<T, E>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GateProtocol {
    #[serde(rename = "gate-v1")]
    V1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateOutcome {
    Pending,
    Satisfied,
    NeedsAttention,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FactType {
    String,
    Integer,
    Number,
    Boolean,
    Instant,
    Link,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DisplayField {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: FactType,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DisplaySchema {
    pub fields: Vec<DisplayField>,
    #[serde(default)]
    pub link_hosts: Vec<String>,
}

impl DisplaySchema {
    /// Parse and normalize a display schema.
    ///
    /// # Errors
    /// Rejects malformed or duplicate JSON fields and invalid display declarations.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let schema: Self = serde_json::from_value(strict_json(bytes)?)
            .map_err(|e| invalid(format!("invalid display schema: {e}")))?;
        schema.validated()
    }

    /// Check display declarations without changing their order or spelling.
    ///
    /// # Errors
    /// Rejects excessive fields, duplicate or unsafe keys, invalid labels and malformed hosts.
    pub fn validate(&self) -> Result<()> {
        if self.fields.len() > MAX_FACTS {
            return Err(invalid("display schema exceeds 20 fields"));
        }
        let mut keys = BTreeSet::new();
        for field in &self.fields {
            bounded(&field.key, MAX_LABEL_BYTES, "display key")?;
            if field.key.is_empty() || sanitize_text(&field.key) != field.key {
                return Err(invalid("display keys must be nonempty printable text"));
            }
            if !keys.insert(&field.key) {
                return Err(invalid(format!("duplicate display key: {}", field.key)));
            }
            bounded(&field.label, MAX_LABEL_BYTES, "display label")?;
            if sanitize_text(&field.label).trim().is_empty() {
                return Err(invalid("display labels must be nonblank"));
            }
        }
        for host in &self.link_hosts {
            normalized_host(host)?;
        }
        Ok(())
    }

    /// Validate at acceptance and persist this normalized, sanitized schema.
    ///
    /// # Errors
    /// Fails if the field declarations or allowed link hosts are invalid.
    pub fn validated(mut self) -> Result<Self> {
        self.validate()?;
        for field in &mut self.fields {
            field.label = sanitize_text(&field.label);
        }
        let mut hosts = BTreeSet::new();
        for host in &self.link_hosts {
            hosts.insert(normalized_host(host)?);
        }
        self.link_hosts = hosts.into_iter().collect();
        Ok(self)
    }
}

/// Links are stored after validation, not reinterpreted by renderers. A removed
/// URL retains its label and an explicit warning; it never changes the outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayLink {
    pub label: String,
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum GateFact {
    String {
        value: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unknown_reason: Option<String>,
    },
    Integer {
        value: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unknown_reason: Option<String>,
    },
    Number {
        value: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unknown_reason: Option<String>,
    },
    Boolean {
        value: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unknown_reason: Option<String>,
    },
    Instant {
        value: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unknown_reason: Option<String>,
    },
    Link {
        value: Option<DisplayLink>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unknown_reason: Option<String>,
    },
}

impl GateFact {
    #[must_use]
    pub fn kind(&self) -> FactType {
        match self {
            Self::String { .. } => FactType::String,
            Self::Integer { .. } => FactType::Integer,
            Self::Number { .. } => FactType::Number,
            Self::Boolean { .. } => FactType::Boolean,
            Self::Instant { .. } => FactType::Instant,
            Self::Link { .. } => FactType::Link,
        }
    }

    #[must_use]
    pub fn is_unknown(&self) -> bool {
        match self {
            Self::String { value, .. } | Self::Instant { value, .. } => value.is_none(),
            Self::Integer { value, .. } => value.is_none(),
            Self::Number { value, .. } => value.is_none(),
            Self::Boolean { value, .. } => value.is_none(),
            Self::Link { value, .. } => value.is_none(),
        }
    }

    fn validate(&mut self, hosts: &[String]) -> Result<()> {
        // Check the encoded *value*, before any sanitization or link removal.
        let encoded = serde_json::to_value(&*self).map_err(|e| invalid(e.to_string()))?;
        if let Self::Number {
            value: Some(value), ..
        } = self
            && !value.is_finite()
        {
            return Err(invalid("number facts must be finite"));
        }
        if serde_json::to_vec(&encoded["value"])
            .map_err(|e| invalid(e.to_string()))?
            .len()
            > MAX_FACT_VALUE_BYTES
        {
            return Err(invalid("fact value exceeds 1 KiB"));
        }
        let unknown = self.is_unknown();
        let reason = match self {
            Self::String {
                value,
                unknown_reason,
            } => {
                if let Some(text) = value {
                    *text = sanitize_text(text);
                }
                unknown_reason
            }
            Self::Instant {
                value,
                unknown_reason,
            } => {
                if let Some(text) = value {
                    validate_instant(text)?;
                }
                unknown_reason
            }
            Self::Link {
                value,
                unknown_reason,
            } => {
                if let Some(link) = value {
                    validate_link(link, hosts)?;
                }
                unknown_reason
            }
            Self::Integer { unknown_reason, .. }
            | Self::Number { unknown_reason, .. }
            | Self::Boolean { unknown_reason, .. } => unknown_reason,
        };
        if let Some(text) = reason {
            if !unknown {
                return Err(invalid("unknown_reason is only valid for null facts"));
            }
            bounded(text, MAX_FACT_VALUE_BYTES, "unknown reason")?;
            *text = sanitize_text(text);
        }
        Ok(())
    }
}

/// Shape-checked evidence only. The runner must separately check the accepted
/// receipt contract, exact bindings and broker-issued attestation provenance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateReceipt {
    pub bindings: BTreeMap<String, Value>,
    pub evidence: BTreeMap<String, GateFact>,
    pub attestations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateObservation {
    pub protocol: GateProtocol,
    pub outcome: GateOutcome,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_link: Option<DisplayLink>,
    pub facts: BTreeMap<String, GateFact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<GateReceipt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateLimits {
    pub stdout_bytes: usize,
    pub stderr_bytes: usize,
}

impl Default for GateLimits {
    fn default() -> Self {
        Self {
            stdout_bytes: MAX_STDOUT_BYTES,
            stderr_bytes: MAX_STDERR_BYTES,
        }
    }
}

impl GateLimits {
    /// Check a gate's capture bounds against the protocol maxima.
    ///
    /// # Errors
    /// Rejects zero stdout capacity or either limit above the protocol maximum.
    pub fn validate(self) -> Result<()> {
        if self.stdout_bytes == 0
            || self.stdout_bytes > MAX_STDOUT_BYTES
            || self.stderr_bytes > MAX_STDERR_BYTES
        {
            return Err(invalid(
                "gate limits may only lower the default capture bounds",
            ));
        }
        Ok(())
    }
}

impl GateObservation {
    /// Parse gate output under the default capture limits.
    ///
    /// # Errors
    /// Rejects oversized, malformed or schema-incompatible observations.
    pub fn parse(schema: &DisplaySchema, bytes: &[u8]) -> Result<Self> {
        Self::from_bytes(schema, bytes)
    }

    /// Decode and sanitize a single wire observation.
    ///
    /// # Errors
    /// Rejects invalid JSON, size violations and observations that fail protocol validation.
    pub fn from_bytes(schema: &DisplaySchema, bytes: &[u8]) -> Result<Self> {
        Self::from_bytes_with_limits(schema, bytes, GateLimits::default())
    }

    /// Decode and sanitize an observation using the supplied capture bounds.
    ///
    /// # Errors
    /// Rejects invalid limits or schema, excessive output, malformed wire data
    /// and invalid facts or receipts.
    pub fn from_bytes_with_limits(
        schema: &DisplaySchema,
        bytes: &[u8],
        limits: GateLimits,
    ) -> Result<Self> {
        limits.validate()?;
        if bytes.len() > limits.stdout_bytes {
            return Err(invalid("gate stdout exceeds protocol limit"));
        }
        let raw: RawObservation = serde_json::from_value(strict_json(bytes)?)
            .map_err(|e| invalid(format!("invalid gate-v1 result: {e}")))?;
        // The raw wire types require value/url and reject storage-only warnings.
        let observation = Self {
            protocol: raw.protocol,
            outcome: raw.outcome,
            summary: raw.summary,
            primary_link: raw.primary_link.map(Into::into),
            facts: convert_facts(raw.facts)?,
            receipt: raw
                .receipt
                .map(|receipt| -> Result<GateReceipt> {
                    Ok(GateReceipt {
                        bindings: receipt.bindings,
                        evidence: convert_facts(receipt.evidence)?,
                        attestations: receipt.attestations,
                    })
                })
                .transpose()?,
        };
        observation.validate_with_limits(schema, limits)
    }

    /// Validate and sanitize an observation under the default bounds.
    ///
    /// # Errors
    /// Rejects an invalid schema, excessive data, mismatched facts or malformed receipts.
    pub fn validate(self, schema: &DisplaySchema) -> Result<Self> {
        self.validate_with_limits(schema, GateLimits::default())
    }

    /// Validate typed input too; callers must store the returned sanitized value.
    ///
    /// # Errors
    /// Rejects invalid limits or schema, oversized data, invalid facts and
    /// unsafe receipt evidence. Unsafe display URLs are removed instead.
    pub fn validate_with_limits(
        mut self,
        schema: &DisplaySchema,
        limits: GateLimits,
    ) -> Result<Self> {
        limits.validate()?;
        schema.validate()?;
        let size = serde_json::to_vec(&self)
            .map_err(|e| invalid(e.to_string()))?
            .len();
        if size > limits.stdout_bytes {
            return Err(invalid("gate result exceeds protocol limit"));
        }
        bounded(&self.summary, MAX_SUMMARY_BYTES, "summary")?;
        self.summary = sanitize_text(&self.summary);
        if self.facts.len() != schema.fields.len() {
            return Err(invalid(
                "facts must contain every declared display field and no others",
            ));
        }
        let hosts = schema
            .link_hosts
            .iter()
            .map(|host| normalized_host(host))
            .collect::<Result<Vec<_>>>()?;
        for field in &schema.fields {
            let fact = self
                .facts
                .get_mut(&field.key)
                .ok_or_else(|| invalid(format!("missing display fact: {}", field.key)))?;
            if fact.kind() != field.kind {
                return Err(invalid(format!("wrong fact type: {}", field.key)));
            }
            fact.validate(&hosts)?;
        }
        if let Some(link) = &mut self.primary_link {
            validate_link(link, &hosts)?;
        }
        if let Some(receipt) = &mut self.receipt {
            for (key, value) in &receipt.bindings {
                if key.is_empty() || sanitize_text(key) != *key {
                    return Err(invalid("invalid receipt binding name"));
                }
                validate_identity_value(value)?;
            }
            if receipt.evidence.len() > MAX_FACTS {
                return Err(invalid("receipt exceeds 20 evidence fields"));
            }
            for (key, fact) in &mut receipt.evidence {
                bounded(key, MAX_LABEL_BYTES, "receipt evidence key")?;
                if key.is_empty() || sanitize_text(key) != *key {
                    return Err(invalid("invalid receipt evidence key"));
                }
                if fact.is_unknown() {
                    return Err(invalid("receipt evidence cannot be null"));
                }
                match fact {
                    GateFact::String {
                        value: Some(text), ..
                    } if sanitize_text(text) != *text => {
                        return Err(invalid("receipt evidence contains unsafe text"));
                    }
                    GateFact::Link {
                        value: Some(link), ..
                    } if sanitize_text(&link.label) != link.label
                        || link
                            .url
                            .as_ref()
                            .is_none_or(|url| safe_url(url, &hosts).is_err()) =>
                    {
                        return Err(invalid("receipt evidence contains an unsafe link"));
                    }
                    _ => {}
                }
                fact.validate(&hosts)?;
            }
            if receipt
                .attestations
                .iter()
                .any(|id| id.is_empty() || sanitize_text(id) != *id)
            {
                return Err(invalid("invalid receipt attestation reference"));
            }
        }
        Ok(self)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawObservation {
    protocol: GateProtocol,
    outcome: GateOutcome,
    summary: String,
    #[serde(default, deserialize_with = "present")]
    primary_link: Option<RawLink>,
    facts: BTreeMap<String, RawFact>,
    #[serde(default, deserialize_with = "present")]
    receipt: Option<RawReceipt>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFact {
    #[serde(rename = "type")]
    kind: FactType,
    value: Value,
    #[serde(default, deserialize_with = "present")]
    unknown_reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLink {
    label: String,
    url: String,
}

impl From<RawLink> for DisplayLink {
    fn from(link: RawLink) -> Self {
        Self {
            label: link.label,
            url: Some(link.url),
            warning: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawReceipt {
    bindings: BTreeMap<String, Value>,
    evidence: BTreeMap<String, RawFact>,
    attestations: Vec<String>,
}

fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

fn convert_facts(raw: BTreeMap<String, RawFact>) -> Result<BTreeMap<String, GateFact>> {
    raw.into_iter()
        .map(|(key, raw)| {
            if serde_json::to_vec(&raw.value)
                .map_err(|e| invalid(e.to_string()))?
                .len()
                > MAX_FACT_VALUE_BYTES
            {
                return Err(invalid(format!("fact value exceeds 1 KiB: {key}")));
            }
            let reason = raw.unknown_reason;
            let value = raw.value;
            // Deserialize into each declared type rather than coercing JSON values.
            let fact = match raw.kind {
                FactType::String => GateFact::String {
                    value: typed_value(value)?,
                    unknown_reason: reason,
                },
                FactType::Integer => GateFact::Integer {
                    value: typed_value(value)?,
                    unknown_reason: reason,
                },
                FactType::Number => GateFact::Number {
                    value: typed_value(value)?,
                    unknown_reason: reason,
                },
                FactType::Boolean => GateFact::Boolean {
                    value: typed_value(value)?,
                    unknown_reason: reason,
                },
                FactType::Instant => GateFact::Instant {
                    value: typed_value(value)?,
                    unknown_reason: reason,
                },
                FactType::Link => GateFact::Link {
                    value: typed_value::<RawLink>(value)?.map(Into::into),
                    unknown_reason: reason,
                },
            };
            Ok((key, fact))
        })
        .collect()
}

fn typed_value<T: de::DeserializeOwned>(value: Value) -> Result<Option<T>> {
    serde_json::from_value(value).map_err(|e| invalid(format!("invalid fact value: {e}")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunnerErrorKind {
    Execution,
    Protocol,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoundedDiagnostic {
    pub text: String,
    pub original_bytes: usize,
    pub truncated: bool,
}

impl BoundedDiagnostic {
    /// Secrets must be supplied by the executor before any durable capture.
    /// Redaction precedes sanitization and UTF-8-safe truncation.
    #[must_use]
    pub fn capture(text: &str, max_bytes: usize, secrets: &[&str]) -> Self {
        let original_bytes = text.len();
        let mut redacted = Cow::Borrowed(text);
        for secret in secrets {
            if !secret.is_empty() && redacted.contains(*secret) {
                redacted = Cow::Owned(redacted.replace(*secret, "[REDACTED]"));
            }
        }
        let mut text = sanitize_text(&redacted);
        let max_bytes = max_bytes.min(MAX_STDERR_BYTES);
        let truncated = text.len() > max_bytes;
        if truncated {
            let mut end = max_bytes;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        Self {
            text,
            original_bytes,
            truncated,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunnerError {
    pub kind: RunnerErrorKind,
    pub code: String,
    pub diagnostic: BoundedDiagnostic,
}

impl RunnerError {
    pub fn new(kind: RunnerErrorKind, code: impl Into<String>, diagnostic: &str) -> Self {
        Self {
            kind,
            code: code.into(),
            diagnostic: BoundedDiagnostic::capture(diagnostic, MAX_STDERR_BYTES, &[]),
        }
    }

    /// Enforce bounds even for deserialized or directly constructed errors.
    ///
    /// # Errors
    /// Rejects blank, nonprintable or oversized runner error codes.
    pub fn validate(mut self) -> Result<Self> {
        bounded(&self.code, MAX_LABEL_BYTES, "runner error code")?;
        if self.code.trim().is_empty() || sanitize_text(&self.code) != self.code {
            return Err(invalid("runner error code must be nonblank printable text"));
        }
        let mut diagnostic =
            BoundedDiagnostic::capture(&self.diagnostic.text, MAX_STDERR_BYTES, &[]);
        diagnostic.original_bytes = self.diagnostic.original_bytes;
        diagnostic.truncated |= self.diagnostic.truncated;
        self.diagnostic = diagnostic;
        Ok(self)
    }
}

fn bounded(text: &str, max: usize, name: &str) -> Result<()> {
    if text.len() > max {
        Err(invalid(format!("{name} exceeds {max} UTF-8 bytes")))
    } else {
        Ok(())
    }
}

fn normalized_host(host: &str) -> Result<String> {
    if host.is_empty()
        || host
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        || host.contains(['/', '\\', '@', '?', '#', '%'])
    {
        return Err(invalid("link_hosts entries must be bare hostnames"));
    }
    let host = Host::parse(host).map_err(|_| invalid("invalid link hostname"))?;
    let normalized = host.to_string().trim_end_matches('.').to_owned();
    if normalized.is_empty() {
        return Err(invalid("invalid link hostname"));
    }
    Ok(normalized)
}

fn validate_identity_value(value: &Value) -> Result<()> {
    match value {
        Value::String(text) if sanitize_text(text) != *text => {
            return Err(invalid("receipt bindings contain unsafe identity text"));
        }
        Value::Array(values) => {
            for value in values {
                validate_identity_value(value)?;
            }
        }
        Value::Object(values) => {
            for (key, value) in values {
                if sanitize_text(key) != *key {
                    return Err(invalid("receipt bindings contain unsafe keys"));
                }
                validate_identity_value(value)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_link(link: &mut DisplayLink, hosts: &[String]) -> Result<()> {
    bounded(&link.label, MAX_LABEL_BYTES, "link label")?;
    link.label = sanitize_text(&link.label);
    if let Some(url) = &link.url {
        bounded(url, MAX_URL_BYTES, "link URL")?;
        if let Ok(url) = safe_url(url, hosts) {
            link.url = Some(url);
            link.warning = None;
        } else {
            link.url = None;
            link.warning = Some("Unsafe link removed".into());
        }
    } else if link.warning.is_some() {
        link.warning = Some("Unsafe link removed".into());
    } else {
        return Err(invalid("link must contain a URL or a removal warning"));
    }
    Ok(())
}

/// Return a normalized URL without fetching it. Unsafe URLs are data errors for
/// this function; observation validation removes them without changing outcome.
///
/// # Errors
/// Rejects excessive length, unsafe characters, malformed escapes, non-HTTPS
/// URLs, user information and hosts outside the pinned allowlist.
pub fn safe_url(text: &str, allowed_hosts: &[String]) -> Result<String> {
    bounded(text, MAX_URL_BYTES, "link URL")?;
    if text
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || unsafe_format(c))
        || text.contains('\\')
    {
        return Err(invalid("URL contains unsafe characters"));
    }
    // Decode once for validation only: encoded controls and malformed escapes
    // must not become an OSC/newline after a renderer decodes the URL.
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut pos = 0;
    while pos < bytes.len() {
        if bytes[pos] == b'%' {
            let hex = bytes
                .get(pos + 1..pos + 3)
                .ok_or_else(|| invalid("malformed URL escape"))?;
            let digit = |b: u8| {
                char::from(b)
                    .to_digit(16)
                    .and_then(|d| u8::try_from(d).ok())
            };
            let byte = digit(hex[0])
                .zip(digit(hex[1]))
                .map(|(a, b)| a * 16 + b)
                .ok_or_else(|| invalid("malformed URL escape"))?;
            decoded.push(byte);
            pos += 3;
        } else {
            decoded.push(bytes[pos]);
            pos += 1;
        }
    }
    if decoded.iter().any(|b| *b <= 0x1f || *b == 0x7f)
        || String::from_utf8_lossy(&decoded)
            .chars()
            .any(|c| c.is_control() || unsafe_format(c))
    {
        return Err(invalid("URL contains encoded controls"));
    }
    let url = Url::parse(text).map_err(|_| invalid("invalid absolute HTTPS URL"))?;
    if url.scheme() != "https"
        || !text
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid("URL must be absolute HTTPS without userinfo"));
    }
    // Even empty userinfo (`https://@host`) is not allowed.
    let authority = text[8..].split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return Err(invalid("URL userinfo is forbidden"));
    }
    let host = url
        .host_str()
        .ok_or_else(|| invalid("URL has no hostname"))?;
    let normalized = normalized_host(host)?;
    if !allowed_hosts
        .iter()
        .any(|allowed| normalized_host(allowed).is_ok_and(|allowed| allowed == normalized))
    {
        return Err(invalid("URL hostname is not in pinned allowlist"));
    }
    Ok(url.to_string())
}

fn validate_instant(text: &str) -> Result<()> {
    // Timestamp's parser accepts a wider temporal grammar. Enforce RFC3339's
    // separators and explicit offset before using it for calendar validation.
    let bytes = text.as_bytes();
    let shape = bytes.len() >= 20
        && bytes.get(4) == Some(&b'-')
        && bytes.get(7) == Some(&b'-')
        && matches!(bytes.get(10), Some(b'T' | b't'))
        && bytes.get(13) == Some(&b':')
        && bytes.get(16) == Some(&b':');
    if !shape {
        return Err(invalid(
            "instant facts must be RFC3339 with an explicit offset",
        ));
    }
    let mut pos = 19;
    if bytes.get(pos) == Some(&b'.') {
        pos += 1;
        let start = pos;
        while bytes.get(pos).is_some_and(u8::is_ascii_digit) {
            pos += 1;
        }
        if pos == start {
            return Err(invalid("invalid RFC3339 fractional seconds"));
        }
    }
    let offset = &bytes[pos..];
    let valid_offset = matches!(offset, [b'Z' | b'z'])
        || (offset.len() == 6
            && matches!(offset[0], b'+' | b'-')
            && offset[3] == b':'
            && [offset[1], offset[2], offset[4], offset[5]]
                .iter()
                .all(u8::is_ascii_digit));
    if !valid_offset || text.parse::<jiff::Timestamp>().is_err() {
        return Err(invalid(
            "instant facts must be RFC3339 with an explicit offset",
        ));
    }
    Ok(())
}

fn unsafe_format(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}'
        | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}'
        | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{3164}'
        | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
        | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// Strip terminal escape sequences including OSC payloads, direction controls
/// and nonprinting characters. Surfaces still need their own plain-text escaping.
#[must_use]
pub fn sanitize_text(text: &str) -> String {
    #[derive(Clone, Copy)]
    enum State {
        Text,
        Escape,
        Csi,
        String,
        StringEscape,
    }
    let mut state = State::Text;
    let mut clean = String::with_capacity(text.len());
    for c in text.chars() {
        state = match state {
            State::Text => match c {
                '\u{1b}' => State::Escape,
                '\u{9b}' => State::Csi,
                '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => State::String,
                _ => {
                    if !c.is_control() && !unsafe_format(c) {
                        clean.push(c);
                    }
                    State::Text
                }
            },
            State::Escape => match c {
                '[' => State::Csi,
                ']' | 'P' | 'X' | '^' | '_' => State::String,
                '\u{20}'..='\u{2f}' => State::Escape,
                _ => State::Text,
            },
            State::Csi => {
                if ('\u{40}'..='\u{7e}').contains(&c) {
                    State::Text
                } else {
                    State::Csi
                }
            }
            State::String => match c {
                '\u{7}' | '\u{9c}' => State::Text,
                '\u{1b}' => State::StringEscape,
                _ => State::String,
            },
            State::StringEscape => match c {
                '\\' | '\u{7}' | '\u{9c}' => State::Text,
                '\u{1b}' => State::StringEscape,
                _ => State::String,
            },
        };
    }
    clean
}

// serde_json::Value normally overwrites duplicate keys. This visitor rejects
// them recursively, including receipts and fact values, before typed decoding.
struct StrictJson(Value);

impl<'de> Deserialize<'de> for StrictJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct StrictVisitor;
        impl<'de> Visitor<'de> for StrictVisitor {
            type Value = StrictJson;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("JSON without duplicate keys")
            }
            fn visit_unit<E: de::Error>(self) -> std::result::Result<Self::Value, E> {
                Ok(StrictJson(Value::Null))
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> std::result::Result<Self::Value, E> {
                Ok(StrictJson(v.into()))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> std::result::Result<Self::Value, E> {
                Ok(StrictJson(v.into()))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> std::result::Result<Self::Value, E> {
                Ok(StrictJson(v.into()))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> std::result::Result<Self::Value, E> {
                serde_json::Number::from_f64(v)
                    .map(|v| StrictJson(Value::Number(v)))
                    .ok_or_else(|| E::custom("numbers must be finite"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<Self::Value, E> {
                Ok(StrictJson(v.into()))
            }
            fn visit_string<E: de::Error>(self, v: String) -> std::result::Result<Self::Value, E> {
                Ok(StrictJson(v.into()))
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = seq.next_element::<StrictJson>()? {
                    values.push(value.0);
                }
                Ok(StrictJson(Value::Array(values)))
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut values = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if values.contains_key(&key) {
                        return Err(de::Error::custom(format!("duplicate JSON key: {key}")));
                    }
                    values.insert(key, map.next_value::<StrictJson>()?.0);
                }
                Ok(StrictJson(Value::Object(values)))
            }
        }
        deserializer.deserialize_any(StrictVisitor)
    }
}

/// Decode a handler or resolver message without accepting ambiguous fields.
///
/// # Errors
/// Rejects malformed JSON, trailing data and duplicate keys at any depth.
pub fn strict_json(bytes: &[u8]) -> Result<Value> {
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let value = StrictJson::deserialize(&mut deserializer)
        .map_err(|e| invalid(format!("invalid JSON: {e}")))?;
    deserializer
        .end()
        .map_err(|e| invalid(format!("extra protocol output: {e}")))?;
    Ok(value.0)
}

#[cfg(test)]
#[path = "gate_tests.rs"]
mod tests;
