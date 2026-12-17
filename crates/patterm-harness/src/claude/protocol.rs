//! Claude Code's stream-json frames (`claude -p --input-format stream-json
//! --output-format stream-json`), as of 2.1.329.
//!
//! Inbound frames are typed for the fields Patterm reads; anything else, or
//! a frame whose shape drifts, decodes to `Other` with its JSON intact so the
//! driver can still count or answer it. Outbound frames serialise exactly as
//! the CLI expects them.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

/// One line of Claude's stdout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
#[expect(
    clippy::large_enum_variant,
    reason = "decoded once per line; the fallback is rare"
)]
pub enum Inbound {
    Known(Frame),
    Other(Value),
}

impl Inbound {
    pub fn parse(line: &str) -> serde_json::Result<Self> {
        serde_json::from_str(line)
    }

    /// The frame's `type`, for counting frames Patterm does not handle.
    pub fn kind(&self) -> String {
        match self {
            Self::Known(frame) => frame.kind().to_owned(),
            Self::Other(value) => value
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Frame {
    Assistant(AssistantFrame),
    User(UserFrame),
    StreamEvent(StreamEventFrame),
    ControlRequest(ControlRequestFrame),
    ControlResponse(ControlResponseFrame),
    ControlCancelRequest(ControlCancelFrame),
    System(SystemFrame),
    RateLimitEvent(RateLimitFrame),
    CommandLifecycle(LifecycleFrame),
    Result(ResultFrame),
}

impl Frame {
    fn kind(&self) -> &'static str {
        match self {
            Self::Assistant(_) => "assistant",
            Self::User(_) => "user",
            Self::StreamEvent(_) => "stream_event",
            Self::ControlRequest(_) => "control_request",
            Self::ControlResponse(_) => "control_response",
            Self::ControlCancelRequest(_) => "control_cancel_request",
            Self::System(_) => "system",
            Self::RateLimitEvent(_) => "rate_limit_event",
            Self::CommandLifecycle(_) => "command_lifecycle",
            Self::Result(_) => "result",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssistantFrame {
    pub message: AssistantMessage,
    /// The Task tool call a subagent's frame belongs to; absent for the main agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_tool_use_id: Option<String>,
    /// The native subagent that produced this frame, when Claude supplies it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// The subagent type that produced this frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_type: Option<String>,
    /// The short task description the subagent was given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_description: Option<String>,
    /// The client uuid of the prompt this reply answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_message_uuid: Option<String>,
    /// Set when a slash command such as `/goal` answered locally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_command_run: Option<LocalCommandRun>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocalCommandRun {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssistantMessage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default)]
    pub content: Vec<ContentBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

/// Token counts of one model request.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ContentBlock {
    Known(Block),
    Other(Value),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Text {
        #[serde(default)]
        text: String,
    },
    Thinking {
        #[serde(default)]
        thinking: String,
    },
    RedactedThinking {},
    ToolUse {
        id: String,
        name: String,
        #[serde(default)]
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        #[serde(default)]
        content: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        is_error: Option<bool>,
    },
    Image {
        source: Value,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserFrame {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uuid: Option<String>,
    /// `--replay-user-messages` echo of a prompt Claude accepted.
    #[serde(default, rename = "isReplay", skip_serializing_if = "is_false")]
    pub is_replay: bool,
    /// Internal frames, such as image coordinate hints, never shown as prompts.
    #[serde(default, rename = "isMeta", skip_serializing_if = "is_false")]
    pub is_meta: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<UserFrameMessage>,
    /// The structured twin of a single tool result, such as an Edit's patch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_tool_use_id: Option<String>,
    /// The native subagent that produced this frame, when Claude supplies it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// The subagent type that produced this frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_type: Option<String>,
    /// The short task description the subagent was given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserFrameMessage {
    #[serde(default)]
    pub content: MessageContent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Blocks(Vec<ContentBlock>),
}

impl Default for MessageContent {
    fn default() -> Self {
        Self::Blocks(Vec::new())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamEventFrame {
    pub event: StreamEvent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_tool_use_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_message_uuid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StreamEvent {
    Known(StreamEventKind),
    Other(Value),
}

/// Partial-message events, one model request at a time per stream (the main
/// agent, or a subagent under its Task tool call).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEventKind {
    MessageStart {
        message: StreamMessage,
    },
    ContentBlockStart {
        index: u32,
        content_block: ContentBlock,
    },
    ContentBlockDelta {
        index: u32,
        delta: Delta,
    },
    ContentBlockStop {
        index: u32,
    },
    MessageStop {},
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamMessage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Delta {
    Known(DeltaKind),
    Other(Value),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DeltaKind {
    TextDelta { text: String },
    ThinkingDelta { thinking: String },
    InputJsonDelta { partial_json: String },
}

/// A request Claude makes of the host. Numeric ids are kept as their text,
/// which Claude accepts back in the reply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControlRequestFrame {
    #[serde(deserialize_with = "request_id")]
    pub request_id: String,
    pub request: InboundRequest,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
#[expect(
    clippy::large_enum_variant,
    reason = "decoded once per line; the fallback is rare"
)]
pub enum InboundRequest {
    Known(InboundRequestKind),
    Other(Value),
}

impl InboundRequest {
    pub fn subtype(&self) -> &str {
        match self {
            Self::Known(InboundRequestKind::CanUseTool(_)) => "can_use_tool",
            Self::Known(InboundRequestKind::Elicitation(_)) => "elicitation",
            Self::Known(InboundRequestKind::RequestUserDialog { .. }) => "request_user_dialog",
            Self::Other(value) => value.get("subtype").and_then(Value::as_str).unwrap_or(""),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
pub enum InboundRequestKind {
    CanUseTool(CanUseTool),
    Elicitation(Elicitation),
    /// Answered `cancelled`: Patterm shows no native dialogs.
    RequestUserDialog {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dialog_kind: Option<String>,
    },
}

/// A permission prompt. AskUserQuestion and ExitPlanMode arrive as this too.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanUseTool {
    pub tool_name: String,
    #[serde(default)]
    pub input: Value,
    /// Rules Claude persists when the user picks "always".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_suggestions: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_path: Option<String>,
    /// Set when a background subagent asks; its prompt outlives the main turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
}

impl CanUseTool {
    /// AskUserQuestion with the questions it needs answered.
    pub fn questions(&self) -> Option<&Vec<Value>> {
        (self.tool_name == "AskUserQuestion")
            .then(|| self.input.get("questions").and_then(Value::as_array))
            .flatten()
    }

    pub fn is_plan(&self) -> bool {
        self.tool_name == "ExitPlanMode"
    }

    pub fn from_subagent(&self) -> bool {
        self.agent_id
            .as_deref()
            .is_some_and(|agent| !agent.is_empty())
    }
}

/// An MCP server's `elicitation/create`, relayed by Claude.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Elicitation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_server_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControlResponseFrame {
    pub response: InboundResponse,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InboundResponse {
    pub subtype: String,
    #[serde(deserialize_with = "request_id")]
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl InboundResponse {
    pub fn success(&self) -> Option<&Value> {
        (self.subtype == "success")
            .then_some(self.response.as_ref())
            .flatten()
    }
}

/// Claude withdrew a request, for example because the turn was interrupted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControlCancelFrame {
    #[serde(deserialize_with = "request_id")]
    pub request_id: String,
}

/// `initialize`'s reply: what the account can select.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct InitializeResponse {
    #[serde(default)]
    pub models: Vec<Value>,
    #[serde(default)]
    pub commands: Vec<Value>,
    #[serde(default)]
    pub current_permission_mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SystemFrame {
    /// Claude reports its permission mode on `init` and `status` frames.
    #[serde(
        default,
        rename = "permissionMode",
        skip_serializing_if = "Option::is_none"
    )]
    pub permission_mode: Option<String>,
    #[serde(flatten)]
    pub event: SystemEvent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
#[expect(
    clippy::large_enum_variant,
    reason = "decoded once per line; the fallback is rare"
)]
pub enum SystemEvent {
    Known(SystemKind),
    Other(Value),
}

impl SystemEvent {
    pub fn subtype(&self) -> &str {
        match self {
            Self::Known(kind) => match kind {
                SystemKind::TaskStarted(_) => "task_started",
                SystemKind::TaskProgress(_) => "task_progress",
                SystemKind::TaskUpdated(_) => "task_updated",
                SystemKind::TaskNotification(_) => "task_notification",
                SystemKind::SessionStateChanged { .. } => "session_state_changed",
                SystemKind::BackgroundTasksChanged { .. } => "background_tasks_changed",
                SystemKind::ApiRetry { .. } => "api_retry",
                SystemKind::Status { .. } => "status",
                SystemKind::CompactBoundary { .. } => "compact_boundary",
                SystemKind::LocalCommandOutput { .. } => "local_command_output",
                SystemKind::Notification { .. } => "notification",
            },
            Self::Other(value) => value
                .get("subtype")
                .and_then(Value::as_str)
                .unwrap_or("unknown"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
pub enum SystemKind {
    TaskStarted(TaskFrame),
    TaskProgress(TaskFrame),
    TaskUpdated(TaskFrame),
    TaskNotification(TaskFrame),
    /// `running`, `requires_action` or `idle`; sent with
    /// `CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS=1`.
    SessionStateChanged {
        state: String,
    },
    /// The full set of live background tasks.
    BackgroundTasksChanged {
        #[serde(default)]
        tasks: Vec<BackgroundTask>,
    },
    ApiRetry {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_retries: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_delay_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_status: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Status {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compact_result: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compact_error: Option<String>,
    },
    CompactBoundary {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compact_metadata: Option<CompactMetadata>,
    },
    /// Output of a local slash command such as `/cost` or `/model`.
    LocalCommandOutput {
        #[serde(default)]
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uuid: Option<String>,
    },
    Notification {
        #[serde(default)]
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        priority: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uuid: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackgroundTask {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The subagent task whose agent launched this task, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ambient: bool,
}

/// Background work: shells, workflows, monitors and background agents.
/// The four task subtypes share one shape; each sets what it knows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskFrame {
    #[serde(default)]
    pub task_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_name: Option<String>,
    /// The subagent task whose agent launched this subagent, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_task_id: Option<String>,
    /// Nesting depth of a spawned subagent: 1 for a top-level spawn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn_depth: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// False for foreground tool calls Claude registers so they can be
    /// moved to the background.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_backgrounded: Option<bool>,
    /// Internal tasks, never shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ambient: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<TaskPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_progress: Option<Vec<Value>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_backgrounded: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RateLimitFrame {
    pub rate_limit_info: RateLimitInfo,
}

/// Claude Code 2.1 reports every quota window under `unifiedWindows`; older
/// builds sent one window at the top level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RateLimitInfo {
    #[serde(
        default,
        rename = "unifiedWindows",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub unified_windows: BTreeMap<String, RateLimitWindow>,
    #[serde(
        default,
        rename = "rateLimitType",
        skip_serializing_if = "Option::is_none"
    )]
    pub rate_limit_type: Option<String>,
    #[serde(flatten)]
    pub window: RateLimitWindow,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RateLimitWindow {
    /// A fraction; older builds sent a percentage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utilization: Option<f64>,
    /// Unix seconds, or milliseconds from some builds.
    #[serde(default, rename = "resetsAt", skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<f64>,
}

/// The fate of a queued command: `queued`, `started`, then `completed`,
/// `cancelled`, `discarded` or `refused`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LifecycleFrame {
    #[serde(default)]
    pub command_uuid: String,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResultFrame {
    pub subtype: String,
    /// Decides failure: a `success` subtype with `is_error` set still failed.
    #[serde(default)]
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// The prompt whose turn this ends. Absent on a resumed session's stray
    /// zero-turn result, which must never settle a prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_message_uuid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_turns: Option<u64>,
    /// Totals for this Claude process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_cost_usd: Option<f64>,
    #[serde(
        default,
        rename = "modelUsage",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub model_usage: BTreeMap<String, ModelUsage>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
    #[serde(default)]
    pub context_window: u64,
}

fn is_false(value: &bool) -> bool {
    !value
}

fn request_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    match Value::deserialize(deserializer)? {
        Value::String(id) => Ok(id),
        Value::Number(id) => Ok(id.to_string()),
        other => Err(serde::de::Error::custom(format!(
            "request id must be a string or number, not {other}"
        ))),
    }
}

/// One line Patterm writes to Claude's stdin.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Outbound {
    User {
        message: UserMessage,
        /// Always present: a prompt from the person is never a subagent's.
        parent_tool_use_id: Option<String>,
        session_id: String,
        /// The client uuid makes a retried prompt idempotent in the session.
        uuid: String,
    },
    ControlRequest {
        request_id: String,
        request: ControlRequest,
    },
    ControlResponse {
        response: ControlResponse,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UserMessage {
    pub role: &'static str,
    pub content: Vec<UserContent>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UserContent {
    Text {
        text: String,
    },
    Image {
        source: Base64Source,
    },
    Document {
        source: DocumentSource,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Base64Source {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub media_type: String,
    pub data: String,
}

/// PDFs travel as base64 documents, text files as plain-text documents.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DocumentSource {
    Base64 {
        media_type: &'static str,
        data: String,
    },
    Text {
        media_type: &'static str,
        data: String,
    },
}

impl UserContent {
    pub fn image(media_type: impl Into<String>, data: impl Into<String>) -> Self {
        Self::Image {
            source: Base64Source {
                kind: "base64",
                media_type: media_type.into(),
                data: data.into(),
            },
        }
    }

    pub fn pdf(data: impl Into<String>, title: Option<String>) -> Self {
        Self::Document {
            source: DocumentSource::Base64 {
                media_type: "application/pdf",
                data: data.into(),
            },
            title,
        }
    }

    pub fn text_file(text: impl Into<String>, title: Option<String>) -> Self {
        Self::Document {
            source: DocumentSource::Text {
                media_type: "text/plain",
                data: text.into(),
            },
            title,
        }
    }
}

/// The control requests Patterm sends. Claude knows about a hundred.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
pub enum ControlRequest {
    Initialize,
    GetSettings,
    SetModel {
        model: String,
    },
    /// The flag-settings layer Claude's own `/effort` changes; null returns
    /// to the model's default level.
    ApplyFlagSettings {
        settings: FlagSettings,
    },
    SetPermissionMode {
        mode: String,
    },
    Interrupt,
    StopTask {
        task_id: String,
    },
    GenerateSessionTitle {
        description: String,
        persist: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FlagSettings {
    #[serde(rename = "effortLevel")]
    pub effort_level: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
pub enum ControlResponse {
    Success {
        request_id: String,
        response: ControlReply,
    },
    Error {
        request_id: String,
        error: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ControlReply {
    Permission(PermissionDecision),
    Form(FormResult),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "behavior", rename_all = "snake_case")]
pub enum PermissionDecision {
    Allow {
        #[serde(rename = "updatedInput")]
        updated_input: Value,
        #[serde(rename = "updatedPermissions", skip_serializing_if = "Option::is_none")]
        updated_permissions: Option<Value>,
    },
    Deny {
        message: String,
        interrupt: bool,
    },
    /// The reply for a dialog Patterm cannot show.
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FormResult {
    pub action: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<Map<String, Value>>,
}
