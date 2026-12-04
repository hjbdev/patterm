//! Owner-local semantic history search: the status the settings panel reads
//! and the empty bodies its install and cancel routes accept.

use serde::{Deserialize, Serialize};

/// What the owner's settings panel shows for this host.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticSearchStatus {
    pub enabled: bool,
    pub model: SemanticModelStatus,
    pub index: SemanticIndexStatus,
    pub threads: u16,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticModelStatus {
    pub label: String,
    pub quantization: String,
    pub bytes: u64,
    pub license: String,
    pub model_card_url: String,
    pub dimensions: usize,
    pub install: SemanticModelInstall,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SemanticModelInstall {
    Absent,
    Downloading {
        #[serde(rename = "receivedBytes")]
        received_bytes: u64,
        #[serde(rename = "totalBytes")]
        total_bytes: u64,
    },
    Verifying,
    Installed,
    Error {
        error: String,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticIndexStatus {
    pub state: SemanticIndexState,
    pub counts: Option<SemanticIndexCounts>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticIndexState {
    Off,
    Loading,
    Indexing,
    Waiting,
    Idle,
    Error,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticIndexCounts {
    pub conversations: i64,
    pub indexed: i64,
    pub pending: i64,
    pub failed: i64,
    pub passages: i64,
    pub last_error: Option<String>,
}

/// The empty body `settings_semantic_search_install` and its cancel accept.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticModelRequest {}
