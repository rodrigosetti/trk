//! Structured wake delivery diagnostics, independent of condition exit status.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WakeStatus {
    NotRequested,
    Delivered,
    Queued,
    MissingTerminal,
    UnknownHost,
    NonlocalHost,
    GoneTerminal,
    LauncherUnavailable,
    SendUnavailable,
    LivenessUnknown,
    WakeCapExhausted,
    DeliveryFailed,
    Stale,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WakeDisposition {
    pub status: WakeStatus,
    pub detail: String,
    pub next_action: Option<String>,
}
