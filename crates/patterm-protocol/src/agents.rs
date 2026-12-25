//! Integrated agent conversations as the client reads and drives them.
//!
//! Reads go over HTTP; every write goes over the `/api/events` socket,
//! where only the client controlling the agent may send it.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

use crate::conversation::{Event, Snapshot};

/// `GET /api/agents/{process_id}/conversation`, and a subscription's
/// snapshot: the conversation, and the epoch its revision belongs to.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "agents.ts")]
pub struct AgentConversation {
    pub process_id: String,
    pub epoch: String,
    /// The harness the agent runs: claude, codex, opencode or agy.
    pub harness: String,
    /// What the harness's adapter supports, when Patterm knows the harness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub capabilities: Option<crate::harnesses::AgentCapabilities>,
    /// Where this session runs (`local` when omitted). Immutable once created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub placement: Option<crate::sandboxes::SessionPlacement>,
    /// Sandbox workspace state for sandboxed sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sandbox: Option<crate::sandboxes::SandboxWorkspace>,
    pub snapshot: Snapshot,
}

/// `patterm:agent:subscribe`. With `snapshot`, the reply carries the
/// conversation, read after the subscription started; events with a later
/// revision follow as [`ConversationEvents`].
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentSubscribe {
    pub process_id: String,
    pub subscribed: bool,
    #[serde(default)]
    #[ts(optional)]
    pub snapshot: Option<bool>,
    /// Opt in to a bundled read. Empty on first use, then the previous
    /// receipt. Without snapshot=true the read must leave sleeping agents asleep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sync: Option<String>,
    /// Client understands text prefixes shared with the prior window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text_deltas: Option<bool>,
}

/// A receipt names the exact unmodified response, including non-streamed
/// controls and approvals. A missing payload with a base means unchanged.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct ConversationSync {
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base: Option<String>,
    /// Insert cached runs in order as [destination, source, length].
    pub reuse: Vec<[u32; 3]>,
    /// Before restoring runs, prepend the base text for each [compact row, base row].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, type = "Array<[number, number]>")]
    pub prefixes: Vec<[u32; 2]>,
    /// Base64 gzip JSON in place of conversation for larger transfers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub gzip: Option<String>,
    /// Uncompressed size of the complete conversation.
    pub bytes: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentSubscribed {
    /// Whether this client controls the agent: only the controller writes.
    pub controlling: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sync: Option<ConversationSync>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub conversation: Option<AgentConversation>,
    /// Why the conversation couldn't be read; the subscription still holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub snapshot_error: Option<String>,
}

/// Events for a conversation a client subscribes to. `resync`: the epoch
/// changed or events were missed; read the conversation again and apply
/// only later revisions.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "agents.ts")]
pub struct ConversationEvents {
    pub process_id: String,
    pub epoch: String,
    pub resync: bool,
    pub events: Vec<Event>,
}

/// Any agent request that names only the agent.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentRequest {
    pub process_id: String,
}

/// `patterm:agent:send`. `message_id` makes a retry safe: the same id with
/// the same content is answered, not sent twice.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentSend {
    pub process_id: String,
    pub message_id: String,
    pub text: String,
    /// Worktree-relative paths the agent reads itself.
    #[serde(default)]
    pub references: Vec<String>,
    /// Upload store paths.
    #[serde(default)]
    pub attachments: Vec<AgentAttachment>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentAttachment {
    pub path: String,
    #[serde(default)]
    #[ts(optional)]
    pub name: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub mime: Option<String>,
}

/// How a prompt went. `uncertain` may have reached the agent: check with
/// `GET …/delivery` before sending it again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "agents.ts")]
pub enum DeliveryOutcome {
    Accepted,
    /// Waits behind a turn that takes no input; sent when it ends.
    Held,
    Uncertain,
    Dropped,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentSent {
    pub delivery: DeliveryOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

/// `GET /api/agents/{process_id}/delivery?message_id=`: whether a prompt
/// reached the transcript.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "agents.ts")]
pub enum DeliveryState {
    Accepted,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentDelivery {
    pub state: DeliveryState,
}

/// `GET /api/agents/{process}/files`: the @ picker's search in the agent's
/// working directory. An empty query lists recently modified files.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct FilesQuery {
    /// At most 200 characters.
    #[serde(default)]
    #[ts(optional)]
    pub query: Option<String>,
    /// 1 to 50; 20 when absent.
    #[serde(default)]
    #[ts(optional)]
    pub limit: Option<u32>,
}

/// A file or directory the picker found. Directory paths end in `/`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct WorktreeFile {
    pub path: String,
    pub name: String,
    /// UTF-16 indices into `path` of the characters the query matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub matches: Option<Vec<u32>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct DeliveryQuery {
    pub message_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "agents.ts")]
