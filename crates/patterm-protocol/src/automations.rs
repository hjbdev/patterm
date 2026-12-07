//! Scheduled automations: zero-token Psychoscript checks and prompt schedules
//! targeting bots, live sessions, or fresh agent runs.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::routines::{
    RoutineCreator, RoutineDelivery, RoutineHarness, RoutineReportStatus, RoutineRunStatus,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export_to = "automations.ts")]
pub enum AutomationTrigger {
    At {
        at: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        tz: Option<String>,
    },
    Every {
        every: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        tz: Option<String>,
    },
    Cron {
        cron: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        tz: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export_to = "automations.ts")]
pub enum AutomationAction {
    Code {
        code: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "unknown")]
        args: Option<Value>,
    },
    Prompt {
        prompt: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export_to = "automations.ts")]
pub enum AutomationTarget {
    WakeBot {
        bot_id: String,
    },
    WakeSession {
        process_id: String,
    },
    SpawnAgent {
        harness: RoutineHarness,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        preset: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        reasoning: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        service_tier: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        worktree_id: Option<String>,
        #[serde(default)]
        delivery: RoutineDelivery,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        delivery_bot_id: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "automations.ts")]
pub enum AutomationStatus {
    Active,
    Paused,
    Done,
}

impl AutomationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Done => "done",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(Self::Active),
            "paused" => Some(Self::Paused),
            "done" => Some(Self::Done),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "automations.ts")]
pub enum AutomationOutcome {
    Quiet,
    Fired,
    Skipped,
    Failed,
}

impl AutomationOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Quiet => "quiet",
            Self::Fired => "fired",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "quiet" => Some(Self::Quiet),
            "fired" => Some(Self::Fired),
            "skipped" => Some(Self::Skipped),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "automations.ts")]
pub struct AutomationRecord {
    pub id: String,
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub name: String,
    pub status: AutomationStatus,
    pub trigger: AutomationTrigger,
    pub timezone: String,
    pub expires_at: Option<String>,
    pub action: AutomationAction,
    pub target: AutomationTarget,
    pub script_hash: Option<String>,
    pub approved_capabilities: Vec<String>,
    #[ts(type = "unknown")]
    pub state: Option<Value>,
    #[ts(type = "number")]
    pub run_count: i64,
    #[ts(type = "number")]
    pub consecutive_failures: i64,
    pub next_run_at: Option<String>,
    pub last_run_at: Option<String>,
    pub last_outcome: Option<AutomationOutcome>,
    pub last_output: Option<String>,
    pub created_by: RoutineCreator,
    pub last_run: Option<AutomationRunRecord>,
    pub waiting_run: Option<AutomationRunRecord>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "automations.ts")]
pub struct AutomationRunRecord {
    pub id: String,
    pub automation_id: String,
    pub scheduled_for: String,
    pub started_at: Option<String>,
    pub reported_at: Option<String>,
    pub finished_at: Option<String>,
    #[ts(type = "number | null")]
    pub duration_ms: Option<i64>,
    pub status: RoutineRunStatus,
    pub outcome: Option<AutomationOutcome>,
    pub output: Option<String>,
    pub state_changed: bool,
    pub report_status: Option<RoutineReportStatus>,
    pub needs_you: bool,
    pub excerpt: Option<String>,
    pub report: Option<String>,
    pub live: bool,
    pub session_id: Option<String>,
    pub process_id: Option<String>,
    pub project_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "automations.ts")]
pub struct AutomationCreate {
    pub name: String,
    #[serde(default)]
    #[ts(optional)]
    pub project_id: Option<String>,
    pub trigger: AutomationTrigger,
    #[serde(default)]
    #[ts(optional)]
    pub timezone: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub expires: Option<String>,
    pub action: AutomationAction,
    #[serde(default)]
    #[ts(optional)]
    pub target: Option<AutomationTarget>,
    #[serde(default)]
    #[ts(optional)]
    pub enabled: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "automations.ts")]
pub struct AutomationUpdate {
    #[serde(default)]
    #[ts(optional)]
    pub name: Option<String>,
    #[serde(default, with = "present")]
    #[ts(optional, type = "string | null")]
    pub project_id: Option<Option<String>>,
    #[serde(default)]
    #[ts(optional)]
    pub status: Option<AutomationStatus>,
    #[serde(default)]
    #[ts(optional)]
    pub trigger: Option<AutomationTrigger>,
    #[serde(default)]
    #[ts(optional)]
    pub timezone: Option<String>,
    #[serde(default, with = "present")]
    #[ts(optional, type = "string | null")]
    pub expires: Option<Option<String>>,
    #[serde(default)]
    #[ts(optional)]
    pub action: Option<AutomationAction>,
    #[serde(default)]
    #[ts(optional)]
    pub target: Option<AutomationTarget>,
}

mod present {
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Option<String>>, D::Error> {
        Option::<String>::deserialize(deserializer).map(Some)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "automations.ts")]
pub struct AutomationList {
    pub automations: Vec<AutomationRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "automations.ts")]
pub struct AutomationRuns {
    pub runs: Vec<AutomationRunRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "automations.ts")]
pub struct AutomationDeleted {
    pub ok: bool,
}

#[derive(Clone, Debug, Default, Deserialize, TS)]
#[ts(export_to = "automations.ts")]
pub struct AutomationRunsQuery {
    #[serde(default)]
    #[ts(optional, type = "number")]
    pub limit: Option<i64>,
}

#[derive(Clone, Debug, Default, Deserialize, TS)]
#[ts(export_to = "automations.ts")]
pub struct AutomationLogQuery {
    #[serde(default)]
    #[ts(optional)]
    pub automation_id: Option<String>,
    #[serde(default)]
    #[ts(optional, type = "number")]
    pub limit: Option<i64>,
    #[serde(default)]
    #[ts(optional, type = "number")]
    pub offset: Option<i64>,
}
