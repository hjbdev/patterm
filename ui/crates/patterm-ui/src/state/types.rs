//! Core UI state enums and projected workbench records.

use crate::activity::AgentActivity;
use patterm_protocol::conversation::{MessageKind, NoticeLevel, Role, Task, TaskStatus};
use patterm_protocol::projects::ProjectKind;
use patterm_protocol::sandboxes::{SessionPlacement, SessionSandboxSummary};
use patterm_protocol::snooze::AgentSnooze;
use patterm_protocol::status_labels::StatusLabelColor;
use patterm_protocol::tool_family::ToolFamily;
use patterm_protocol::workbench::CloseRequestDto;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
    Sandboxes,
    Feed,
}

impl Tab {
    /// Settings, Usage, Sandboxes, Routines and the Feed open as full-screen pages without the
    /// rail or sidebar (`WorkbenchLayout.vue` `showStandalonePage`); the Feed keeps the rail.
    pub fn is_standalone(self) -> bool {
        matches!(
            self,
            Self::Settings | Self::Usage | Self::Sandboxes | Self::Routines | Self::Feed
        )
    }

    /// The standalone page's header title.
    pub fn standalone_title(self) -> &'static str {
        match self {
            Self::Settings => "Settings",
            Self::Usage => "Usage",
            Self::Sandboxes => "Sandboxes",
            Self::Routines => "Automations",
            Self::Feed => "Feed",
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

/// Whether Patterm itself was quit, which stops the server and everything it ran.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Quit {
    #[default]
    No,
    /// This client asked and is waiting for the server to finish.
    Stopping,
    /// The server said it stopped. It holds until the server answers again.
    Stopped,
}

#[derive(Clone, Debug)]
pub struct ProjectEntry {
    pub id: String,
    pub name: String,
    pub path: String,
    pub kind: ProjectKind,
    pub host: Option<String>,
    /// The paired host's permanent id for a project owned by a paired host.
    pub host_id: Option<String>,
    /// Paired hosts' projects linked to this project, whose records it shows.
    pub remotes: Vec<RemoteProjectEntry>,
    /// An image data URL (`Project.logo`), or none for the monogram.
    pub logo: Option<String>,
}

/// A paired host's project linked to one of this host's (`RemoteProject`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteProjectEntry {
    pub host: String,
    pub host_id: Option<String>,
    /// Qualified with the host's name.
    pub project_id: String,
}

/// Where a new conversation can launch: this host's project, a linked project on a paired
/// host, or a project owned by a paired host. `project_id` is the local owning project whose
/// draft, worktrees and navigation own the launch; `target_project_id` is what the launch
/// request names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchTarget {
    pub project_id: String,
    pub target_project_id: String,
    pub host: Option<String>,
    pub host_id: Option<String>,
}

/// The explicit target a launch surface chose, pinned to the paired host's permanent id so
/// a re-paired host reusing the same name cannot receive it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchTargetPin {
    pub target_project_id: String,
    pub host: Option<String>,
    pub host_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SessionEntry {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub process_id: String,
    pub status: String,
    pub activity: AgentActivity,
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
    /// Harness-owned children of this session, for family navigation only. Only tasks
    /// carrying `native_agent` are listed; shells and jobs stay on the task shelf.
    pub native_agents: Vec<Task>,
    /// When the process last changed activity, status or name (`SessionDto.activity_at`),
    /// falling back to `started_at`; drives All agents day grouping.
    pub activity_at: Option<String>,
    /// One line from the latest automatic recap (`ContextHeader.vue` goal line).
    pub goal: Option<String>,
    /// Where this session runs (`Local` or `Sandbox`). Immutable once created.
    pub placement: SessionPlacement,
    /// Compact sandbox lifecycle summary when `placement == SessionPlacement::Sandbox`.
    pub sandbox: Option<SessionSandboxSummary>,
}

impl SessionEntry {
    pub fn is_snoozed(&self) -> bool {
        self.snooze.as_ref().is_some_and(|s| s.snoozed_at.is_some())
            && !super::conversation::session_ended(&self.status)
    }

    /// Real native children of this session, in the order the workbench sends them.
    pub fn native_tasks(&self) -> impl Iterator<Item = &Task> {
        self.native_agents.iter().filter(|task| task.native_agent.is_some())
    }

