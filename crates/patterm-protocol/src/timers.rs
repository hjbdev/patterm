//! Timers that call an agent back: after a delay, when watched processes go
//! idle or report, or when a process prints some text.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "timers.ts")]
pub enum TimerKind {
    Delay,
    IdleAny,
    IdleAll,
    ReportAny,
    ReportAll,
    /// Waits for literal text in a process's output.
    Output,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "timers.ts")]
pub enum TimerStatus {
    Pending,
    Paused,
}

/// A pending or paused timer. `ownerProcessId` is the process it calls back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "timers.ts")]
pub struct Timer {
    pub id: String,
    pub kind: TimerKind,
    pub status: TimerStatus,
    pub owner_process_id: Option<String>,
    pub watched: Vec<String>,
    /// Output timers: the literal text they wait for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pattern: Option<String>,
    pub body: String,
    pub label: Option<String>,
    #[ts(type = "number | null")]
    pub fires_at_unix_ms: Option<i64>,
    #[ts(type = "number | null")]
    pub paused_remaining_ms: Option<i64>,
    #[ts(type = "number")]
    pub created_at_unix_ms: i64,
}

/// `POST /api/timers`: a delay timer that sends `body`, or a default
/// reminder, to `owner_process_id`.
#[derive(Clone, Debug, Deserialize, TS)]
#[ts(export_to = "timers.ts")]
pub struct SetTimer {
    pub seconds: f64,
    pub owner_process_id: String,
    #[serde(default)]
    #[ts(optional)]
    pub label: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub body: Option<String>,
}
