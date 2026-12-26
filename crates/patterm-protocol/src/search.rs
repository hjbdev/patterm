//! Keyword search over app records: sessions, timeline events, and
//! conversation history.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// `GET /api/search`. `kinds` is a comma-separated list, such as
/// `session,timeline`; `limit` is 1 to 100, default 25.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct SearchQuery {
    pub query: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub kinds: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

/// Results best first, and the same results grouped by kind.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchResponse {
    pub query: String,
    pub results: Vec<SearchResult>,
    pub groups: BTreeMap<String, Vec<SearchResult>>,
}

/// One match. `preview` is a snippet with matches in `[` and `]`; `score`
/// is FTS5's bm25, lower is better.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchResult {
    pub kind: String,
    pub owner_id: String,
    pub project_id: Option<String>,
    pub title: String,
    pub preview: String,
    pub score: f64,
    pub target: SearchTarget,
}

/// Where a result opens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchTarget {
    pub project_id: Option<String>,
    pub tab: Option<String>,
    pub terminal_process_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_message_id: Option<Option<String>>,
}
