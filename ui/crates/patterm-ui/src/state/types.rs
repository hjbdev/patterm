//! Core UI state enums and projected workbench records.

use patterm_protocol::conversation::{MessageKind, Role};
use patterm_protocol::projects::ProjectKind;
use patterm_protocol::snooze::AgentSnooze;
use patterm_protocol::workbench::CloseRequestDto;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Conversation,
    Bots,
    Terminal,
    Diff,
    Figure,
    ProjectPages,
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
    /// The agent asked to be closed and awaits the owner's answer.
    pub close_request: Option<CloseRequestDto>,
    /// Snoozed until its next message, or woken with a reminder still to dismiss.
    pub snooze: Option<AgentSnooze>,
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

/// A bot (or the built-in assistant) as the Bots tab and pickers show it.
#[derive(Clone, Debug)]
pub struct BotItem {
    pub id: String,
    pub name: String,
    /// The paired host that owns a remote bot; absent for this host's own.
    pub host: Option<String>,
    pub harness: String,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    /// True for the built-in assistant, which reaches every project.
    pub assistant: bool,
    pub enabled: bool,
    /// A paired host's bot, listed here but set up there.
    pub remote: bool,
    /// A short purview label such as `All projects` or `3 projects`.
    pub scope_label: String,
    /// The assistant, and any bot with `all` purview, works across projects.
    pub cross_project: bool,
    /// Deterministic avatar tint index (0..6).
    pub accent: usize,
    /// The letter shown in the avatar badge.
    pub initial: String,
    /// The bot's live session process, when it is running.
    pub process_id: Option<String>,
    pub session_id: Option<String>,
    /// `idle`, `working`, `permission`, `question`, `error` or `dead`.
    pub activity: String,
}

/// A bot/assistant session projected from the hidden `bots` and `assistant`
/// workbench projects, which never list beside regular projects.
#[derive(Clone, Debug)]
pub struct BotSessionEntry {
    pub id: String,
    pub project_id: String,
    pub bot_id: Option<String>,
    pub process_id: String,
    pub title: String,
    pub status: String,
    pub activity: String,
    pub harness: String,
    pub model: Option<String>,
    pub host: Option<String>,
    pub exited: bool,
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
