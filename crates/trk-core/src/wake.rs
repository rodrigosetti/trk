//! Structured wake delivery diagnostics, independent of condition exit status.

use serde::{Deserialize, Serialize};

pub const QUEUE_WAKE_ACTOR: &str = "agent:trk:queue";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WakeStatus {
    NotRequested,
    Delivered,
    Queued,
    Deferred,
    MissingTerminal,
    UnknownHost,
    NonlocalHost,
    GoneTerminal,
    LauncherUnavailable,
    SendUnavailable,
    LivenessUnknown,
    WakeCapExhausted,
    DeliveryFailed,
    ReplacementStarted,
    ReplacementFailed,
    Stale,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WakeDisposition {
    pub status: WakeStatus,
    pub detail: String,
    pub next_action: Option<String>,
}
