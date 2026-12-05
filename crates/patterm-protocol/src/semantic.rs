//! Owner-local semantic history search: the status the settings panel reads
//! and the empty bodies its install and cancel routes accept.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// What the owner's settings panel shows for this host.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "semantic.ts")]
pub struct SemanticSearchStatus {
    pub enabled: bool,
    pub model: SemanticModelStatus,
    pub index: SemanticIndexStatus,
    pub threads: u16,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "semantic.ts")]
pub struct SemanticModelStatus {
    pub label: String,
    pub quantization: String,
    #[ts(type = "number")]
    pub bytes: u64,
    pub license: String,
    pub model_card_url: String,
    pub dimensions: usize,
    pub install: SemanticModelInstall,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(tag = "status", rename_all = "snake_case")]
#[ts(export_to = "semantic.ts")]
pub enum SemanticModelInstall {
    Absent,
    Downloading {
        #[serde(rename = "receivedBytes")]
        #[ts(type = "number")]
        received_bytes: u64,
        #[serde(rename = "totalBytes")]
        #[ts(type = "number")]
        total_bytes: u64,
    },
    Verifying,
    Installed,
    Error {
        error: String,
    },
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "semantic.ts")]
pub struct SemanticIndexStatus {
    pub state: SemanticIndexState,
    pub counts: Option<SemanticIndexCounts>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "semantic.ts")]
pub enum SemanticIndexState {
    Off,
    Loading,
    Indexing,
    Waiting,
    Idle,
    Error,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "semantic.ts")]
pub struct SemanticIndexCounts {
    #[ts(type = "number")]
    pub conversations: i64,
    #[ts(type = "number")]
    pub indexed: i64,
    #[ts(type = "number")]
    pub pending: i64,
    #[ts(type = "number")]
    pub failed: i64,
    #[ts(type = "number")]
    pub passages: i64,
    pub last_error: Option<String>,
}

/// The empty body `settings_semantic_search_install` and its cancel accept.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "semantic.ts")]
pub struct SemanticModelRequest {}

/// The enabled toggle the owner's settings panel saves.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "semantic.ts")]
pub struct SemanticSearchUpdate {
    pub enabled: bool,
}

/// Removing the model and index requires an explicit confirmation.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "semantic.ts")]
pub struct SemanticRemoveRequest {
    pub confirmed: bool,
}