    /// Top-level native children: no native parent, or a parent absent from this session.
    pub fn native_root_tasks(&self) -> Vec<&Task> {
        let ids: std::collections::HashSet<&str> =
            self.native_tasks().map(|task| task.id.as_str()).collect();
        let mut seen = std::collections::HashSet::new();
        self.native_tasks()
            .filter(|task| {
                let parent =
                    task.native_agent.as_ref().and_then(|agent| agent.parent_native_id.as_deref());
                let root =
                    parent.is_none_or(|parent| parent == task.id.as_str() || !ids.contains(parent));
                root && seen.insert(task.id.as_str())
            })
            .collect()
    }

    /// Direct native children of one native child.
    pub fn native_children_of(&self, parent_native_id: &str) -> Vec<&Task> {
        let mut seen = std::collections::HashSet::new();
        self.native_tasks()
            .filter(|task| {
                task.id.as_str() != parent_native_id
                    && task
                        .native_agent
                        .as_ref()
                        .and_then(|agent| agent.parent_native_id.as_deref())
                        == Some(parent_native_id)
                    && seen.insert(task.id.as_str())
            })
            .collect()
    }

    /// Every native child below one native child, depth first.
    pub fn native_descendants_of(&self, parent_native_id: &str) -> Vec<&Task> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        self.collect_native_descendants(Some(parent_native_id), &mut seen, &mut out);
        out
    }

    fn collect_native_descendants<'a>(
        &'a self,
        parent_native_id: Option<&str>,
        seen: &mut std::collections::HashSet<&'a str>,
        out: &mut Vec<&'a Task>,
    ) {
        for task in self.native_tasks() {
            let matches =
                task.native_agent.as_ref().and_then(|agent| agent.parent_native_id.as_deref())
                    == parent_native_id;
            if matches && seen.insert(task.id.as_str()) {
                out.push(task);
                self.collect_native_descendants(Some(task.id.as_str()), seen, out);
            }
        }
    }
}

/// The activity indicator a native child row shows for its task status.
pub fn native_task_activity(task: &Task) -> AgentActivity {
    match task.status {
        TaskStatus::Running | TaskStatus::Pending | TaskStatus::Paused => AgentActivity::Working,
        TaskStatus::Failed => AgentActivity::Error,
        TaskStatus::Stopped => AgentActivity::Dead,
        TaskStatus::Completed => AgentActivity::Idle,
    }
}

/// Whether a native child is at work.
pub fn native_task_working(task: &Task) -> bool {
    matches!(
        task.status,
        TaskStatus::Running | TaskStatus::Pending | TaskStatus::Paused
    )
}

/// Whether a native child needs the user's attention (it failed).
pub fn native_task_attention(task: &Task) -> bool {
    task.status == TaskStatus::Failed
}

/// Whether a folded family keeps this native child's row on screen.
pub fn native_task_holds_row(task: &Task) -> bool {
    native_task_working(task) || native_task_attention(task)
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
    pub activity: AgentActivity,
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
    /// The bot's own hidden project, once it has had a session.
    pub project_id: Option<String>,
    pub activity: AgentActivity,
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
    pub activity: AgentActivity,
    pub harness: String,
    pub model: Option<String>,
    pub host: Option<String>,
    pub exited: bool,
}

/// Who wrote a user turn (`TranscriptProjection.ts` `TranscriptOrigin`): the user, Patterm
/// itself (timers, notifications, focus digests), or another agent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RowSender {
    #[default]
    User,
    Patterm {
        /// `Timer`, `Notifications` or `Focus digest`.
        label: String,
        /// The header detail, or else the body's first line. A timer's is its own label and
        /// how it ended.
        summary: String,
        /// The text without Patterm's header.
        body: String,
    },
    Agent {
        /// The sender's name when the header carries one, else its process ID.
        name: String,
        process_id: String,
        /// The sender's harness, when known, for its avatar glyph.
        harness: Option<String>,
        /// A report's status, such as `completed` or `failure`.
        status: Option<String>,
        /// A child's `request_close` routed to its parent.
        close_requested: bool,
        /// The text without the header or reply hint.
        body: String,
        /// The timer callback delivered with a report, as a Patterm turn's summary and body.
        timer: Option<(String, String)>,
    },
}

/// What an attachment chip on a user bubble represents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AttachmentKind {
    #[default]
    File,
    Image,
    Mention,
}

/// One attachment on a user turn (`normaliseTranscriptAttachments`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatAttachment {
    pub sha256: Option<String>,
    pub name: String,
    pub detail: Option<String>,
    pub kind: AttachmentKind,
    pub video: bool,
}