pub enum PermissionChoice {
    Once,
    Always,
    Reject,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentPermissionReply {
    pub process_id: String,
    pub request_id: String,
    pub reply: PermissionChoice,
    /// Feedback for the agent with a rejection, where the harness takes it.
    #[serde(default)]
    #[ts(optional)]
    pub message: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentQuestionReply {
    pub process_id: String,
    pub request_id: String,
    /// One list of chosen labels or typed answers per question.
    pub answers: Vec<Vec<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "agents.ts")]
pub enum FormChoice {
    #[default]
    Accept,
    Decline,
    Cancel,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentFormReply {
    pub process_id: String,
    pub form_id: String,
    #[ts(type = "Record<string, unknown>")]
    pub answer: Map<String, Value>,
    #[serde(default)]
    pub action: FormChoice,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentConfigure {
    pub process_id: String,
    pub selector: String,
    pub value: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentCommand {
    pub process_id: String,
    pub name: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "agents.ts")]
pub enum GoalChoice {
    Set,
    Pause,
    Resume,
    Clear,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentGoal {
    pub process_id: String,
    pub action: GoalChoice,
    #[serde(default)]
    #[ts(optional)]
    pub objective: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "agents.ts")]
pub enum QueueAction {
    Steer,
    Cancel,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentQueueUpdate {
    pub process_id: String,
    pub message_id: String,
    pub action: QueueAction,
}

/// `patterm:agent:close-answer`: answer an agent's close request from its
/// conversation. Feedback becomes the agent's next prompt, so only the
/// controlling client may send it.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentCloseAnswer {
    pub process_id: String,
    pub decision: crate::notifications::CloseRequestDecision,
    #[serde(default)]
    #[ts(optional)]
    pub feedback: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentTask {
    pub process_id: String,
    pub task_id: String,
}

/// `patterm:agent:restart`: resume a top-level agent's conversation in a
/// new process. A turn in progress needs `force`.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentRestart {
    pub process_id: String,
    pub project_id: String,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub force: bool,
}

/// The agent that replaced a restarted one.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentRestarted {
    pub session_id: String,
    pub process_id: String,
    pub harness: String,
    pub name: String,
    pub replaced_process_id: String,
}

/// `patterm:agents:restart-all`: every idle top-level agent restarted.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentsRestarted {
    pub restarted: Vec<AgentRestartedEntry>,
    /// Working agents keep their turn; failures name the reason.
    pub skipped: Vec<AgentRestartSkipped>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentRestartedEntry {
    pub from: String,
    pub to: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentRestartSkipped {
    pub process_id: String,
    pub name: String,
    pub reason: String,
}

/// `GET /api/agents/{process_id}/tasks/{task_id}/output`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct TaskOutputQuery {
    #[serde(default)]
    #[ts(optional)]
    pub since: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub cursor: Option<String>,
}

/// `GET /api/agents/{process_id}/older?cursor=`.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct OlderQuery {
    pub cursor: String,
}

/// `POST /api/agents`: launch an Integrated agent for the user. A preset
/// (by name or id), or a model and effort, chooses the model; without them
/// the harness's default preset applies.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct LaunchAgent {
    #[serde(default)]
    #[ts(optional)]
    pub harness: Option<crate::harnesses::HarnessId>,
    #[serde(default)]
    #[ts(optional)]
    pub preset: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub model: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub reasoning: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub service_tier: Option<String>,
    pub project_id: String,
    #[serde(default)]
    #[ts(optional)]
    pub worktree_id: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub name: Option<String>,
    /// Sent as the agent's first message once it is ready.
    #[serde(default)]
    #[ts(optional)]
    pub initial_prompt: Option<String>,
    /// Uploaded files sent with the first message, at most 20.
    #[serde(default)]
    #[ts(as = "Option<Vec<AgentAttachment>>", optional)]
    pub initial_attachments: Vec<AgentAttachment>,
    /// Where the session runs: `local` (default when omitted) or `sandbox`.
    #[serde(default)]
    #[ts(optional)]
    pub placement: Option<crate::sandboxes::SessionPlacement>,
}

/// The agent a launch started.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct LaunchedAgent {
    pub session_id: String,
    pub process_id: String,
    pub harness: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub placement: Option<crate::sandboxes::SessionPlacement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sandbox_id: Option<String>,
}

/// `patterm:agent:new`: a fresh conversation with an agent's harness,
/// model and directory.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentNew {
    pub process_id: String,
    pub project_id: String,
}

/// The new agent, and the one it replaced when that one was idle and had
/// no running children.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "agents.ts")]
pub struct AgentNewStarted {
    pub session_id: String,
    pub process_id: String,
    pub harness: String,
    pub name: String,
    pub replaced_process_id: Option<String>,
}
