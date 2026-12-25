//! Messages on the `/api/events` WebSocket. Requests that need ordering or
//! control ownership go over it; everything else is HTTP.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::changes::ChangeTopic;

/// A request from the client. `id` comes back on its reply.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "socket.ts")]
pub struct SocketRequest {
    #[ts(type = "number")]
    pub id: u64,
    pub channel: String,
    #[serde(default)]
    #[ts(optional, type = "unknown")]
    pub args: Value,
}

/// The reply to one request: its result, or an error to show.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export_to = "socket.ts")]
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
#[ts(export_to = "socket.ts")]
pub enum ServerEvent {
    DataChanged {
        topics: Vec<ChangeTopic>,
    },
    /// Quit stopped Patterm; clients say so until it starts again.
    ApplicationStopped,
    /// One workbench change, for every client.
    WorkbenchPatch(Box<crate::workbench::WorkbenchPatch>),
    /// Whether this client controls a process it subscribes to.
    TerminalControl(ControlChange),
    /// A terminal's mouse reporting changed. Sent to its subscribers.
    TerminalLifecycle(TerminalMouseMode),
    /// A terminal's screen was too large to send, so the host stopped
    /// streaming it. Sent to its subscribers, which subscribe again to retry.
    #[serde(rename = "terminal-lifecycle")]
    TerminalStreamFailed(TerminalStreamFailed),
    /// Text a terminal program copied (OSC 52). Sent only to the client
    /// controlling the terminal, since it acts on that person's clipboard.
    TerminalClientRequest(TerminalClipboard),
    /// An Integrated agent's conversation changed. Sent to its subscribers.
    ConversationEvents(crate::agents::ConversationEvents),
    /// Notification records changed. Clients update badges and show toasts.
    NotificationsChanged(Box<crate::notifications::NotificationChange>),
    /// A bot's session, voice call or Focus mode changed.
    AssistantEvent(crate::bots::BotEvent),
    /// PCM output from a shell voice call, sent to its controlling client.
    VoiceAudio(VoiceAudio),
}

/// One PCM chunk returned to the shell's voice call.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "socket.ts")]
pub struct VoiceAudio {
    pub call_id: String,
    /// Base64 PCM16.
    pub data: String,
    pub sample_rate: u32,
    pub num_channels: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub samples_per_channel: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "socket.ts")]
pub struct ControlChange {
    pub process_id: String,
    pub controlling: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "socket.ts")]
pub struct TerminalMouseMode {
    pub process_id: String,
    /// Always `mouse_mode`.
    pub event: String,
    pub mouse: MouseReporting,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "socket.ts")]
pub struct TerminalStreamFailed {
    pub process_id: String,
    /// Always `stream_failed`.
    pub event: String,
    pub message: String,
}

/// Which mouse events the terminal program asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "socket.ts")]
pub struct MouseReporting {
    pub click: bool,
    pub drag: bool,
    pub motion: bool,
    pub sgr: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "socket.ts")]
pub struct TerminalClipboard {
    pub process_id: String,
    /// Always `clipboard`.
    pub kind: String,
    pub text: String,
}
