//! Project-only authorization for operator-provisioned script observation.
//! These attestations describe an independently enforced operator boundary;
//! configuration does not construct a sandbox or grant a bundle authority.

use std::collections::BTreeSet;
use std::path::{Component, Path};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::graph::{ResourceId, SourceLocation};
use super::{Name, WorkflowRef};

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GateExecution {
    #[serde(default)]
    pub enabled: bool,
    pub workflows: Vec<WorkflowRef>,
    pub context: Name,
}

#[derive(Debug, Clone)]
pub struct ResolvedGateExecution {
    pub enabled: bool,
    pub workflows: BTreeSet<ResourceId>,
    pub context: Name,
    pub origin: SourceLocation,
}

/// All fields attest operator enforcement, not assertions from the script/bundle.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each independent operator attestation must be explicit in the wire format"
)]
pub struct GateExecutorIsolation {
    pub disposable: bool,
    pub unprivileged: bool,
    pub no_host_access: bool,
    pub readonly_image: bool,
    pub bounded_resources: bool,
    pub broker_only_egress: bool,
    pub readonly_broker: bool,
    pub workload_identity: bool,
    pub secret_free: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GateExecutorLimits {
    pub cpu_ms: u64,
    pub memory_bytes: u64,
    pub scratch_bytes: u64,
    pub processes: u32,
    pub requests: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GateExecutorProfile {
    #[serde(default)]
    pub enabled: bool,
    pub argv: Vec<String>,
    pub policy_id: String,
    pub image_digest: String,
    pub target: String,
    pub audience: String,
    pub read_scopes: Vec<String>,
    pub egress: String,
    pub audit_identity: String,
    pub isolation: GateExecutorIsolation,
    pub limits: GateExecutorLimits,
}

/// Acceptance pins this entire value and the executable resolved at its origin.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GateExecutionBinding {
    pub context: String,
    pub workflow: ResourceId,
    pub profile: GateExecutorProfile,
    pub origin: SourceLocation,
}

fn concrete(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && !value
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "*?[]{}".contains(c))
}

impl GateExecutorProfile {
    /// Fail closed unless the operator has explicitly attested every boundary.
    ///
    /// # Errors
    /// Rejects disabled profiles, invalid commands, unsafe isolation and missing limits.
    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Err("operator executor profile is disabled".into());
        }
        let executable = self.argv.first().ok_or("executor argv must not be empty")?;
        let path = Path::new(executable);
        if executable.is_empty()
            || (!path.is_absolute() && !executable.contains('/'))
            || path
                .components()
                .any(|part| matches!(part, Component::ParentDir))
            || self.argv.iter().any(|arg| arg.contains('\0'))
        {
            return Err("executor argv requires an explicit path without parent traversal or NUL; PATH search is forbidden".into());
        }
        for (name, value) in [
            ("policy_id", self.policy_id.as_str()),
            ("target", self.target.as_str()),
            ("audience", self.audience.as_str()),
            ("egress", self.egress.as_str()),
            ("audit_identity", self.audit_identity.as_str()),
        ] {
            if !concrete(value) {
                return Err(format!(
                    "executor {name} requires a nonblank concrete identity without wildcards or whitespace"
                ));
            }
        }
        if !self
            .image_digest
            .strip_prefix("sha256:")
            .is_some_and(|digest| {
                digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
        {
            return Err("executor image_digest requires an immutable sha256 digest".into());
        }
        let mut scopes = BTreeSet::new();
        if self.read_scopes.is_empty()
            || self.read_scopes.iter().any(|scope| {
                !concrete(scope)
                    || scope.strip_suffix(":read").is_none_or(str::is_empty)
                    || !scopes.insert(scope)
            })
        {
            return Err("executor read_scopes require unique concrete resource:read capabilities without wildcards".into());
        }
        let isolation = &self.isolation;
        if ![
            isolation.disposable,
            isolation.unprivileged,
            isolation.no_host_access,
            isolation.readonly_image,
            isolation.bounded_resources,
            isolation.broker_only_egress,
            isolation.readonly_broker,
            isolation.workload_identity,
            isolation.secret_free,
        ]
        .into_iter()
        .all(|attested| attested)
        {
            return Err(
                "operator executor requires every independently enforced isolation attestation"
                    .into(),
            );
        }
        let limits = &self.limits;
        for (name, value, ceiling) in [
            ("cpu_ms", limits.cpu_ms, 30_000),
            ("memory_bytes", limits.memory_bytes, 1024 * 1024 * 1024),
            ("scratch_bytes", limits.scratch_bytes, 64 * 1024 * 1024),
            ("processes", u64::from(limits.processes), 64),
            ("requests", u64::from(limits.requests), 100),
        ] {
            if value == 0 || value > ceiling {
                return Err(format!(
                    "executor limit {name} must be positive and at most {ceiling}"
                ));
            }
        }
        Ok(())
    }
}
