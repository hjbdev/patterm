//! Integrated agent conversations: the rows, pending requests, usage, tasks
//! and controls a harness host projects from its native agent, and the
//! revisioned events that keep a snapshot of them current.
//!
//! These keep the TypeScript shapes the client already renders
//! (`IntegratedConversationMessage`, `IntegratedPermission` and the rest), so
//! a field is omitted rather than null when the harness has no value.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "conversation.ts")]
pub enum Role {
    User,
    Assistant,
}

/// A notice is harness state rather than conversation: a retry, a
/// compaction, a warning or a turn error.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "conversation.ts")]
pub enum MessageKind {
    Text,
    Tool,
    Reasoning,
    Notice,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "conversation.ts")]
pub enum NoticeLevel {
    #[default]
    Info,
    Warning,
    Error,
}

/// One transcript row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct Message {
    pub id: String,
    /// Correlates a native user row with the prompt a client submitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client_message_id: Option<String>,
    pub role: Role,
    pub kind: MessageKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub level: Option<NoticeLevel>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tool: Option<Tool>,
    /// Native user content that isn't text: images, mentions, skills.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, type = "Array<Record<string, unknown>>")]
    pub attachments: Vec<Map<String, Value>>,
    /// The tool row whose subagent produced this row; the client nests it
    /// there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub parent_id: Option<String>,
    /// When the row began and finished, as ISO times: the native time where
    /// the harness has one, otherwise the host's first sight of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub completed_at: Option<String>,
}

impl Message {
    pub fn new(
        id: impl Into<String>,
        role: Role,
        kind: MessageKind,
        text: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            client_message_id: None,
            role,
            kind,
            level: None,
            text: text.into(),
            title: None,
            tool: None,
            attachments: Vec::new(),
            parent_id: None,
            created_at: None,
            completed_at: None,
        }
    }

    /// A notice row at `level`.
    pub fn notice(id: impl Into<String>, level: NoticeLevel, text: impl Into<String>) -> Self {
        Self {
            level: Some(level),
            ..Self::new(id, Role::Assistant, MessageKind::Notice, text)
        }
    }
}

/// A tool call. `input`, `state` and `result` are the harness's own values;
/// the client classifies them into tool families.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct Tool {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "unknown")]
    pub input: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "unknown")]
    pub state: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "unknown")]
    pub result: Option<Value>,
    /// The MCP server and tool, when the host knows the configured servers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub server: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tool: Option<String>,
    /// Images the tool returned, stored and shown by hash.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<ImageRef>>")]
    pub images: Vec<ImageRef>,
}

impl Tool {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            input: None,
            state: None,
            result: None,
            server: None,
            tool: None,
            images: Vec::new(),
        }
    }
}

/// A stored transcript image, so base64 never travels in rows or events.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", tag = "type", rename = "image")]
#[ts(export_to = "conversation.ts")]
pub struct ImageRef {
    pub sha256: String,
    pub mime: String,
    #[ts(as = "f64")]
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub height: Option<u32>,
}

/// What the agent is doing, as streamed to clients.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "conversation.ts")]
pub enum DeliveryStatus {
    Working,
    Idle,
    Error,
    Permission,
    Question,
    Unknown,
}

/// Session telemetry. Each harness reports a different subset; a missing
/// value is unknown, not zero.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct Usage {
    /// Tokens in the model's context for the latest request, and its window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<f64>")]
    pub context_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<f64>")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<f64>")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<f64>")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<UsageLimit>>")]
    pub limits: Vec<UsageLimit>,
    /// When the main agent last sent a model request: prompt caches expire
    /// after a quiet period.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_model_activity_at: Option<String>,
}

/// An account quota window, such as Claude's five-hour limit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct UsageLimit {
    pub label: String,
    pub used_percent: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub resets_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub observed_at: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "conversation.ts")]
pub enum TaskStatus {
    Pending,
    Running,
    Paused,
    Completed,
    Failed,
    Stopped,
}

/// A harness-owned child. Its task ID is scoped to the owning agent, never a process ID.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct NativeAgent {
    /// The immediate native parent, absent for direct children of the managed session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub parent_native_id: Option<String>,
    /// Native delegation rows in the parent transcript, independent of the visible window.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<String>>")]
    pub tool_ids: Vec<String>,
    /// The owner can read this child's output through the task output route.
    pub readable: bool,
}

