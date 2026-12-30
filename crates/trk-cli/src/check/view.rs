//! Check output and restart handoff share this serialized shape.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use trk_core::model::State;
use trk_core::ops::CheckResult;
use trk_core::wake::WakeDisposition;

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CheckView {
    pub issue: String,
    pub title: String,
    #[serde(flatten)]
    pub outcome: CheckOutcome,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub(crate) enum CheckOutcome {
    Passed(CheckExecution),
    PassWoken(CheckExecution),
    PassReplaced(CheckExecution),
    Replaced(CheckExecution),
    ReplacementFailed(CheckExecution),
    PassReopened(CheckExecution),
    Retry(CheckExecution),
    Deferred(CheckExecution),
    Failed(CheckExecution),
    Woken(CheckExecution),
    Skipped(CheckExecution),
    WouldRun(CheckPreview),
}

impl CheckOutcome {
    pub(crate) fn recorded(result: CheckResult, execution: CheckExecution) -> Self {
        match result {
            CheckResult::Passed => Self::Passed(execution),
            CheckResult::PassWoken { .. } => Self::PassWoken(execution),
            CheckResult::PassReplaced => Self::PassReplaced(execution),
            CheckResult::Replaced => Self::Replaced(execution),
            CheckResult::ReplacementFailed => Self::ReplacementFailed(execution),
            CheckResult::PassReopened => Self::PassReopened(execution),
            CheckResult::Retry => Self::Retry(execution),
            CheckResult::Deferred => Self::Deferred(execution),
            CheckResult::Failed => Self::Failed(execution),
            CheckResult::Woken { .. } => Self::Woken(execution),
            CheckResult::Skipped => Self::Skipped(execution),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CheckExecution {
    pub exit: Option<i32>,
    pub timed_out: bool,
    pub duration_ms: u64,
    pub state: State,
    #[serde(rename = "next_run_at")]
    pub next_check_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake: Option<WakeDisposition>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CheckPreview {
    pub gate: String,
    pub locks: std::collections::BTreeSet<String>,
    pub locks_defaulted: bool,
    pub pool: Option<String>,
    pub pool_capacity: Option<usize>,
    pub concurrency: usize,
    pub reason: Option<String>,
    pub cwd: Option<PathBuf>,
    pub problem: Option<String>,
}
