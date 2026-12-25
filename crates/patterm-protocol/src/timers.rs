//! Timers that call an agent back: after a delay, when watched processes go
//! idle or report, or when a process prints some text.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerKind {
    Delay,
    IdleAny,
    IdleAll,
    ReportAny,
    ReportAll,
    /// Waits for literal text in a process's output.
    Output,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerStatus {
    Pending,
    Paused,
}

/// A pending or paused timer. `ownerProcessId` is the process it calls back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Timer {
    pub id: String,
    pub kind: TimerKind,
    pub status: TimerStatus,
    pub owner_process_id: Option<String>,
    pub watched: Vec<String>,
    /// Output timers: the literal text they wait for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    pub body: String,
    pub label: Option<String>,
    pub fires_at_unix_ms: Option<i64>,
    pub paused_remaining_ms: Option<i64>,
    pub created_at_unix_ms: i64,
}

/// `POST /api/timers`: a delay timer that sends `body`, or a default
/// reminder, to `owner_process_id`.
#[derive(Clone, Debug, Deserialize)]
pub struct SetTimer {
    pub seconds: f64,
    pub owner_process_id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
}
