//! Best-effort lifecycle reports from the original Rex supervisor's own PTY.
//! Harnesses own activity/input records; we never clear or replace their records.

use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

use trk_core::gate::GateOutcome;
use trk_core::model::State;
use trk_core::waits::{GateEvidence, WaitPayload};
use trk_core::{Ctx, Result, Store};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Clear,
    Question,
    Done,
    Error,
}

impl Status {
    fn fields(self) -> &'static str {
        match self {
            Self::Clear => "state=clear",
            Self::Question => "state=blocked:kind=question",
            Self::Done => "state=done",
            Self::Error => "state=error",
        }
    }
}

fn observe(c: &Ctx<'_>, run_id: &str, stopped: Option<bool>) -> Result<Status> {
    let run = c.run_record(run_id)?;
    let Some(claim) = c.latest_claim(&run.issue_id)?.filter(|claim| {
        claim.run_id.as_deref() == Some(run_id)
            && claim.actor == run.actor
            && claim.authority_generation == Some(run.authority_generation)
    }) else {
        return Ok(Status::Clear);
    };
    // Completion belongs to this attempt, never to a replacement's issue state
    // or a harness exit code. Core records `done` only after confirmed closure.
    if run.outcome.as_deref() == Some("done") {
        return Ok(Status::Done);
    }
    if run.outcome.as_deref() == Some("abandoned") {
        return Ok(Status::Clear);
    }
    if stopped == Some(true) {
        return Ok(Status::Error);
    }
    let issue = c.issue(&run.issue_id)?;
    if issue.state == State::Claimed && claim.released_at.is_none() {
        // A claim is authority, not activity. A repaired gate must not leave an
        // error masking the harness's subsequent native working/idle reports.
        return Ok(Status::Clear);
    }
    if issue.state == State::Waiting {
        return Ok(match c.accepted_wait(&run.issue_id)? {
            Some(wait)
                if stopped.is_none()
                    && matches!(wait.payload, WaitPayload::Manual)
                    && wait.original_claim.as_ref().is_some_and(|original| {
                        original.id == claim.id && original.run_id.as_deref() == Some(run_id)
                    }) =>
            {
                Status::Question
            }
            _ => Status::Clear,
        });
    }
    if run.ended_at.is_some()
        && let Some(result) = c.issue_gate_result(&run.issue_id)?
        && result
            .accepted
            .original_claim
            .as_ref()
            .is_some_and(|original| original.run_id.as_deref() == Some(run_id))
        && matches!(
            result.evidence,
            GateEvidence::RunnerError { .. }
                | GateEvidence::Observation {
                    observation: trk_core::gate::GateObservation {
                        outcome: GateOutcome::NeedsAttention,
                        ..
                    }
                }
        )
    {
        return Ok(Status::Error);
    }
    Ok(Status::Clear)
}

pub(super) struct Presentation {
    run_id: String,
    record_id: String,
    previous: Option<Status>,
    next: Instant,
    enabled: bool,
}

impl Presentation {
    pub(super) fn new(run: Option<&trk_core::rex::RexRun>) -> Option<Self> {
        let run = run?;
        let id = uuid::Uuid::parse_str(&run.run_id).ok()?;
        Some(Self {
            run_id: run.run_id.clone(),
            record_id: format!("trk/{}", id.simple()),
            previous: None,
            next: Instant::now(),
            enabled: std::io::stderr().is_terminal(),
        })
    }

    pub(super) fn refresh(&mut self, store: &Store, stopped: Option<bool>) {
        if !self.enabled || (stopped.is_none() && Instant::now() < self.next) {
            return;
        }
        self.next = Instant::now() + Duration::from_millis(250);
        // Unavailable metadata is not a lifecycle failure or evidence of work.
        let status = store
            .read(None, |c| observe(c, &self.run_id, stopped))
            .unwrap_or(Status::Clear);
        if self.previous == Some(status) {
            return;
        }
        let report = format!(
            "\x1b]7501;{}:id={}:app=trk\x1b\\",
            status.fields(),
            self.record_id
        );
        // One bounded write, on the already bound PTY, never terminal input/RPC.
        // Unsupported OSCs and output errors cannot affect supervision.
        if std::io::stderr().write_all(report.as_bytes()).is_ok() {
            self.previous = Some(status);
        } else {
            self.enabled = false;
        }
    }
}

#[cfg(test)]
mod tests;
