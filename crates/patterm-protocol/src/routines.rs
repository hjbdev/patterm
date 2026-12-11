//! Routines: agents Patterm starts on chosen weekdays at a local time, or
//! once at a set instant, and the runs they leave.

use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

/// The agent CLIs a routine can start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(description = "")
)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "routines.ts")]
pub enum RoutineHarness {
    Claude,
    Codex,
    Opencode,
    Agy,
}

impl RoutineHarness {
    pub const ALL: [Self; 4] = [Self::Claude, Self::Codex, Self::Opencode, Self::Agy];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Opencode => "opencode",
            Self::Agy => "agy",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|harness| harness.as_str() == name)
    }
}

/// Where a run's report goes: a notification, the assistant or a bot to
/// filter for the user, or nowhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(description = "")
)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "routines.ts")]
pub enum RoutineDelivery {
    #[default]
    Notification,
    Assistant,
    Bot,
    None,
}

impl RoutineDelivery {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Notification => "notification",
            Self::Assistant => "assistant",
            Self::Bot => "bot",
            Self::None => "none",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        [Self::Notification, Self::Assistant, Self::Bot, Self::None]
            .into_iter()
            .find(|delivery| delivery.as_str() == name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "routines.ts")]
pub enum RoutineRunStatus {
    Running,
    Reported,
    Failed,
    Skipped,
}

impl RoutineRunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Reported => "reported",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        [Self::Running, Self::Reported, Self::Failed, Self::Skipped]
            .into_iter()
            .find(|status| status.as_str() == name)
    }
}

/// The status a run's agent gave `report_to_parent`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(description = "")
)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "routines.ts")]
pub enum RoutineReportStatus {
    #[default]
    Completed,
    Blocked,
    Failed,
    NoFindings,
}

impl RoutineReportStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Blocked => "blocked",
            Self::Failed => "failed",
            Self::NoFindings => "no_findings",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        [
            Self::Completed,
            Self::Blocked,
            Self::Failed,
            Self::NoFindings,
        ]
        .into_iter()
        .find(|status| status.as_str() == name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "routines.ts")]
pub enum RoutineCreatorType {
    User,
    Agent,
}

/// Who made a routine. An agent's name and ID are its session's, or for an
/// agent on a paired host, its name there and its `host:session` address.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "routines.ts")]
pub struct RoutineCreator {
    #[serde(rename = "type")]
    pub kind: RoutineCreatorType,
    pub id: Option<String>,
    pub name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "routines.ts")]
pub struct RoutineRecord {
    pub routine_id: String,
    pub name: String,
    pub enabled: bool,
    /// Null for a workspace routine, which reads across every project.
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    /// 0 is Sunday.
    #[ts(type = "number[]")]
    pub days: Vec<i64>,
    /// Local `HH:MM`; a one-off's is its `run_at` in `timezone`.
    pub time: String,
    pub timezone: String,
    pub prompt: String,
    pub harness: String,
    /// A preset, or a model with its own reasoning and speed, as
    /// `spawn_agent` accepts.
    pub preset: Option<String>,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub service_tier: Option<String>,
    pub delivery: RoutineDelivery,
    pub delivery_bot_id: Option<String>,
    /// Set for a one-off: it runs once at this instant, then turns itself
    /// off.
    pub run_at: Option<String>,
    pub worktree_id: Option<String>,
    pub created_by: RoutineCreator,
    pub next_run_at: Option<String>,
    pub last_run: Option<RoutineRunRecord>,
    /// The newest run still waiting on a permission prompt, which a later
    /// skipped run must not hide.
    pub waiting_run: Option<RoutineRunRecord>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "routines.ts")]
pub struct RoutineRunRecord {
    pub run_id: String,
    pub routine_id: String,
    pub scheduled_for: String,
    pub started_at: Option<String>,
    pub reported_at: Option<String>,
    pub finished_at: Option<String>,
    pub status: RoutineRunStatus,
    pub report_status: Option<RoutineReportStatus>,
    /// A running run whose agent is waiting on a permission prompt or a
    /// question.
    pub needs_you: bool,
    pub excerpt: Option<String>,
    /// The full `report_to_parent` title and body.
    pub report: Option<String>,
    /// Whether the run's agent still runs, so the user can reply to it.
    pub live: bool,
    pub session_id: Option<String>,
    pub process_id: Option<String>,
    pub project_id: Option<String>,
}

/// `POST /api/routines` and `PUT /api/routines/{id}`: the fields to set.
/// A new routine needs a name; the rest default as `routine_create`'s do.
/// An edit leaves out what it keeps, and null clears a nullable field.
#[derive(Clone, Debug, Default, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "routines.ts")]
pub struct RoutineChanges {
    #[serde(default)]
    #[ts(optional)]
    pub name: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub enabled: Option<bool>,
    #[serde(default, with = "present")]
    #[ts(optional, type = "string | null")]
    pub project_id: Option<Option<String>>,
    #[serde(default)]
    #[ts(optional, type = "number[]")]
    pub days: Option<Vec<i64>>,
    #[serde(default)]
    #[ts(optional)]
    pub time: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub timezone: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub prompt: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub harness: Option<RoutineHarness>,
    #[serde(default, with = "present")]
    #[ts(optional, type = "string | null")]
    pub preset: Option<Option<String>>,
    #[serde(default, with = "present")]
    #[ts(optional, type = "string | null")]
    pub model: Option<Option<String>>,
    #[serde(default, with = "present")]
    #[ts(optional, type = "string | null")]
    pub reasoning: Option<Option<String>>,
    #[serde(default, with = "present")]
    #[ts(optional, type = "string | null")]
    pub service_tier: Option<Option<String>>,
    #[serde(default)]
    #[ts(optional)]
    pub delivery: Option<RoutineDelivery>,
    #[serde(default, with = "present")]
    #[ts(optional, type = "string | null")]
    pub delivery_bot_id: Option<Option<String>>,
    /// An ISO time with an offset.
    #[serde(default, with = "present")]
    #[ts(optional, type = "string | null")]
    pub run_at: Option<Option<String>>,
    #[serde(default, with = "present")]
    #[ts(optional, type = "string | null")]
    pub worktree_id: Option<Option<String>>,
}

/// A field that is present, even as null.
mod present {
    use super::{Deserialize, Deserializer};

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Option<String>>, D::Error> {
        Option::<String>::deserialize(deserializer).map(Some)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "routines.ts")]
pub struct RoutineList {
    pub routines: Vec<RoutineRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "routines.ts")]
pub struct RoutineRuns {
    pub runs: Vec<RoutineRunRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "routines.ts")]
pub struct RoutineDeleted {
    pub ok: bool,
}

/// `GET /api/routines/{id}/runs`: newest first.
#[derive(Clone, Debug, Default, Deserialize, TS)]
#[ts(export_to = "routines.ts")]
pub struct RoutineRunsQuery {
    #[serde(default)]
    #[ts(optional, type = "number")]
    pub limit: Option<i64>,
}

/// `GET /api/routine-runs`: runs that did work, newest first, across
/// routines or for one. Skipped runs are left out.
#[derive(Clone, Debug, Default, Deserialize, TS)]
#[ts(export_to = "routines.ts")]
pub struct RoutineLogQuery {
    #[serde(default)]
    #[ts(optional)]
    pub routine_id: Option<String>,
    #[serde(default)]
    #[ts(optional, type = "number")]
    pub limit: Option<i64>,
    #[serde(default)]
    #[ts(optional, type = "number")]
    pub offset: Option<i64>,
}
