//! Generic completion receipts authenticated by independently executed capabilities.
use crate::gate::{GateObservation, GateOutcome};
use crate::waits::{AcceptedWait, GatePurpose, GatedWait};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Bind the accepted receipt contract to this wait and execution attempt.
///
/// # Errors
/// Rejects a missing contract, invalid binding names and unbound identities.
pub fn bindings(accepted: &AcceptedWait, gate: &GatedWait, attempt: &str) -> Result<Value, String> {
    let names = accepted.obligations["receipt"]["bindings"]
        .as_array()
        .ok_or("missing completion receipt contract")?;
    let mut values = serde_json::Map::new();
    for name in names {
        let name = name.as_str().ok_or("invalid receipt binding name")?;
        let value = match name {
            "wait_id" => json!(accepted.wait_id),
            "revision" => json!(accepted.revision),
            "attempt_id" => json!(attempt),
            "accepted_at" => json!(accepted.accepted_at),
            "repository_id" => json!(accepted.repository.as_ref().map(|repo| &repo.id)),
            _ => gate.context[name].clone(),
        };
        if value.is_null() {
            return Err(format!("unbound receipt identity {name}"));
        }
        values.insert(name.into(), value);
    }
    Ok(Value::Object(values))
}

/// Check a satisfied completion gate against independently executed capabilities.
///
/// # Errors
/// Rejects missing or mismatched receipt bindings, evidence or attestations,
/// including evidence that cannot be encoded for comparison.
pub fn validate(
    observation: &GateObservation,
    accepted: &AcceptedWait,
    gate: &GatedWait,
    attempt: &str,
    capabilities: &Value,
) -> Result<(), String> {
    if observation.outcome != GateOutcome::Satisfied || gate.purpose != GatePurpose::Completion {
        return Ok(());
    }
    let receipt = observation
        .receipt
        .as_ref()
        .ok_or("completion requires a verified landing receipt")?;
    let expected = bindings(accepted, gate, attempt)?;
    if serde_json::to_value(&receipt.bindings).map_err(|e| e.to_string())? != expected {
        return Err("receipt bindings differ from accepted context".into());
    }
    let contract = &accepted.obligations["receipt"];
    let fields = contract["evidence"]
        .as_object()
        .ok_or("missing receipt evidence contract")?;
    if fields.len() != receipt.evidence.len() {
        return Err("receipt evidence fields differ from contract".into());
    }
    let mut evidence = BTreeMap::new();
    for (name, kind) in fields {
        let fact = receipt
            .evidence
            .get(name)
            .ok_or("missing receipt evidence")?;
        let encoded = serde_json::to_value(fact).map_err(|e| e.to_string())?;
        if encoded["type"] != *kind || fact.is_unknown() {
            return Err("unknown or mistyped receipt evidence".into());
        }
        evidence.insert(name.clone(), encoded["value"].clone());
    }
    let evidence = serde_json::to_value(evidence).map_err(|e| e.to_string())?;
    let required = contract["attestations"]
        .as_array()
        .ok_or("missing receipt attestations")?;
    if required.is_empty() || required.len() != receipt.attestations.len() {
        return Err("receipt attestation count differs from contract".into());
    }
    for capability in required {
        let capability = capability.as_str().ok_or("invalid receipt capability")?;
        let proof = &capabilities[capability];
        let reference = proof["reference"]
            .as_str()
            .ok_or("missing independent capability attestation")?;
        if reference.is_empty()
            || !receipt.attestations.iter().any(|value| value == reference)
            || proof["bindings"] != expected
            || proof["evidence"] != evidence
        {
            return Err(
                "receipt is not bound to independently executed capability evidence".into(),
            );
        }
    }
    Ok(())
}
