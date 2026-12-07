//! Snoozing agents and projects: the owner's choice about their own
//! attention. An agent sleeps until its next message; a project until a
//! time, holding its notifications meanwhile.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// `POST /api/processes/{id}/snooze`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "snooze.ts")]
pub struct SnoozeAgent {
    /// Shown on the agent when it wakes, until dismissed.
    #[serde(default)]
    #[ts(optional)]
    pub reminder: Option<String>,
}

/// An agent's snooze as the workbench shows it: `snoozed_at` while it sleeps
/// until its next message, and a reminder that outlives the snooze until
/// the owner dismisses it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "snooze.ts")]
pub struct AgentSnooze {
    pub snoozed_at: Option<String>,
    pub reminder: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "snooze.ts")]
pub struct AgentSnoozed {
    pub snoozed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "snooze.ts")]
pub struct ReminderDismissed {
    /// False when the agent still sleeps or had no reminder.
    pub dismissed: bool,
}

/// `PUT /api/projects/{id}/snooze`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "snooze.ts")]
pub struct SnoozeProject {
    /// When it wakes: an ISO date-time with an offset, in the future.
    pub until: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "snooze.ts")]
pub struct ProjectSnoozed {
    pub snoozed_until: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "snooze.ts")]
pub struct ProjectWoke {
    /// False when it wasn't snoozed.
    pub woke: bool,
    /// Notifications held while it slept and meant for the owner.
    #[ts(type = "number")]
    pub held: u64,
}