/// Work beside or after a turn: background shells, workflows, monitors and
/// subagents.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct Task {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub native_agent: Option<NativeAgent>,
    pub id: String,
    pub label: String,
    /// The harness's classification, such as `local_bash` or `subagent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub kind: Option<String>,
    pub status: TaskStatus,
    /// Latest progress or the final summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub stoppable: bool,
    /// Stopping it also stops the agent's other background tasks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub stops_all: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "conversation.ts")]
pub enum QueueDelivery {
    /// Accepted, waiting for the turn to end.
    Queue,
    /// Joins the running turn at its next step.
    Steer,
    /// Patterm's: the agent couldn't take it during this kind of turn.
    Held,
    Unconfirmed,
    /// Accepted but left the native queue without reaching the transcript.
    Undelivered,
}

/// A prompt the harness accepted and hasn't started.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct QueuedMessage {
    pub id: String,
    pub text: String,
    pub delivery: QueueDelivery,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
    /// Why the last attempt to send it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub created_at: Option<String>,
    /// References and attachments it carried.
    #[serde(default, skip_serializing_if = "is_zero")]
    #[ts(optional, as = "Option<u32>")]
    pub files: u32,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// A request to use a tool.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct Permission {
    pub id: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tool_kind: Option<String>,
    pub resources: Vec<String>,
    /// Set only when the harness says whether one-time approval exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub once: Option<bool>,
    /// False when the harness can't keep a rule for this request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub always: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub always_label: Option<String>,
    /// Native labels where the choices mean something else, such as plan
    /// approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub once_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reject_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub patch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub plan: Option<String>,
    /// The deny reply carries feedback for the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub feedback: Option<bool>,
    /// Why Patterm Auto mode escalated this permission to the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auto_reason: Option<String>,
}

/// One permission Patterm Auto mode approved automatically in this session,
/// shown in a subtle collapsible summary without spamming the transcript.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct AutoApprovedEntry {
    pub request_id: String,
    pub action: String,
    pub reason: String,
    pub at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct Question {
    /// Stable identity for answer state; the harness supplies it.
    pub key: String,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub header: Option<String>,
    pub options: Vec<QuestionOption>,
    pub multiple: bool,
    pub custom: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub optional: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct QuestionRequest {
    pub id: String,
    pub questions: Vec<Question>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct FormOption {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "conversation.ts")]
pub enum FormConditionOp {
    Eq,
    Neq,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct FormCondition {
    pub key: String,
    pub op: FormConditionOp,
    #[ts(type = "string | number | boolean")]
    pub value: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "conversation.ts")]
pub enum FormFieldType {
    String,
    Number,
    Integer,
    Boolean,
    Multiselect,
    External,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct FormField {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: FormFieldType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
    pub required: bool,
    pub options: Vec<FormOption>,
    pub custom: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub minimum: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub maximum: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub min_items: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_items: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "unknown")]
    pub default_value: Option<Value>,
    pub when: Vec<FormCondition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
}

/// An elicitation form, such as an MCP server's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct FormRequest {
    pub id: String,
    pub title: String,
    /// Who asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub declinable: Option<bool>,
    pub fields: Vec<FormField>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "conversation.ts")]
pub enum GoalStatus {
    Active,
    Paused,
    Blocked,
    Limited,
    Complete,
    Failed,
}

/// A native goal: an objective the agent keeps working toward across turns.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct Goal {
    pub objective: String,
    pub status: GoalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rounds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_rounds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<f64>")]
    pub tokens_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<f64>")]
    pub token_budget: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<f64>")]
    pub time_used_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub updated_at: Option<String>,
}

/// What a harness lets the user do with a goal besides set and clear it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct GoalSupport {
    pub can_pause: bool,
    pub can_resume: bool,
    pub can_edit: bool,
    pub can_budget: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct ControlOption {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
}

/// A composer selector, such as the model or the reasoning effort.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct ControlSelector {
    pub id: String,
    pub label: String,
    pub value: String,
    pub options: Vec<ControlOption>,
}

/// A native slash command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct NativeCommand {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct Controls {
    pub selectors: Vec<ControlSelector>,
    pub commands: Vec<NativeCommand>,
    /// Matches the snapshot's `controlsRevision` while the controls are
    /// unchanged, where the harness has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revision: Option<String>,
    /// Present for harnesses with native goals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub goals: Option<GoalSupport>,
}

