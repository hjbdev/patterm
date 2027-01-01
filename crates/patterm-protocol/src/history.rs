//! Reading imported conversation history: the queries the history browser
//! sends. The records it reads back come from `patterm-history`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// An agent CLI whose history Patterm imports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HistoryProvider {
    Claude,
    Codex,
    Opencode,
    Agy,
}

/// `GET /api/projects/{project}/history/families`: root conversations,
/// newest first, each with its subagent threads.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct HistoryFamiliesQuery {
    pub provider: Option<HistoryProvider>,
    /// At most 100; 40 when unset.
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

/// `GET /api/projects/{project}/history`: conversations, newest first.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct HistoryListQuery {
    pub provider: Option<HistoryProvider>,
    pub session_id: Option<String>,
    /// The resume picker: hides subagent and routine conversations and
    /// orders by the later of last activity and when the session closed.
    pub resumable: bool,
    /// At most 100; 30 when unset.
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

/// `GET /api/projects/{project}/history/search`: one hit per
/// conversation.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct HistorySearchQuery {
    pub query: String,
    pub provider: Option<HistoryProvider>,
    pub resumable: bool,
    /// Transcripts that repeat another conversation; included when unset.
    pub include_duplicates: Option<bool>,
    /// Codex's Guardian approval reviews; included when unset.
    pub include_approval_reviews: Option<bool>,
    /// At most 50; 30 when unset.
    pub limit: Option<u32>,
}

/// `GET /api/history/conversations/{conversation}`: a window of messages,
/// from the oldest or around one.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct HistoryPageQuery {
    pub anchor_message_id: Option<String>,
    /// At most 200; 80 when unset.
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

/// `POST /api/history/resume`: continue an imported conversation as a live
/// agent, replacing an empty one when the client names it.
#[derive(Clone, Debug, Deserialize)]
pub struct HistoryResume {
    pub conversation_id: String,
    pub project_id: String,
    #[serde(default)]
    pub replace_process_id: Option<String>,
}

/// The resumed conversation's new agent, and the empty one it replaced.
#[derive(Clone, Debug, Serialize)]
pub struct HistoryResumed {
    pub session_id: String,
    pub process_id: String,
    pub harness: String,
    pub name: String,
    pub replaced_process_id: Option<String>,
}

/// `POST /api/history/handoff`: continue an imported conversation on another
/// harness/model with a compact handoff seed and spliced prior transcript.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryHandoff {
    pub conversation_id: String,
    pub project_id: String,
    pub harness: crate::harnesses::HarnessId,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning: Option<String>,
    #[serde(default)]
    pub service_tier: Option<String>,
    #[serde(default)]
    pub replace_process_id: Option<String>,
}

/// `GET /api/projects/{project}/media`: images from the project's
/// conversations, newest first.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct MediaQuery {
    pub session_id: Option<String>,
    /// `pasted` or `viewed`.
    pub kind: Option<String>,
    /// At most 100; 48 when unset.
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

/// `POST /api/history/import`: queue a manual, startup, or watcher import.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct HistoryImport {
    pub provider: Option<HistoryProvider>,
    pub path: Option<String>,
    pub project_id: Option<String>,
    pub trigger: Option<String>,
}

/// `POST /api/history/reset-imports`: clear imported history and optionally re-import.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct HistoryResetImports {
    #[serde(default = "default_reimport")]
    pub reimport: bool,
}

fn default_reimport() -> bool {
    true
}

impl Default for HistoryResetImports {
    fn default() -> Self {
        Self { reimport: true }
    }
}

/// Reply returned when a history import or reset job is queued.
#[derive(Clone, Debug, Serialize)]
pub struct HistoryImportEnqueued {
    pub job_id: String,
    pub status: String,
    pub position: Option<usize>,
    pub queue_depth: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HistoryImportQueueJobStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Stale,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryImportProgress {
    pub batch_id: String,
    pub current_file: Option<String>,
    pub files_seen: u64,
    pub files_imported: u64,
    pub conversations_imported: u64,
    pub messages_imported: u64,
    pub skipped_count: u64,
    pub error_count: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryImportQueueJob {
    pub id: String,
    pub action: String,
    pub status: HistoryImportQueueJobStatus,
    pub trigger: Option<String>,
    pub provider: Option<HistoryProvider>,
    pub path: Option<String>,
    pub project_id: Option<String>,
    pub queued_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub elapsed_ms: Option<i64>,
    pub position: Option<usize>,
    pub error: Option<String>,
    pub progress: Option<HistoryImportProgress>,
    pub result: Option<Value>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryImportQueueCounts {
    pub queued: usize,
    pub running: usize,
    pub recent_failures: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryImportQueueSnapshot {
    pub running: Option<HistoryImportQueueJob>,
    pub queued: Vec<HistoryImportQueueJob>,
    pub recent: Vec<HistoryImportQueueJob>,
    pub counts: HistoryImportQueueCounts,
}
