//! Messages on the `/api/events` WebSocket. Requests that need ordering or
//! control ownership go over it; everything else is HTTP.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::changes::ChangeTopic;

/// A request from the client. `id` comes back on its reply.
#[derive(Clone, Debug, Deserialize, TS)]
#[ts(export, export_to = "socket.ts")]
pub struct SocketRequest {
    #[ts(type = "number")]
    pub id: u64,
    pub channel: String,
    #[serde(default)]
    #[ts(optional, type = "unknown")]
    pub args: Value,
}

/// The reply to one request: its result, or an error to show.
#[derive(Clone, Debug, Serialize, TS)]
#[serde(untagged)]
#[ts(export, export_to = "socket.ts")]
pub enum SocketReply {
    Result {
        #[ts(type = "number")]
        id: u64,
        #[ts(type = "unknown")]
        result: Value,
    },
    /// `id` is absent when the request couldn't be read.
    Error {
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        id: Option<u64>,
        error: String,
    },
}

/// Something that happened on the server, sent to every client it concerns.
#[derive(Clone, Debug, Serialize, TS)]
#[serde(tag = "event", content = "payload", rename_all = "kebab-case")]
#[ts(export, export_to = "socket.ts")]
pub enum ServerEvent {
    DataChanged {
        topics: Vec<ChangeTopic>,
    },
    /// Whether this client controls a process it subscribes to.
    TerminalControl(ControlChange),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "socket.ts")]
pub struct ControlChange {
    pub process_id: String,
    pub controlling: bool,
}