/// The source of a native Rune figure carried by a `figure_render` tool call.
#[derive(Clone, Debug, PartialEq)]
pub enum FigureSource {
    Script {
        script: String,
    },
    Template {
        name: String,
        version: Option<u32>,
        data: Value,
    },
}

/// A native `figure_render` call in a transcript row.
#[derive(Clone, Debug, PartialEq)]
pub struct FigureCreate {
    pub id: String,
    pub title: String,
    pub source: FigureSource,
    pub height: Option<i64>,
    /// The stored copy hash its reply recorded, when it was readable.
    pub sha256: Option<String>,
}

/// What kind of figure a code-mode `execute` result recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FigureKind {
    Native,
    McpApp,
    LegacyHtml,
}

/// A figure rendered by code-mode `execute`, addressed by its stored hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FigureStoredRef {
    pub id: String,
    pub sha256: String,
    pub kind: FigureKind,
}

#[derive(Clone, Debug)]
pub struct ChatRow {
    pub id: String,
    pub role: Role,
    pub kind: MessageKind,
    pub title: Option<String>,
    pub text: String,
    pub tool_name: Option<String>,
    pub tool_images: Vec<super::images::MediaItem>,
    pub tool_target: Option<String>,
    pub tool_command: Option<String>,
    pub tool_failed: bool,
    pub streaming: bool,
    /// A notice's level.
    pub level: Option<NoticeLevel>,
    /// When the row began and finished, as ISO times.
    pub created_at: Option<String>,
    pub completed_at: Option<String>,
    /// The tool row whose subagent produced this row.
    pub parent_id: Option<String>,
    /// The tool's family, when classified from a native call.
    pub tool_family: Option<ToolFamily>,
    pub tool_running: bool,
    pub tool_exit_code: Option<i64>,
    pub tool_diff_add: Option<usize>,
    pub tool_diff_del: Option<usize>,
    /// A unified diff of the call's changes.
    pub tool_patch: Option<String>,
    /// The full path behind a basename `tool_target`, shown as its tooltip.
    pub tool_full_path: Option<String>,
    /// Pretty-printed arguments, shown when nothing else was captured.
    pub tool_args_json: Option<String>,
    /// A call's error when it differs from its output.
    pub tool_error: Option<String>,
    /// A plan-mode handoff's plan.
    pub tool_plan: Option<String>,
    /// A native duration in milliseconds, which wins over the row's times.
    pub tool_duration_ms: Option<i64>,
    /// Extra arguments for the meta strip, such as `lines 1-40`.
    pub tool_args: Vec<String>,
    pub tool_server: Option<String>,
    /// What an opened call to one of Patterm's own tools shows.
    pub tool_view: Option<Vec<super::patterm_tool_view::ToolSection>>,
    /// Nested subagent steps, when known up front.
    pub tool_steps: usize,
    pub is_notify_user: bool,
    pub notify_urgent: bool,
    pub notify_routed: bool,
    /// A `notify_user` request's message.
    pub notify_message: String,
    pub is_subagent: bool,
    pub is_quiet_memory: bool,
    /// A native figure created by this `figure_render` row.
    pub figure: Option<FigureCreate>,
    pub html_figure_id: Option<String>,
    /// Figures rendered inside a code-mode `execute` row.
    pub execute_figures: Vec<FigureStoredRef>,
    /// Who wrote a user turn.
    pub sender: RowSender,
    pub attachments: Vec<ChatAttachment>,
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
            tool_images: Vec::new(),
            tool_target: None,
            tool_command: None,
            tool_failed: false,
            streaming: false,
            level: None,
            created_at: None,
            completed_at: None,
            parent_id: None,
            tool_family: None,
            tool_running: false,
            tool_exit_code: None,
            tool_diff_add: None,
            tool_diff_del: None,
            tool_patch: None,
            tool_full_path: None,
            tool_args_json: None,
            tool_error: None,
            tool_plan: None,
            tool_duration_ms: None,
            tool_args: Vec::new(),
            tool_server: None,
            tool_view: None,
            tool_steps: 0,
            is_notify_user: false,
            notify_urgent: false,
            notify_routed: false,
            notify_message: String::new(),
            is_subagent: false,
            is_quiet_memory: false,
            figure: None,
            html_figure_id: None,
            execute_figures: Vec::new(),
            sender: RowSender::User,
            attachments: Vec::new(),
        }
    }
}
