//! Scheduled automations: zero-token Psychoscript checks and prompt schedules
//! targeting bots, live sessions, or fresh agent runs.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::routines::{
    RoutineCreator, RoutineDelivery, RoutineHarness, RoutineReportStatus, RoutineRunStatus,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AutomationTrigger {
    At {
        at: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tz: Option<String>,
    },
    Every {
        every: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tz: Option<String>,
    },
    Cron {
        cron: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tz: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AutomationAction {
    Code {
        code: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        args: Option<Value>,
    },
    Prompt {
        prompt: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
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
        preset: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        service_tier: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree_id: Option<String>,
        #[serde(default)]
        delivery: RoutineDelivery,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery_bot_id: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
    pub state: Option<Value>,
    pub run_count: i64,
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationRunRecord {
    pub id: String,
    pub automation_id: String,
    pub scheduled_for: String,
    pub started_at: Option<String>,
    pub reported_at: Option<String>,
    pub finished_at: Option<String>,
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

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationCreate {
    pub name: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub trigger: AutomationTrigger,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default)]
    pub expires: Option<String>,
    pub action: AutomationAction,
    #[serde(default)]
    pub target: Option<AutomationTarget>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationUpdate {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, with = "present")]
    pub project_id: Option<Option<String>>,
    #[serde(default)]
    pub status: Option<AutomationStatus>,
    #[serde(default)]
    pub trigger: Option<AutomationTrigger>,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default, with = "present")]
    pub expires: Option<Option<String>>,
    #[serde(default)]
    pub action: Option<AutomationAction>,
    #[serde(default)]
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AutomationList {
    pub automations: Vec<AutomationRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AutomationRuns {
    pub runs: Vec<AutomationRunRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AutomationDeleted {
    pub ok: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct AutomationRunsQuery {
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct AutomationLogQuery {
    #[serde(default)]
    pub automation_id: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub offset: Option<i64>,
}
