//! Core UI state enums and projected workbench records.

use patterm_protocol::conversation::{MessageKind, Role};
use patterm_protocol::projects::ProjectKind;
use patterm_protocol::status_labels::StatusLabelColor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Conversation,
    Terminal,
    Diff,
    Figure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MobileScreen {
    Home,
    Detail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnState {
    Demo,
    Connecting,
    Live,
    AuthRequired,
    Disconnected,
}

#[derive(Clone, Debug)]
pub struct ProjectEntry {
    pub id: String,
    pub name: String,
    pub path: String,
    pub kind: ProjectKind,
    pub host: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SessionEntry {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub process_id: String,
    pub status: String,
    pub activity: String,
    pub harness: String,
    pub model: Option<String>,
    pub host: Option<String>,
    /// The label pinned on a running agent, such as "Waiting for review".
    pub status_label: Option<StatusLabelEntry>,
    /// What an agent waiting on the user asks, in one line.
    pub asking: Option<String>,
    /// The summary of a close request the agent is waiting on.
    pub close_request: Option<String>,
    /// The agent is snoozed until its next message.
    pub snoozed: bool,
}

/// A status label as a session row shows it.
#[derive(Clone, Debug)]
pub struct StatusLabelEntry {
    pub name: String,
    pub color: StatusLabelColor,
}

/// A bot shown in the mobile Bots tab and picker. `session_id` and
/// `process_id` are the live hooks `rune-w1-bots` plugs into.
#[derive(Clone, Debug)]
pub struct BotEntry {
    pub id: String,
    pub name: String,
    pub project_id: String,
    pub project_name: String,
    pub session_id: Option<String>,
    pub process_id: Option<String>,
    pub harness: String,
    pub model: Option<String>,
    pub host: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ProcessEntry {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub command: String,
    pub status: String,
    pub activity: String,
    pub pty_process_id: String,
    pub worktree_id: Option<String>,
    pub host: Option<String>,
}

#[derive(Clone, Debug)]
pub struct WorktreeEntry {
    pub id: String,
    pub project_id: String,
    pub branch: String,
    pub path: String,
    pub host: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ChatRow {
    pub id: String,
    pub role: Role,
    pub kind: MessageKind,
    pub title: Option<String>,
    pub text: String,
    pub tool_name: Option<String>,
    pub tool_target: Option<String>,
    pub tool_command: Option<String>,
    pub tool_failed: bool,
    pub streaming: bool,
}
