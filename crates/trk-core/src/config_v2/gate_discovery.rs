//! Read-only eligibility projection shared by discovery and admission callers.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::Name;
use super::catalog::Catalog;
use super::effective::EffectiveGate;
use super::gate_execution::GateExecutionBinding;
use super::gates::{
    GateConstraints, GateDisplay, GateHandler, GateOnPass, GateParameter, GatePurpose, GateReceipt,
    GateRequirements, GateSchedule, parse_duration,
};
use super::graph::{GraphError, ResolvedReference};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Default)]
pub struct GateWorkspace {
    pub issue_worktree: bool,
    pub branch: Option<String>,
    pub base: Option<String>,
    pub repository: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ManualChoice {
    pub available: bool,
    pub example: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DiscoveredGate {
    pub name: String,
    pub reference: String,
    pub aliases: Vec<String>,
    pub description: String,
    pub parameters: BTreeMap<Name, GateParameter>,
    pub constraints: GateConstraints,
    pub purpose: GatePurpose,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_policy: Option<Name>,
    pub default_on_pass: GateOnPass,
    pub requirements: GateRequirements,
    pub concurrency: usize,
    pub pool_capacity: Option<usize>,
    pub availability: String,
    pub disabled_reason: Option<String>,
    pub example: String,
    pub origins: Vec<ResolvedReference>,
    pub definition_fingerprint: String,
    pub handler: GateHandler,
    pub permissions: Vec<String>,
    pub display: GateDisplay,
    pub receipt: Option<GateReceipt>,
    pub schedule: Option<GateSchedule>,
    pub interval: Option<String>,
    pub timeout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution: Option<GateExecutionBinding>,
}

fn describe_json(value: &impl Serialize) -> String {
    serde_json::to_string(value).unwrap_or_else(|e| format!("<cannot display policy: {e}>"))
}

impl DiscoveredGate {
    fn describe_queue(&self, output: &mut String) {
        use std::fmt::Write;
        let _ = write!(
            output,
            "Locks: {}{}; queue limit: {}",
            describe_json(&self.requirements.locks),
            if self.requirements.locks_defaulted {
                " (global default)"
            } else {
                ""
            },
            self.concurrency,
        );
        if let (Some(pool), Some(limit)) = (&self.requirements.pool, self.pool_capacity) {
            let _ = write!(output, "; pool: {} (limit {limit})", pool.as_str());
        }
        output.push_str(".\n");
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GateDiscovery {
    pub issue: String,
    pub workflow: String,
    pub landing: Option<String>,
    pub manual: ManualChoice,
    pub gates: Vec<DiscoveredGate>,
    pub disabled_reason: Option<String>,
}

fn manual(issue: &str) -> ManualChoice {
    ManualChoice {
        available: true,
        example: format!("trk wait {issue} --reason \"Which decision should I wait for?\" --json"),
    }
}

fn error(message: impl Into<String>) -> GraphError {
    GraphError {
        origin: None,
        import_chain: Vec::new(),
        message: message.into(),
    }
}

impl GateDiscovery {
    pub fn manual_only(issue: &str, reason: impl Into<String>) -> Self {
        Self {
            issue: issue.into(),
            workflow: String::new(),
            landing: None,
            manual: manual(issue),
            gates: Vec::new(),
            disabled_reason: Some(reason.into()),
        }
    }

    /// Project already-bound target inputs into the landing's offline discovery view.
    /// This does not change the trusted definition or the inputs checked at admission.
    ///
    /// # Errors
    /// Rejects missing landing gates, unknown inputs, invalid types, bounds or conflicts.
    pub fn apply_bound_defaults(
        &mut self,
        defaults: &serde_json::Map<String, Value>,
    ) -> Result<(), GraphError> {
        if defaults.is_empty() {
            return Ok(());
        }
        let gate = self
            .gates
            .iter_mut()
            .find(|gate| gate.purpose == GatePurpose::Completion)
            .ok_or_else(|| error("bound inputs require a selected landing gate"))?;
        for group in &gate.constraints.exactly_one {
            let mut present = group.iter().filter(|name| {
                defaults.contains_key(*name)
                    || gate.parameters.iter().any(|(key, param)| {
                        key.as_str() == *name
                            && (param.required() || param.default_value().is_some())
                    })
            });
            if present.nth(1).is_some() {
                return Err(error(format!(
                    "exactly one of {} is required",
                    group.join(", ")
                )));
            }
        }

        // Validate the complete projection before publishing any defaults.
        let mut bound = Vec::with_capacity(defaults.len());
        for (name, parameter) in &mut gate.parameters {
            let Some(value) = defaults.get(name.as_str()) else {
                continue;
            };
            if matches!(parameter, GateParameter::Script { .. }) {
                return Err(error("a target cannot supply script inputs"));
            }
            let value = parameter
                .validate_value(&format!("inputs.{}", name.as_str()), value.clone())
                .map_err(|e| error(e.to_string()))?;
            bound.push((parameter, value));
        }
        if bound.len() != defaults.len() {
            return Err(error("bound target contains unknown landing gate inputs"));
        }
        for (parameter, value) in bound {
            match (parameter, value) {
                (
                    GateParameter::Integer {
                        required, default, ..
                    },
                    value,
                ) => {
                    *required = false;
                    *default = value.as_i64();
                }
                (
                    GateParameter::String {
                        required, default, ..
                    }
                    | GateParameter::Duration {
                        required, default, ..
                    }
                    | GateParameter::Instant {
                        required, default, ..
                    },
                    Value::String(value),
                ) => {
                    *required = false;
                    *default = Some(value);
                }
                _ => unreachable!("validated non-script gate input"),
            }
        }
        gate.example = example_command(
            &self.issue,
            &gate.reference,
            gate.purpose,
            &gate.parameters,
            &gate.constraints,
        )?;
        Ok(())
    }

    /// Resolve only within this issue's eligible set; definitions/imports grant nothing.
    ///
    /// # Errors
    /// Reports an unknown, ambiguous or disabled gate.
    pub fn select(&self, name: &str) -> Result<&DiscoveredGate, GraphError> {
        let qualified = name.contains('.');
        let mut matches = self.gates.iter().filter(|gate| {
            if qualified {
                gate.aliases.iter().any(|alias| alias == name)
            } else {
                gate.name == name
                    || gate
                        .aliases
                        .iter()
                        .any(|alias| alias.rsplit('.').next() == Some(name))
            }
        });
        let gate = matches.next().ok_or_else(|| {
            error(format!(
                "inactive or unknown gate {name:?} for issue {}",
                self.issue
            ))
        })?;
        if matches.next().is_some() {
            return Err(error(format!(
                "ambiguous gate {name:?}; use a qualified eligible reference"
            )));
        }
        if let Some(reason) = &gate.disabled_reason {
            return Err(error(format!("gate {name:?} is disabled: {reason}")));
        }
        Ok(gate)
    }

    /// Generic validation, before any caller releases its claim or runs a handler.
    ///
    /// # Errors
    /// Rejects ineligible gates, missing policy, invalid on-pass actions and invalid inputs.
    pub fn validate_inputs(
        &self,
        catalog: &Catalog,
        name: &str,
        inputs: impl IntoIterator<Item = (String, Value)>,
        on_pass: Option<GateOnPass>,
    ) -> Result<BTreeMap<String, Value>, GraphError> {
        let selected = self.select(name)?;
        selected
            .purpose
            .validate_on_pass(on_pass.unwrap_or(selected.default_on_pass))
            .map_err(|e| error(e.to_string()))?;
        let id = &selected
            .origins
            .last()
            .ok_or_else(|| error("missing gate origin"))?
            .identity;
        let definition = catalog
            .resources
            .gates
            .get(id)
            .ok_or_else(|| error("gate policy changed since discovery"))?;
        if fingerprint(definition) != selected.definition_fingerprint {
            return Err(error("gate definition changed since discovery"));
        }
        if let Some(binding) = &selected.execution {
            let current = catalog
                .gate_execution_binding(id, &binding.workflow)
                .map_err(error)?;
            if current != *binding {
                return Err(error(
                    "gate execution authorization changed since discovery",
                ));
            }
        }
        definition
            .validate_inputs(inputs)
            .map_err(|e| error(e.to_string()))
    }

    /// Model-bound waiting guidance; full diagnostics remain available through `details`.
    #[must_use]
    pub fn briefing(&self) -> String {
        use std::fmt::Write;

        let mut output = String::from("## Waiting choices\n\nManual wait:\n\n");
        let _ = writeln!(output, "```sh\n{}\n```", self.manual.example);
        let _ = writeln!(
            output,
            "\nFull contracts and origins: `trk gates --issue {} --json` (omit `--json` for text).",
            self.issue
        );
        if let Some(reason) = &self.disabled_reason {
            let _ = writeln!(output, "\nGated waiting unavailable: {reason}");
        }
        if self.gates.iter().any(|gate| gate.disabled_reason.is_none()) {
            output.push_str("\nRuntime availability: unprobed; discovery runs no handlers or credential probes.\n");
        }
        for gate in &self.gates {
            let _ = writeln!(output, "\n### {}\n\n{}", gate.reference, gate.description);
            gate.describe_queue(&mut output);
            if let Some(reason) = &gate.disabled_reason {
                let _ = writeln!(output, "Disabled: {reason}");
            }
            match gate.purpose {
                GatePurpose::Prerequisite => output.push_str(
                    "Prerequisite: wake only; cannot complete the issue or discharge branch landing.\n",
                ),
                GatePurpose::Completion => output.push_str(
                    "Completion: default on-pass close; requires a validated completion receipt, including on-pass wake.\n",
                ),
            }
            for (name, parameter) in &gate.parameters {
                brief_parameter(&mut output, name, parameter);
            }
            for group in &gate.constraints.exactly_one {
                output.push_str("Exactly one of: ");
                for (index, name) in group.iter().enumerate() {
                    if index != 0 {
                        output.push_str(", ");
                    }
                    output.push_str(name);
                }
                output.push_str(".\n");
            }
            if gate.disabled_reason.is_none() {
                let _ = writeln!(output, "```sh\n{}\n```", gate.example);
            }
        }
        output
    }

    /// Full human-readable gate diagnostics, independent of model briefing size.
    #[must_use]
    pub fn details(&self) -> String {
        use std::fmt::Write;
        let mut output =
            String::from("## Waiting choices\n\nManual waiting is always available:\n\n");
        let _ = writeln!(output, "```sh\n{}\n```", self.manual.example);
        if let Some(reason) = &self.disabled_reason {
            let _ = writeln!(output, "\nGated waiting unavailable: {reason}");
        }
        for gate in &self.gates {
            let _ = writeln!(
                output,
                "\n### {} ({})\n\n{}",
                gate.name, gate.reference, gate.description
            );
            gate.describe_queue(&mut output);
            if let Some(reason) = &gate.disabled_reason {
                let _ = writeln!(output, "Disabled: {reason}");
            } else {
                output.push_str("Runtime availability: unprobed. Discovery runs no handlers or credential probes.\n");
            }
            let _ = writeln!(
                output,
                "Purpose: {:?}; default on-pass: {:?}.",
                gate.purpose, gate.default_on_pass
            );
            if let Some(policy) = &gate.completion_policy {
                let _ = writeln!(output, "Completion policy: {}.", describe_json(policy));
            }
            if matches!(gate.purpose, GatePurpose::Prerequisite) {
                output.push_str(
                    "Wake only; cannot complete the issue or discharge branch landing.\n",
                );
            }
            if gate.parameters.is_empty() {
                output.push_str("Parameters: none.\n");
            } else {
                for (name, schema) in &gate.parameters {
                    let _ = writeln!(
                        output,
                        "Parameter {}: {}",
                        name.as_str(),
                        describe_json(schema)
                    );
                }
            }
            let _ = writeln!(output, "Constraints: {}", describe_json(&gate.constraints));
            for origin in &gate.origins {
                let _ = writeln!(output, "Origin: {:?}", origin.identity);
            }
            if gate.disabled_reason.is_none() {
                let _ = writeln!(output, "```sh\n{}\n```", gate.example);
            }
        }
        output
    }
}

fn brief_parameter(output: &mut String, name: &Name, parameter: &GateParameter) {
    use std::fmt::Write;

    let _ = write!(
        output,
        "- {}: {}, {}",
        name.as_str(),
        parameter.type_name(),
        if parameter.required() {
            "required"
        } else {
            "optional"
        },
    );
    match parameter {
        GateParameter::Integer {
            default, min, max, ..
        } => {
            if let Some(default) = default {
                let _ = write!(output, ", default={default}");
            }
            if let Some(min) = min {
                let _ = write!(output, ", min={min}");
            }
            if let Some(max) = max {
                let _ = write!(output, ", max={max}");
            }
        }
        GateParameter::String {
            default, max_bytes, ..
        } => {
            if let Some(default) = default {
                let _ = write!(output, ", default={default:?}");
            }
            let _ = write!(
                output,
                ", max_bytes={}",
                max_bytes.unwrap_or(super::gates::DEFAULT_MAX_STRING_BYTES)
            );
        }
        GateParameter::Duration {
            default, min, max, ..
        } => {
            output.push_str(" (positive ms/s/m/h/d/w)");
            if let Some(default) = default {
                let _ = write!(output, ", default={default:?}");
            }
            if let Some(min) = min {
                let _ = write!(output, ", min={min}");
            }
            if let Some(max) = max {
                let _ = write!(output, ", max={max}");
            }
        }
        GateParameter::Instant { default, .. } => {
            output.push_str(" (RFC3339 with offset)");
            if let Some(default) = default {
                let _ = write!(output, ", default={default:?}");
            }
        }
        GateParameter::Script {
            default, max_bytes, ..
        } => {
            output.push_str(" (immutable UTF-8 + matching SHA-256)");
            if default.is_some() {
                output.push_str(", default supplied");
            }
            let _ = write!(
                output,
                ", max_bytes={}",
                max_bytes.unwrap_or(super::gates::MAX_SCRIPT_BYTES)
            );
        }
    }
    let _ = writeln!(output, " — {}", parameter.description());
}

/// Current trusted policy must still match the session's selected workflow/landing.
/// Workspace facts come from the caller's recorded/inspected Git identity, never inputs.
///
/// # Errors
/// Reports missing gate definitions or incomplete or invalid effective policy.
pub fn discover(
    catalog: &Catalog,
    issue: &str,
    workflow: &ResolvedReference,
    selected_landing: Option<&ResolvedReference>,
    workspace: &GateWorkspace,
) -> Result<GateDiscovery, GraphError> {
    let Some(definition) = catalog.resources.workflows.get(&workflow.identity) else {
        return Ok(GateDiscovery::manual_only(
            issue,
            "selected workflow is no longer present in trusted policy",
        ));
    };
    let binding = catalog
        .bindings
        .get(&workflow.identity)
        .map(|field| &field.value.landing);
    if binding.map(|reference| &reference.identity)
        != selected_landing.map(|reference| &reference.identity)
    {
        return Ok(GateDiscovery::manual_only(
            issue,
            "selected landing differs from current trusted policy; start a new session to select changed policy",
        ));
    }
    let mut references = definition
        .gates
        .as_ref()
        .map(|field| field.value.clone())
        .unwrap_or_default();
    if let Some(landing) = binding
        && let Some(gate) = catalog
            .resources
            .landings
            .get(&landing.identity)
            .ok_or_else(|| error("selected landing is missing from catalog"))?
            .gate
            .as_ref()
    {
        references.push(gate.value.clone());
    }
    let mut gates = Vec::with_capacity(references.len());
    for reference in references {
        gates.push(discover_gate(
            catalog, issue, workflow, workspace, &reference,
        )?);
    }
    Ok(GateDiscovery {
        issue: issue.into(),
        workflow: format!("workflows.{}", workflow.identity.name),
        landing: binding.map(|reference| format!("landings.{}", reference.identity.name)),
        manual: manual(issue),
        gates,
        disabled_reason: None,
    })
}

fn discover_gate(
    catalog: &Catalog,
    issue: &str,
    workflow: &ResolvedReference,
    workspace: &GateWorkspace,
    reference: &ResolvedReference,
) -> Result<DiscoveredGate, GraphError> {
    let missing = |field: &str| GraphError {
        origin: Some(Box::new(reference.origin.clone())),
        import_chain: reference.import_chain.clone(),
        message: format!("gate {:?} is missing {field}", reference.identity.name),
    };
    let gate = catalog
        .resources
        .gates
        .get(&reference.identity)
        .ok_or_else(|| missing("its definition"))?;
    let aliases: Vec<_> = catalog
        .gate_references
        .iter()
        .filter(|(_, candidate)| candidate.identity == reference.identity)
        .map(|(spelling, _)| spelling.clone())
        .collect();
    let spelling = aliases
        .first()
        .cloned()
        .unwrap_or_else(|| format!("gates.{}", reference.identity.name));
    let purpose = gate
        .purpose
        .as_ref()
        .ok_or_else(|| missing("purpose"))?
        .value;
    let mut disabled_reason = None;
    if aliases.is_empty() {
        disabled_reason =
            Some("gate has no public reference in the current configuration namespace".into());
    }
    let requirements = gate.requirements();
    if let Some(missing) = requirements.locks.iter().find(|key| match key.as_str() {
        "repository" => workspace.repository.is_none(),
        "base" => {
            workspace.repository.is_none()
                || workspace
                    .base
                    .as_deref()
                    .is_none_or(|base| base.trim().is_empty())
        }
        "worktree" => !workspace.issue_worktree || workspace.repository.is_none(),
        _ => false,
    }) {
        disabled_reason = Some(
            GraphError {
                origin: gate
                    .locks
                    .as_ref()
                    .and_then(|field| field.origins.last())
                    .or_else(|| gate.permissions.as_ref()?.origins.last())
                    .cloned()
                    .map(Box::new),
                import_chain: reference.import_chain.clone(),
                message: format!(
                    "cannot bind {:?} lock; select a repository with the required Git identity",
                    missing.as_str()
                ),
            }
            .to_string(),
        );
    }
    if matches!(purpose, GatePurpose::Completion)
        && (!workspace.issue_worktree
            || workspace.branch.is_none()
            || workspace.base.is_none()
            || workspace.repository.is_none())
    {
        disabled_reason = Some("branch completion requires an actual issue Git worktree and bound repository, branch and base identities".into());
    }
    let parameters = gate
        .parameters
        .as_ref()
        .ok_or_else(|| missing("parameters"))?
        .value
        .clone();
    let script = parameters
        .values()
        .any(|parameter| matches!(parameter, GateParameter::Script { .. }));
    let mut execution = None;
    if script {
        match catalog.gate_execution_binding(&reference.identity, &workflow.identity) {
            Ok(binding) => execution = Some(binding),
            Err(reason) => disabled_reason = Some(reason),
        }
    }
    let default_on_pass = purpose.default_on_pass();
    let constraints = gate
        .constraints
        .as_ref()
        .map(|field| field.value.clone())
        .unwrap_or_default();
    let example = example_command(issue, &spelling, purpose, &parameters, &constraints)?;
    Ok(DiscoveredGate {
        name: spelling.rsplit('.').next().unwrap_or(&spelling).into(),
        reference: spelling,
        aliases,
        description: gate
            .description
            .as_ref()
            .ok_or_else(|| missing("description"))?
            .value
            .clone(),
        parameters,
        constraints,
        purpose,
        completion_policy: gate
            .completion_policy
            .as_ref()
            .map(|field| field.value.clone()),
        default_on_pass,
        concurrency: catalog
            .settings
            .queue
            .concurrency
            .ok_or_else(|| error("missing queue concurrency"))?
            .get(),
        pool_capacity: requirements
            .pool
            .as_ref()
            .map(|name| {
                catalog
                    .settings
                    .queue
                    .pools
                    .get(name)
                    .map(|limit| limit.get())
                    .ok_or_else(|| error(format!("unknown queue pool {:?}", name.as_str())))
            })
            .transpose()?,
        requirements,
        availability: if disabled_reason.is_some() {
            "disabled"
        } else {
            "unprobed"
        }
        .into(),
        disabled_reason,
        example,
        origins: gate.lineage.clone(),
        definition_fingerprint: fingerprint(gate),
        handler: gate
            .handler
            .as_ref()
            .ok_or_else(|| missing("handler"))?
            .value
            .clone(),
        permissions: gate
            .permissions
            .as_ref()
            .ok_or_else(|| missing("permissions"))?
            .value
            .clone(),
        display: gate
            .display
            .as_ref()
            .ok_or_else(|| missing("display"))?
            .value
            .clone(),
        receipt: gate.receipt.as_ref().map(|field| field.value.clone()),
        schedule: gate.schedule.as_ref().map(|field| field.value.clone()),
        interval: gate.interval.as_ref().map(|field| field.value.clone()),
        timeout: gate_timeout(gate, script)?,
        execution,
    })
}

fn example_command(
    issue: &str,
    spelling: &str,
    purpose: GatePurpose,
    parameters: &BTreeMap<Name, GateParameter>,
    constraints: &GateConstraints,
) -> Result<String, GraphError> {
    use std::fmt::Write;
    let mut example = format!(
        "trk wait {issue} --gate {spelling} --reason \"{}\"",
        if matches!(purpose, GatePurpose::Completion) {
            "land verified work"
        } else {
            "resume pending work after this prerequisite"
        }
    );
    let mut examples: BTreeMap<String, String> = parameters
        .iter()
        .filter(|(_, parameter)| parameter.required() && parameter.default_value().is_none())
        .map(|(name, parameter)| Ok((name.as_str().to_owned(), example_value(parameter)?)))
        .collect::<Result<_, GraphError>>()?;

    for group in &constraints.exactly_one {
        if !group.iter().any(|name| {
            examples.contains_key(name)
                || parameters.iter().any(|(key, parameter)| {
                    key.as_str() == name && parameter.default_value().is_some()
                })
        }) && let Some((name, parameter)) = group.iter().find_map(|name| {
            parameters
                .iter()
                .find(|(key, _)| key.as_str() == name)
                .map(|(_, parameter)| (name, parameter))
        }) {
            examples.insert(name.clone(), example_value(parameter)?);
        }
    }
    for (name, value) in examples {
        if parameters.iter().any(|(key, parameter)| {
            key.as_str() == name && matches!(parameter, GateParameter::Script { .. })
        }) {
            example.push_str(" --script-file ./observation.sh");
        } else {
            let _ = write!(example, " --param {name}={value}");
        }
    }
    if matches!(purpose, GatePurpose::Prerequisite) {
        example.push_str(" --on-pass wake");
    }
    example.push_str(" --json");
    Ok(example)
}

fn gate_timeout(gate: &EffectiveGate, script: bool) -> Result<Option<String>, GraphError> {
    if script {
        let Some(timeout) = &gate.timeout else {
            return Ok(Some("30s".into()));
        };
        if parse_duration(&timeout.value).map_err(|e| error(e.to_string()))?
            > jiff::SignedDuration::from_secs(30)
        {
            return Ok(Some("30s".into()));
        }
    }
    Ok(gate.timeout.as_ref().map(|field| field.value.clone()))
}

pub(crate) fn fingerprint(gate: &EffectiveGate) -> String {
    // Source spans and diagnostic provenance are not execution authority:
    // unrelated config edits must not revoke an accepted gate.
    let mut value = serde_json::json!({
        "description": gate.description.as_ref().map(|field| &field.value),
        "parameters": gate.parameters.as_ref().map(|field| &field.value),
        "constraints": gate.constraints.as_ref().map(|field| &field.value),
        "handler": gate.handler.as_ref().map(|field| &field.value),
        "purpose": gate.purpose.as_ref().map(|field| &field.value),
        "completion_policy": gate.completion_policy.as_ref().map(|field| &field.value),
        "permissions": gate.permissions.as_ref().map(|field| &field.value),
        "display": gate.display.as_ref().map(|field| &field.value),
        "receipt": gate.receipt.as_ref().map(|field| &field.value),
        "schedule": gate.schedule.as_ref().map(|field| &field.value),
        "interval": gate.interval.as_ref().map(|field| &field.value),
        "timeout": gate.timeout.as_ref().map(|field| &field.value),
        "lineage": gate.lineage.iter().map(|reference| &reference.identity).collect::<Vec<_>>(),
    });
    // Keep the original digest for manifests with no scheduling declarations.
    if let Some(locks) = &gate.locks {
        value["locks"] = serde_json::json!(locks.value);
    }
    if let Some(pool) = &gate.pool {
        value["pool"] = serde_json::json!(pool.value);
    }
    let digest = Sha256::digest(value.to_string());
    let mut result = String::with_capacity(71);
    result.push_str("sha256:");
    data_encoding::HEXLOWER.encode_append(&digest, &mut result);
    result
}

fn example_value(parameter: &GateParameter) -> Result<String, GraphError> {
    Ok(match parameter {
        GateParameter::Integer { min, max, .. } => 1i64
            .max(min.unwrap_or(i64::MIN))
            .min(max.unwrap_or(i64::MAX))
            .to_string(),
        GateParameter::String { max_bytes, .. } => {
            let text = "rpt-42";
            format!(
                "'{}'",
                &text[..text.len().min(max_bytes.unwrap_or(text.len()))]
            )
        }
        GateParameter::Duration { min, max, .. } => {
            let mut millis = 1_200_000i128;
            if let Some(min) = min {
                millis = millis.max(
                    parse_duration(min)
                        .map_err(|e| error(e.to_string()))?
                        .as_millis(),
                );
            }
            if let Some(max) = max {
                millis = millis.min(
                    parse_duration(max)
                        .map_err(|e| error(e.to_string()))?
                        .as_millis(),
                );
            }
            format!("{millis}ms")
        }
        GateParameter::Instant { .. } => "2030-01-01T12:00:00Z".into(),
        GateParameter::Script { .. } => "'immutable-script-submission'".into(),
    })
}