/// Everything a harness host shows of one session. `revision` is the last
/// event it includes: a subscriber applies only events after it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct Snapshot {
    #[ts(as = "f64")]
    pub revision: u64,
    pub status: DeliveryStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub status_detail: Option<String>,
    /// The live window, oldest first.
    pub messages: Vec<Message>,
    /// Reads the page before `messages`; none at the start of the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub history_cursor: Option<String>,
    pub permissions: Vec<Permission>,
    pub questions: Vec<QuestionRequest>,
    pub forms: Vec<FormRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub usage: Option<Usage>,
    pub tasks: Vec<Task>,
    pub queue: Vec<QueuedMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub goal: Option<Goal>,
    pub controls: Controls,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_turn_boundary_at: Option<String>,
    /// MCP servers the harness couldn't start, as `Change::McpFailed`
    /// reported them, so a subscriber that missed those events still hears
    /// of them. Codex reports these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<McpFailure>>")]
    pub mcp_failures: Vec<McpFailure>,
    /// The runtime cannot read its own older history; an imported archive
    /// may carry those turns instead. Absent from older hosts.
    #[serde(
        rename = "history_unavailable",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional)]
    pub history_unavailable: Option<bool>,
    /// True while Patterm Auto mode is actively managing this session's
    /// permissions (forced ask mode + central approver).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auto_managed: Option<bool>,
    /// True while Patterm Auto mode is reviewing a pending permission request
    /// (withheld from actionable `permissions` to prevent UI flicker).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auto_reviewing: Option<bool>,
    /// Recent permissions approved automatically by Patterm Auto mode in this
    /// session, for a subtle collapsible summary.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<AutoApprovedEntry>>")]
    pub auto_approved: Vec<AutoApprovedEntry>,
}

/// An MCP server the harness couldn't start, named as the harness knows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "conversation.ts")]
pub struct McpFailure {
    pub server: String,
    pub error: String,
}

/// A page of rows before a cursor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct OlderPage {
    pub messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cursor: Option<String>,
    /// Imported rows before the live window, in the renderer's history shape.
    #[serde(
        rename = "archived_messages",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    #[ts(optional, type = "Array<Record<string, unknown>>")]
    pub archived_messages: Vec<Value>,
}

/// What the task drawer reads for one background task. `version` lets a
/// poll skip output it already has: `since` that matches answers
/// `unchanged`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "format", rename_all = "lowercase")]
#[ts(export_to = "conversation.ts")]
pub enum TaskOutput {
    /// The task, or its output, is gone.
    Missing {
        version: Option<String>,
    },
    Unchanged {
        version: String,
    },
    /// A subagent's rows, oldest first; `cursor` reads the page before them.
    Messages {
        version: String,
        messages: Vec<Message>,
        cursor: Option<String>,
    },
    /// The end of a shell's output.
    Text {
        version: String,
        text: String,
        truncated: bool,
    },
    /// A multi-agent workflow run, in the harness's own shape.
    Workflow {
        version: String,
        #[ts(type = "Record<string, unknown>")]
        workflow: Value,
    },
    /// A swarm's message board, in the harness's own shape.
    Board {
        version: String,
        #[ts(type = "Record<string, unknown>")]
        board: Value,
    },
}

/// One change to a snapshot, numbered by the session's revision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "conversation.ts")]
pub struct Event {
    #[ts(as = "f64")]
    pub revision: u64,
    #[serde(flatten)]
    pub change: Change,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[ts(export_to = "conversation.ts")]
pub enum Change {
    /// A row was added or replaced whole.
    Replace {
        message: Box<Message>,
    },
    /// Streamed text for a row; creates it when `messageKind` is set and the
    /// row is new.
    Append {
        id: String,
        delta: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        message_kind: Option<MessageKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        parent_id: Option<String>,
    },
    Status {
        status: DeliveryStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        detail: Option<String>,
    },
    /// Pending requests, the queue or the goal changed: read a snapshot.
    Pending,
    /// The task list changed. `backgroundTasks` counts the running ones, so
    /// idle hibernation sees them without a snapshot.
    Tasks {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        background_tasks: Option<u32>,
    },
    /// A turn started or ended.
    TurnBoundary,
    Error {
        detail: String,
    },
    /// The native connection dropped and is being re-established.
    Reconnecting,
    /// The harness couldn't start an MCP server it was given, named as the
    /// harness knows it. Codex reports these.
    McpFailed {
        server: String,
        error: String,
    },
}
