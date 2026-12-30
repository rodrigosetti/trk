//! Immutable accepted waits, exact observations, and delivery attribution.
//!
//! Gate resolution/execution supplies trusted snapshots; reading these records
//! never resolves current configuration or queries a provider.

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::gate::{DisplaySchema, GateObservation, RunnerError};
use crate::model::{Claim, OnPass, State};
use crate::store::{CLAIM_COLS, Ctx, row_to_claim};
use crate::{Code, Error, Result};

mod blockers;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcceptedWait {
    pub wait_id: String,
    pub revision: i64,
    pub accepted_at: String,
    pub pending_work: String,
    /// Immutable association, including the physical Git common directory.
    #[serde(default)]
    pub repository: Option<crate::repository::Repository>,
    #[serde(default)]
    pub original_claim: Option<Claim>,
    pub obligations: Value,
    #[serde(flatten)]
    pub payload: WaitPayload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WaitPayload {
    Manual,
    Gated {
        #[serde(flatten)]
        gate: Box<GatedWait>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GatePurpose {
    Completion,
    Prerequisite,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateSchedule {
    pub interval_seconds: i64,
    pub timeout_ms: u64,
    pub next_check_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<String>,
}

/// The resolver's fully validated, pinned execution policy, never agent overrides.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatedWait {
    pub gate: String,
    pub definition_fingerprint: String,
    pub inputs: Value,
    pub context: Value,
    pub handler: Value,
    pub display: DisplaySchema,
    pub schedule: GateSchedule,
    pub on_pass: OnPass,
    pub purpose: GatePurpose,
    /// Selected workflow/landing policy, independent of display or outcomes.
    #[serde(skip)]
    pub obligations: Value,
}

impl GatedWait {
    /// Check the pinned execution policy before accepting a gated wait.
    ///
    /// # Errors
    /// Rejects missing identity, malformed inputs or context, incompatible pass
    /// actions, invalid timing and invalid display schemas.
    pub fn validate(&self) -> Result<()> {
        let invalid = |message| Error::new(Code::InvalidField, message);
        if self.gate.trim().is_empty() || self.definition_fingerprint.trim().is_empty() {
            return Err(invalid("gated waits require a pinned definition identity"));
        }
        if !self.inputs.is_object() || !self.context.is_object() || !self.handler.is_object() {
            return Err(invalid("gate inputs, context and handler must be objects"));
        }
        if self.purpose == GatePurpose::Prerequisite && self.on_pass != OnPass::Wake {
            return Err(invalid("prerequisite gates require on_pass wake"));
        }
        if self.observes_blockers() {
            if self.purpose != GatePurpose::Prerequisite
                || self
                    .inputs
                    .as_object()
                    .is_some_and(|inputs| !inputs.is_empty())
                || self.schedule.deadline.is_some()
                || self.schedule.interval_seconds != 0
                || self.schedule.timeout_ms == 0
                || !self.display.fields.is_empty()
            {
                return Err(invalid("invalid blocker prerequisite policy"));
            }
        } else if self.schedule.interval_seconds <= 0 || self.schedule.timeout_ms == 0 {
            return Err(invalid("gate interval and timeout must be positive"));
        }
        self.schedule
            .next_check_at
            .parse::<jiff::Timestamp>()
            .map_err(|_| invalid("gate next check must be an RFC3339 instant"))?;
        if let Some(deadline) = &self.schedule.deadline {
            deadline
                .parse::<jiff::Timestamp>()
                .map_err(|_| invalid("gate deadline must be an RFC3339 instant"))?;
        }
        self.display
            .validate()
            .map_err(|error| Error::new(Code::InvalidField, error.to_string()))?;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GateEvidence {
    Observation { observation: GateObservation },
    RunnerError { error: RunnerError },
}

/// Runner-owned identity and timing, independent of handler evidence.
#[derive(Debug, Clone, Copy)]
pub struct GateAttempt<'a> {
    pub id: &'a str,
    pub started_at: &'a str,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GateResultRecord {
    pub result_id: String,
    pub wait_id: String,
    pub attempt_id: String,
    pub started_at: String,
    pub finished_at: String,
    pub last_checked_at: String,
    /// Monotonic observation time, excluding any delay before disposition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Includes the exact accepted definition, display schema and pending reason.
    pub accepted: AcceptedWait,
    pub evidence: GateEvidence,
    /// Runner-captured independent capability evidence, never handler input.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub attestations: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disposition: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake: Option<Value>,
}

impl GateResultRecord {
    /// Use only the original observation's clocks, even after a restart.
    ///
    /// # Errors
    /// Fails if an older snapshot has no measurement and invalid timestamps.
    pub fn observation_duration_ms(&self) -> Result<u64> {
        if let Some(ms) = self.duration_ms {
            return Ok(ms);
        }
        let timestamp = |text: &str| {
            text.parse::<jiff::Timestamp>()
                .map_err(|_| Error::new(Code::Internal, "invalid gate result timestamp"))
        };
        let elapsed = timestamp(&self.finished_at)?.duration_since(timestamp(&self.started_at)?);
        u64::try_from(elapsed.as_millis())
            .map_err(|_| Error::new(Code::Internal, "invalid gate observation duration"))
    }
}

impl Ctx<'_> {
    /// Reserve an execution before releasing the transaction. An unfinished
    /// reservation is returned as interrupted, never authorized for replay.
    /// The serialized runner must establish that the previous group is gone.
    ///
    /// # Errors
    /// Rejects manual waits and propagates errors reading or recording an attempt.
    pub fn begin_gate_attempt(
        &self,
        id: &str,
        wait_id: &str,
    ) -> Result<Option<(String, String, bool)>> {
        let Some(accepted) = self.accepted_wait(id)? else {
            return Ok(None);
        };
        if accepted.wait_id != wait_id {
            return Ok(None);
        }
        if !matches!(accepted.payload, WaitPayload::Gated { .. }) {
            return Err(Error::new(
                Code::InvalidState,
                "only named gates execute attempts",
            ));
        }
        let previous: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT json_extract(payload, '$.gate_attempt.attempt_id'),
                    json_extract(payload, '$.gate_attempt.started_at')
             FROM event WHERE issue_id = ?1 AND op = 'note'
             AND json_extract(payload, '$.gate_attempt.wait_id') = ?2
             ORDER BY seq DESC LIMIT 1",
                params![id, wait_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((attempt, started)) = previous {
            let complete: bool = self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM gate_result WHERE attempt_id = ?1)",
                [&attempt],
                |row| row.get(0),
            )?;
            if !complete {
                return Ok(Some((attempt, started, false)));
            }
        }
        let attempt = format!("attempt-{}", uuid::Uuid::new_v4());
        let started = self.now.to_string();
        self.event(
            Some(id),
            "note",
            json!({
                "body": format!("Reserved named gate attempt {attempt}."),
                "gate_attempt": {"wait_id": wait_id, "attempt_id": attempt, "started_at": started}
            }),
        )?;
        Ok(Some((attempt, started, true)))
    }

    /// Current accepted wait only. Authored edits do not replace its identity;
    /// the acceptance revision remains pinned provenance, not a freshness check.
    /// Historical snapshots remain addressable by ID.
    ///
    /// # Errors
    /// Fails if the issue is unknown or its acceptance record cannot be read or decoded.
    pub fn accepted_wait(&self, id: &str) -> Result<Option<AcceptedWait>> {
        if self.issue(id)?.state != State::Waiting {
            return Ok(None);
        }
        let wait_id: Option<String> = self.conn.query_row(
            "SELECT wait_id FROM accepted_wait WHERE issue_id = ?1 ORDER BY revision DESC LIMIT 1",
            [id], |r| r.get(0),
        ).optional()?;
        wait_id.map(|id| self.wait_record(&id)).transpose()
    }

    /// Load an acceptance by its immutable wait ID, including its original claim.
    ///
    /// # Errors
    /// Fails for an unknown wait, an invalid snapshot or a database read error.
    pub fn wait_record(&self, wait_id: &str) -> Result<AcceptedWait> {
        let mut wait = self.wait_snapshot(wait_id)?;
        // Keep the accepted policy immutable. The sole late-bound field
        // comes from the launcher's binding for this exact wait and claim.
        if let Some(claim) = &mut wait.original_claim
            && claim.run_id.is_some()
            && let Some(terminal) = self
                .conn
                .query_row(
                    "SELECT json_extract(payload, '$.changes.\"claim.terminal\".to')
                 FROM event WHERE issue_id=?1 AND seq>?2 AND op='set' AND actor=?3
                 AND json_extract(payload,'$.claim')=?4 AND json_extract(payload,'$.launch_wait')=?5
                 ORDER BY seq LIMIT 1",
                    params![
                        claim.issue_id,
                        wait.revision,
                        claim.actor,
                        claim.id,
                        wait_id
                    ],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
        {
            claim.terminal = Some(terminal);
        }
        Ok(wait)
    }

    pub(crate) fn wait_snapshot(&self, wait_id: &str) -> Result<AcceptedWait> {
        let (snapshot, claim): (String, Option<i64>) = self
            .conn
            .query_row(
                "SELECT snapshot, original_claim FROM accepted_wait WHERE wait_id = ?1",
                [wait_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| Error::new(Code::NotFound, "accepted wait not found"))?;
        let mut accepted: AcceptedWait = serde_json::from_str(&snapshot)
            .map_err(|e| Error::new(Code::Internal, format!("invalid wait snapshot: {e}")))?;
        // Migrated rows retain a stable link to their declaring claim, not a
        // fabricated historical JSON snapshot. New rows already carry the snapshot.
        if accepted.original_claim.is_none()
            && let Some(claim) = claim
        {
            accepted.original_claim = self.conn.query_row(
                &format!("SELECT {CLAIM_COLS} FROM claim c LEFT JOIN actor a ON a.id = c.actor WHERE c.id = ?1"),
                [claim], row_to_claim,
            ).optional()?;
        }
        Ok(accepted)
    }

    pub(crate) fn persist_wait(
        &self,
        id: &str,
        wait_id: String,
        original_claim: Option<Claim>,
        pending_work: String,
        payload: WaitPayload,
    ) -> Result<AcceptedWait> {
        let issue = self.issue(id)?;
        let repository = issue
            .repository_id
            .as_deref()
            .map(|id| self.repository(id))
            .transpose()?;
        let run = original_claim
            .as_ref()
            .and_then(|c| c.run_id.as_deref())
            .map(|id| self.run_record(id))
            .transpose()?;
        if let WaitPayload::Gated { gate } = &payload {
            if let Some(run) = &run
                && (run.repository_id != issue.repository_id
                    || run.checkout.as_ref() != repository.as_ref().map(|repo| &repo.checkout))
            {
                return Err(Error::new(
                    Code::InvalidState,
                    "waiting run belongs to a different checkout",
                ));
            }
            if (gate.obligations.get("requirements").is_some()
                && !gate.context["repository_id"].is_null()
                || gate.obligations["receipt"]["bindings"]
                    .as_array()
                    .is_some_and(|bindings| {
                        bindings
                            .iter()
                            .any(|name| name == "repository" || name == "repository_id")
                    }))
                && repository.as_ref().is_none_or(|repo| {
                    gate.context["repository_id"] != repo.id
                        || gate.context["repository"] != repo.checkout.git_common_dir
                        || gate.context["git_identity"] != repo.checkout.git_identity
                        || gate.context["primary_worktree"] != repo.checkout.primary_root
                })
            {
                return Err(Error::new(
                    Code::InvalidState,
                    "gate requires the issue's recorded repository and checkout",
                ));
            }
        }
        let selected_plan: Option<String> =
            if let (WaitPayload::Manual, Some(run)) = (&payload, &run) {
                self.conn
                    .query_row(
                        "SELECT json_extract(payload, '$.launch_plan') FROM event
                 WHERE issue_id = ?1 AND op = 'set' AND
                   coalesce(json_extract(payload, '$.launch_plan.run_id'),
                            json_extract(payload, '$.launch_plan.identity.run_id')) = ?2
                 ORDER BY seq DESC LIMIT 1",
                        params![id, run.id],
                        |r| r.get(0),
                    )
                    .optional()?
            } else {
                None
            };
        let selected_plan: Option<Value> = selected_plan
            .map(|plan| serde_json::from_str(&plan))
            .transpose()
            .map_err(|e| Error::new(Code::Internal, e.to_string()))?;
        let obligations = match &payload {
            WaitPayload::Gated { gate } => gate.obligations.clone(),
            WaitPayload::Manual => {
                json!({"issue_type": issue.issue_type, "run": run, "selected_plan": selected_plan})
            }
        };
        let accepted = AcceptedWait {
            wait_id,
            revision: self.issue_revision(id)?,
            accepted_at: self.now.to_string(),
            pending_work,
            repository,
            original_claim,
            obligations,
            payload,
        };
        self.conn.execute(
            "INSERT INTO accepted_wait(wait_id,issue_id,revision,original_claim,snapshot) VALUES (?1,?2,?3,?4,?5)",
            params![accepted.wait_id, id, accepted.revision,
                accepted.original_claim.as_ref().map(|c| c.id), serde_json::to_string(&accepted)?],
        )?;
        Ok(accepted)
    }

    /// Append one completed observation with runner-owned time. A replaced wait
    /// records nothing. Attempts cannot be replayed under another ID.
    ///
    /// # Errors
    /// Rejects manual waits, invalid attempt IDs, timestamps or evidence, and
    /// propagates storage errors, including duplicate attempts.
    pub fn record_gate_result(
        &self,
        id: &str,
        wait_id: &str,
        attempt_id: &str,
        started_at: &str,
        evidence: GateEvidence,
    ) -> Result<Option<GateResultRecord>> {
        self.record_attested_gate_result(
            id,
            wait_id,
            GateAttempt {
                id: attempt_id,
                started_at,
                duration_ms: None,
            },
            evidence,
            Value::Null,
        )
    }

    /// Trusted runner entry point: capabilities must come from independently
    /// pinned executors, not from the presentation handler's result.
    ///
    /// # Errors
    /// Rejects manual waits, blank or reused attempt IDs, invalid or future
    /// start times and invalid evidence. Propagates snapshot and storage errors.
    pub fn record_attested_gate_result(
        &self,
        id: &str,
        wait_id: &str,
        attempt: GateAttempt<'_>,
        evidence: GateEvidence,
        attestations: Value,
    ) -> Result<Option<GateResultRecord>> {
        let Some(accepted) = self.accepted_wait(id)? else {
            return Ok(None);
        };
        if accepted.wait_id != wait_id {
            return Ok(None);
        }
        let record = self.insert_gate_result(accepted, attempt, evidence, attestations)?;
        self.stage_gate_wake(&record)?;
        Ok(Some(record))
    }

    fn insert_gate_result(
        &self,
        accepted: AcceptedWait,
        attempt: GateAttempt<'_>,
        evidence: GateEvidence,
        attestations: Value,
    ) -> Result<GateResultRecord> {
        let GateAttempt {
            id: attempt_id,
            started_at,
            duration_ms,
        } = attempt;
        let WaitPayload::Gated { gate } = &accepted.payload else {
            return Err(Error::new(
                Code::InvalidState,
                "only a gated wait can have a gate result",
            ));
        };
        if attempt_id.trim().is_empty() {
            return Err(Error::new(
                Code::InvalidField,
                "gate attempt identity is required",
            ));
        }
        let started = started_at
            .parse::<jiff::Timestamp>()
            .map_err(|_| Error::new(Code::InvalidField, "invalid attempt start time"))?;
        if started > self.now {
            return Err(Error::new(
                Code::InvalidField,
                "attempt starts after it finishes",
            ));
        }
        let evidence = match evidence {
            GateEvidence::Observation { observation } => GateEvidence::Observation {
                observation: observation
                    .validate(&gate.display)
                    .map_err(|error| Error::new(Code::InvalidField, error.to_string()))?,
            },
            GateEvidence::RunnerError { error } => GateEvidence::RunnerError {
                error: error
                    .validate()
                    .map_err(|error| Error::new(Code::InvalidField, error.to_string()))?,
            },
        };
        let record = GateResultRecord {
            result_id: format!("result-{}", uuid::Uuid::new_v4()),
            wait_id: accepted.wait_id.clone(),
            attempt_id: attempt_id.into(),
            started_at: started_at.into(),
            finished_at: self.now.to_string(),
            last_checked_at: self.now.to_string(),
            duration_ms,
            accepted,
            evidence,
            attestations,
            disposition: None,
            wake: None,
        };
        self.conn.execute(
            "INSERT INTO gate_result(result_id,wait_id,attempt_id,finished_at,snapshot) VALUES (?1,?2,?3,?4,?5)",
            params![record.result_id, record.wait_id, attempt_id, record.finished_at, serde_json::to_string(&record)?],
        )?;
        Ok(record)
    }

    /// Read a saved observation together with its latest disposition and delivery.
    ///
    /// # Errors
    /// Fails if the result is missing or its records cannot be read or decoded.
    pub fn gate_result(&self, result_id: &str) -> Result<GateResultRecord> {
        let snapshot: String = self
            .conn
            .query_row(
                "SELECT snapshot FROM gate_result WHERE result_id = ?1",
                [result_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::new(Code::NotFound, "gate result not found"))?;
        let mut record: GateResultRecord = serde_json::from_str(&snapshot)
            .map_err(|e| Error::new(Code::Internal, format!("invalid gate result: {e}")))?;
        let disposition: Option<String> = self
            .conn
            .query_row(
                "SELECT json_extract(payload, '$.gate_disposition') FROM event WHERE op = 'note'
             AND json_extract(payload, '$.gate_disposition.result_id') = ?1 ORDER BY seq DESC LIMIT 1",
                [result_id],
                |r| r.get(0),
            )
            .optional()?;
        record.disposition = disposition
            .map(|value| serde_json::from_str(&value))
            .transpose()
            .map_err(|e| Error::new(Code::Internal, e.to_string()))?;
        let wake: Option<(String, String)> = self.conn.query_row(
            "SELECT status, detail FROM wait_delivery WHERE json_extract(cause, '$.result_id') = ?1
             ORDER BY event_id DESC LIMIT 1", [result_id], |r| Ok((r.get(0)?,r.get(1)?)),
        ).optional()?;
        record.wake = wake.map(|(status, detail)| json!({"status":status,"detail":detail}));
        Ok(record)
    }

    /// Read the most recently recorded result of this exact wait.
    ///
    /// # Errors
    /// Fails if the result lookup fails or the selected result is unreadable.
    pub fn latest_gate_result(&self, wait_id: &str) -> Result<Option<GateResultRecord>> {
        let result: Option<String> = self
            .conn
            .query_row(
                "SELECT result_id FROM gate_result WHERE wait_id = ?1 ORDER BY rowid DESC LIMIT 1",
                [wait_id],
                |r| r.get(0),
            )
            .optional()?;
        result.map(|id| self.gate_result(&id)).transpose()
    }

    /// Historical evidence from the latest acceptance only. A newer manual or
    /// unobserved wait must never inherit an older gate's outcome.
    ///
    /// # Errors
    /// Propagates errors looking up the latest acceptance and loading its result.
    pub fn issue_gate_result(&self, id: &str) -> Result<Option<GateResultRecord>> {
        let wait: Option<String> = self
            .conn
            .query_row(
                "SELECT wait_id FROM accepted_wait WHERE issue_id = ?1
             ORDER BY revision DESC LIMIT 1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        wait.map(|wait| self.latest_gate_result(&wait))
            .transpose()
            .map(Option::flatten)
    }

    /// Persist delivery independently of the observed condition. A late delivery
    /// refers only to its restored claim and cannot rewrite a later observation.
    ///
    /// # Errors
    /// Rejects unknown statuses, imported claims and claims without a restoration
    /// cause. Propagates errors writing the event and delivery record.
    pub fn record_wait_delivery(
        &self,
        id: &str,
        claim: i64,
        status: &str,
        detail: &str,
    ) -> Result<i64> {
        if !matches!(status, "delivered" | "failed") {
            return Err(Error::new(
                Code::InvalidField,
                "invalid wait delivery status",
            ));
        }
        if self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM import_mapping WHERE claim_id=?1)",
            [claim],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::new(
                Code::InvalidState,
                "imported deliveries are historical",
            ));
        }
        let cause = self
            .restoration_cause(id, claim)?
            .ok_or_else(|| Error::new(Code::InvalidState, "claim has no restoration cause"))?;
        let detail = crate::ops::tail(detail, crate::ops::CHECK_OUTPUT_TAIL);
        let event = self.event(
            Some(id),
            "note",
            json!({
                "body": format!("Wait continuation delivery {status} for claim {claim}: {detail}"),
                "wait_delivery": {"claim": claim, "cause": cause, "status": status, "detail": detail},
            }),
        )?;
        self.conn.execute(
            "INSERT INTO wait_delivery(event_id,claim_id,cause,status,detail) VALUES (?1,?2,?3,?4,?5)",
            params![event, claim, serde_json::to_string(&cause)?, status, detail],
        )?;
        Ok(event)
    }
}

impl Ctx<'_> {
    pub(crate) fn record_gate_disposition(
        &self,
        id: &str,
        result_id: &str,
        disposition: &str,
        claim: Option<i64>,
        detail: &str,
    ) -> Result<()> {
        self.event(
            Some(id),
            "note",
            json!({
                "body": format!("Gate result {result_id}: {disposition}."),
                "gate_disposition": {
                    "result_id": result_id, "disposition": disposition, "claim": claim,
                    "detail": crate::ops::tail(detail, crate::ops::CHECK_OUTPUT_TAIL),
                }
            }),
        )?;
        Ok(())
    }
}
