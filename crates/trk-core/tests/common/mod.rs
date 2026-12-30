#![allow(dead_code)]

use serde_json::json;
use trk_core::Result;
use trk_core::gate::{DisplaySchema, GateObservation, GateOutcome};
use trk_core::model::OnPass;
use trk_core::ops::CheckResult;
use trk_core::store::Ctx;
use trk_core::waits::{GateEvidence, GatePurpose, GateSchedule, GatedWait, WaitPayload};

pub(crate) fn gate(name: &str, on_pass: OnPass) -> GatedWait {
    GatedWait {
        gate: name.into(),
        definition_fingerprint: "sha256:test-fixture".into(),
        inputs: json!({}),
        context: json!({}),
        handler: json!({"kind":"executable", "argv":["test-gate"], "protocol":"gate-v1"}),
        display: DisplaySchema::default(),
        schedule: GateSchedule {
            interval_seconds: 300,
            timeout_ms: 30_000,
            next_check_at: "2026-06-01T12:00:00Z".into(),
            deadline: None,
        },
        on_pass,
        purpose: if on_pass == OnPass::Wake {
            GatePurpose::Prerequisite
        } else {
            GatePurpose::Completion
        },
        obligations: json!({"receipt":{
            "bindings":["wait_id", "revision", "attempt_id"],
            "evidence":{"verified":"boolean"},
            "attestations":["test-verifier"]
        }}),
    }
}

#[allow(
    clippy::unwrap_used,
    reason = "The gate observation fixture must match its schema"
)]
pub(crate) fn observation(outcome: GateOutcome, summary: &str) -> GateObservation {
    GateObservation::from_bytes(
        &DisplaySchema::default(),
        &serde_json::to_vec(&json!({
            "protocol":"gate-v1", "outcome":outcome, "summary":summary, "facts":{}
        }))
        .unwrap(),
    )
    .unwrap()
}

pub(crate) fn record(
    ctx: &Ctx<'_>,
    id: &str,
    outcome: GateOutcome,
    resume: Option<i64>,
) -> Result<CheckResult> {
    record_evidence(
        ctx,
        id,
        GateEvidence::Observation {
            observation: observation(outcome, "Named gate observation"),
        },
        resume,
    )
}

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "Gate evidence fixtures require an accepted wait and valid attestations"
)]
pub(crate) fn record_evidence(
    ctx: &Ctx<'_>,
    id: &str,
    mut evidence: GateEvidence,
    resume: Option<i64>,
) -> Result<CheckResult> {
    let accepted = ctx.accepted_wait(id)?.expect("accepted gate fixture");
    let attempt = format!("attempt-{}", uuid::Uuid::new_v4());
    let mut attestations = serde_json::Value::Null;
    if let WaitPayload::Gated { gate } = &accepted.payload
        && gate.purpose == GatePurpose::Completion
        && let GateEvidence::Observation { observation } = &mut evidence
        && observation.outcome == GateOutcome::Satisfied
    {
        let bindings = trk_core::receipt::bindings(&accepted, gate, &attempt).unwrap();
        let reference = format!("test-proof:{attempt}");
        observation.receipt = Some(
            serde_json::from_value(json!({
                "bindings": bindings,
                "evidence": {"verified":{"type":"boolean", "value":true}},
                "attestations": [reference]
            }))
            .unwrap(),
        );
        attestations = json!({"test-verifier":{
            "reference":reference, "bindings":bindings, "evidence":{"verified":true}
        }});
    }
    let result = ctx
        .record_attested_gate_result(
            id,
            &accepted.wait_id,
            trk_core::waits::GateAttempt {
                id: &attempt,
                started_at: &ctx.now.to_string(),
                duration_ms: None,
            },
            evidence,
            attestations,
        )?
        .expect("current accepted gate fixture");
    ctx.restore_gate_result(id, &result.result_id, resume)
}
