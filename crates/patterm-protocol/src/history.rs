//! Reading imported conversation history: the queries the history browser
//! sends. The records it reads back come from `patterm-history`, whose
//! bindings are in `history.ts`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

/// An agent CLI whose history Patterm imports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "historyQueries.ts")]
pub enum HistoryProvider {
    Claude,
    Codex,
    Opencode,
    Agy,
}

/// `GET /api/projects/{project}/history/families`: root conversations,
/// newest first, each with its subagent threads.
#[derive(Clone, Debug, Default, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "historyQueries.ts")]
pub struct HistoryFamiliesQuery {
    #[ts(optional)]
    pub provider: Option<HistoryProvider>,
    /// At most 100; 40 when unset.
    #[ts(optional)]
    pub limit: Option<u32>,
    #[ts(optional)]
    pub offset: Option<u32>,
}

/// `GET /api/projects/{project}/history`: conversations, newest first.
#[derive(Clone, Debug, Default, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "historyQueries.ts")]
pub struct HistoryListQuery {
    #[ts(optional)]
    pub provider: Option<HistoryProvider>,
    #[ts(optional)]
    pub session_id: Option<String>,
    /// The resume picker: hides subagent and routine conversations and
    /// orders by the later of last activity and when the session closed.
    #[ts(optional, as = "Option<bool>")]
    pub resumable: bool,
    /// At most 100; 30 when unset.
    #[ts(optional)]
    pub limit: Option<u32>,
    #[ts(optional)]
    pub offset: Option<u32>,
}

/// `GET /api/projects/{project}/history/search`: one hit per
/// conversation, keyword and semantic.
#[derive(Clone, Debug, Default, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "historyQueries.ts")]
pub struct HistorySearchQuery {
    pub query: String,
    #[ts(optional)]
    pub provider: Option<HistoryProvider>,
    #[ts(optional, as = "Option<bool>")]
    pub resumable: bool,
    /// Transcripts that repeat another conversation; included when unset.
    #[ts(optional)]
    pub include_duplicates: Option<bool>,
    /// Codex's Guardian approval reviews; included when unset.
    #[ts(optional)]
    pub include_approval_reviews: Option<bool>,
    /// At most 50; 30 when unset.
    #[ts(optional)]
    pub limit: Option<u32>,
}

/// `GET /api/history/conversations/{conversation}`: a window of messages,
/// from the oldest or around one.
#[derive(Clone, Debug, Default, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "historyQueries.ts")]
pub struct HistoryPageQuery {
    #[ts(optional)]
    pub anchor_message_id: Option<String>,
    /// At most 200; 80 when unset.
    #[ts(optional)]
    pub limit: Option<u32>,
    #[ts(optional)]
    pub offset: Option<u32>,
}

/// `POST /api/history/resume`: continue an imported conversation as a live
/// agent, replacing an empty one when the client names it.
#[derive(Clone, Debug, Deserialize, TS)]
#[ts(export_to = "historyQueries.ts")]
pub struct HistoryResume {
    pub conversation_id: String,
    pub project_id: String,
    #[serde(default)]
    #[ts(optional)]
    pub replace_process_id: Option<String>,
}

/// The resumed conversation's new agent, and the empty one it replaced.
#[derive(Clone, Debug, Serialize, TS)]
#[ts(export_to = "historyQueries.ts")]
pub struct HistoryResumed {
    pub session_id: String,
    pub process_id: String,
    pub harness: String,
    pub name: String,
    pub replaced_process_id: Option<String>,
}

/// `GET /api/projects/{project}/media`: images from the project's
/// conversations, newest first.
#[derive(Clone, Debug, Default, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "historyQueries.ts")]
pub struct MediaQuery {
    #[ts(optional)]
    pub session_id: Option<String>,
    /// `pasted` or `viewed`.
    #[ts(optional, type = "\"pasted\" | \"viewed\"")]
    pub kind: Option<String>,
    /// At most 100; 48 when unset.
    #[ts(optional)]
    pub limit: Option<u32>,
    #[ts(optional)]
    pub offset: Option<u32>,
}

/// `POST /api/history/import`: queue a manual, startup, or watcher import.
#[derive(Clone, Debug, Default, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "historyQueries.ts")]
pub struct HistoryImport {
    #[ts(optional)]
    pub provider: Option<HistoryProvider>,
    #[ts(optional)]
    pub path: Option<String>,
    #[ts(optional)]
    pub project_id: Option<String>,
    #[ts(optional, type = "\"manual\" | \"startup\" | \"watcher\"")]
    pub trigger: Option<String>,
}

/// `POST /api/history/reset-imports`: clear imported history and optionally re-import.
#[derive(Clone, Debug, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "historyQueries.ts")]
pub struct HistoryResetImports {
    #[serde(default = "default_reimport")]
    #[ts(optional, as = "Option<bool>")]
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
#[derive(Clone, Debug, Serialize, TS)]
#[ts(export_to = "historyQueries.ts")]
pub struct HistoryImportEnqueued {
    pub job_id: String,
    pub status: String,
    #[ts(type = "number | null")]
    pub position: Option<usize>,
    #[ts(type = "number")]
    pub queue_depth: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "historyQueries.ts")]
pub enum HistoryImportQueueJobStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Stale,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "historyQueries.ts")]
pub struct HistoryImportProgress {
    pub batch_id: String,
    pub current_file: Option<String>,
    #[ts(type = "number")]
    pub files_seen: u64,
    #[ts(type = "number")]
    pub files_imported: u64,
    #[ts(type = "number")]
    pub conversations_imported: u64,
    #[ts(type = "number")]
    pub messages_imported: u64,
    #[ts(type = "number")]
    pub skipped_count: u64,
    #[ts(type = "number")]
    pub error_count: u64,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "historyQueries.ts")]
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
    #[ts(type = "number | null")]
    pub elapsed_ms: Option<i64>,
    #[ts(type = "number | null")]
    pub position: Option<usize>,
    pub error: Option<String>,
    pub progress: Option<HistoryImportProgress>,
    #[ts(type = "unknown | null")]
    pub result: Option<Value>,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "historyQueries.ts")]
pub struct HistoryImportQueueCounts {
    #[ts(type = "number")]
    pub queued: usize,
    #[ts(type = "number")]
    pub running: usize,
    #[ts(type = "number")]
    pub recent_failures: usize,
}

#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "historyQueries.ts")]
pub struct HistoryImportQueueSnapshot {
    pub running: Option<HistoryImportQueueJob>,
    pub queued: Vec<HistoryImportQueueJob>,
    pub recent: Vec<HistoryImportQueueJob>,
    pub counts: HistoryImportQueueCounts,
}
