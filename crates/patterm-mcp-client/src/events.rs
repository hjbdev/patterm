//! MCP Events extension (`io.modelcontextprotocol/events`) negotiation and
//! polling types.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use rmcp::model::ServerPeerInfo;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// MCP extension identifier for event subscriptions and polling.
pub const EVENTS_EXTENSION_ID: &str = "io.modelcontextprotocol/events";
/// Event name emitted when an MCP agent handle is mentioned on an issue.
pub const ISSUE_MENTIONED_EVENT: &str = "issue.mentioned";

pub(crate) const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(5);
pub(crate) const MIN_POLL_INTERVAL: Duration = Duration::from_millis(500);
pub(crate) const MAX_POLL_INTERVAL: Duration = Duration::from_secs(60);
pub(crate) const MAX_EVENTS_PER_POLL: u32 = 50;

/// One event received from an external MCP server over `events/poll`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalEvent {
    pub server_id: String,
    pub server_name: String,
    pub event_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    #[serde(default)]
    pub data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// Async callback receiving each polled event in cursor order. Returning `Err`
/// keeps the cursor before that event so a later poll can retry delivery.
pub type EventHook = Arc<
    dyn Fn(ExternalEvent) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync,
>;

/// Whether the server's `initialize` response advertised the MCP events
/// extension (`capabilities.extensions["io.modelcontextprotocol/events"]`).
pub(crate) fn server_supports_events(info: Option<&ServerPeerInfo>) -> bool {
    info.and_then(|info| info.capabilities.extensions.as_ref())
        .is_some_and(|extensions| extensions.contains_key(EVENTS_EXTENSION_ID))
}

/// Returns the subscribed event names listed by `events/list` that support
/// `"poll"` delivery.
pub(crate) fn parse_pollable_events(value: &Value, subscribed: &[String]) -> Vec<String> {
    let Some(items) = value.get("events").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut matched = Vec::new();
    for item in items {
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        if !subscribed.iter().any(|wanted| wanted == name) {
            continue;
        }
        let pollable = item
            .get("delivery")
            .and_then(Value::as_array)
            .is_some_and(|modes| modes.iter().any(|mode| mode.as_str() == Some("poll")));
        if pollable && !matched.iter().any(|seen| seen == name) {
            matched.push(name.to_owned());
        }
    }
    matched
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PollResponse {
    #[serde(default)]
    pub events: Vec<PollItem>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub next_poll_ms: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PollItem {
    pub event_id: String,
    pub name: String,
    #[serde(default)]
    pub timestamp: Option<String>,
    #[serde(default)]
    pub data: Value,
    #[serde(default)]
    pub cursor: Option<String>,
}
