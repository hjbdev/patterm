//! Core UI state enums and projected workbench records.

use patterm_protocol::conversation::{MessageKind, Role};
use patterm_protocol::projects::ProjectKind;
use patterm_protocol::snooze::AgentSnooze;
use patterm_protocol::status_labels::StatusLabelColor;
use patterm_protocol::workbench::CloseRequestDto;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Conversation,
    Bots,
    Terminal,
    Diff,
    Figure,
    ProjectPages,
    /// The `NewConversation` hero launcher (HarnessFan + hero composer + target pickers).
    NewConversation,
    Settings,
    Routines,
    Usage,
}

impl Tab {
    /// Settings, Usage and Routines open as full-screen pages without the rail or sidebar
    /// (`WorkbenchLayout.vue` `showStandalonePage`).
    pub fn is_standalone(self) -> bool {
        matches!(self, Self::Settings | Self::Usage | Self::Routines)
    }

    /// The standalone page's header title.
    pub fn standalone_title(self) -> &'static str {
        match self {
            Self::Settings => "Settings",
            Self::Usage => "Usage",
            Self::Routines => "Automations",
            _ => "",
        }
    }
}

/// What the desktop sidebar shows, chosen in the mode rail (`sidebarMode.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarMode {
    /// Every project's agents, grouped by day (All agents).
    Threads,
    Bots,
    /// The active project's home: switcher, page links and its threads.
    Projects,
}

impl SidebarMode {
    pub const ALL: [Self; 3] = [Self::Threads, Self::Bots, Self::Projects];

    pub fn label(self) -> &'static str {
        match self {
            Self::Threads => "Threads",
            Self::Bots => "Bots",
            Self::Projects => "Projects",
        }
    }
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
    /// The agent asked to be closed and awaits the owner's answer.
    pub close_request: Option<CloseRequestDto>,
    /// Snoozed until its next message, or woken with a reminder still to dismiss.
    pub snooze: Option<AgentSnooze>,
    /// The session of the agent that spawned this one (`SessionDto.parent_id`).
    pub parent_id: Option<String>,
    /// When the process last changed activity, status or name (`SessionDto.activity_at`),
    /// falling back to `started_at`; drives All agents day grouping.
    pub activity_at: Option<String>,
    /// One line from the latest automatic recap (`ContextHeader.vue` goal line).
    pub goal: Option<String>,
}

impl SessionEntry {
    pub fn is_snoozed(&self) -> bool {
        self.snooze
            .as_ref()
            .is_some_and(|s| s.snoozed_at.is_some())
    }
}

/// A status label as a session row shows it.
#[derive(Clone, Debug)]
pub struct StatusLabelEntry {
    pub name: String,
    pub color: StatusLabelColor,
}

/// A bot entry projected from workbench for mobile shell compatibility.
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
    /// The agent process that started this command (`Process.parent_process_id`), whose
    /// sidebar family row shows its server badge.
    pub owner_process_id: Option<String>,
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
    /// True when the bot is pinned to the left mode rail (`SidebarModeRail.vue`).
    pub pinned: bool,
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

impl Default for ChatRow {
    fn default() -> Self {
        Self {
            id: String::new(),
            role: Role::Assistant,
            kind: MessageKind::Text,
            title: None,
            text: String::new(),
            tool_name: None,
            tool_target: None,
            tool_command: None,
            tool_failed: false,
            streaming: false,
        }
    }
}
