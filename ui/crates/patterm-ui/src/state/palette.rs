//! Wave 2 navigation state: the `CommandPalette` (`Cmd+K`), the `NewConversation` hero
//! launcher, the sidebar's view toggles (Needs you, All agents, family folding), and the
//! `ContextHeader` chip popovers.
//!
//! Live rows come from the workbench projection plus `GET /api/commands`
//! (`patterm_protocol::palette::CommandList`); backend rows run through
//! `POST /api/commands/run` (`RunCommand`). Demo fixtures live only in [`NavUiState::demo`].

use std::collections::{HashMap, HashSet};

use patterm_protocol::context::SessionWorktree;
use patterm_protocol::conversation::Task;
use patterm_protocol::harnesses::HarnessId;
use patterm_protocol::notifications::NotificationUrgency;
use patterm_protocol::timers::{Timer, TimerKind, TimerStatus};
use patterm_protocol::workbench::ProjectWorkbench;
use rune::{Key, KeyEvent, TextEdit};
use rune_kit::ComboboxState;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::context::ProjectPageKind;
use super::harness_names::harness_label;
use super::settings::access::now_ms;
use super::shell::{Feedback, MobileSection, session_attention, session_awaiting_input};
use super::tiling::PinKind;
use super::types::{Quit, SessionEntry, native_task_attention, native_task_working};
use super::{AppState, ConnState, MobileScreen, Tab, url_encode_component};
use crate::activity::AgentActivity;
use crate::net::NetCommand;

mod paired_commands;
mod search;

pub use search::PALETTE_SEARCH_ID;

/// Request IDs this module owns on the shared `RpcReply` channel.
pub const PALETTE_LIST_ID: &str = "palette_commands:";
pub const PALETTE_RUN_ID: &str = "palette_run";
pub const PALETTE_RENAME_ID: &str = "palette_rename:";
pub const PALETTE_QUIT_ID: &str = "palette_quit";

const QUIT_COMMAND: &str = "renderer:quit";
/// Quit stops the server even with nothing running, so it always asks.
const QUIT_WITH_NOTHING_RUNNING: &str =
    "This stops the Patterm server on its machine. No agents or commands are running.";
const RESTART_AGENTS_COMMAND: &str = "app:restart-agents";

/// A `patterm_protocol::palette::Command` as the client reads it back (the protocol type is
/// serialise-only on the server).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServerCommand {
    pub id: String,
    pub label: String,
    pub hint: Option<String>,
    pub confirmation: Option<String>,
    pub confirm_verb: Option<String>,
    /// `current`, `agent`, `process`, `create`, `navigation`, `worktree`, `project`, `app`.
    pub group: String,
    /// `backend`, `navigate`, `renderer`, `page`.
    pub kind: String,
    /// The value a row's page takes (`CommandInputDescriptor`).
    pub input: Option<ServerInput>,
    pub target: Option<ServerTarget>,
    pub primary: Option<String>,
    /// Further actions for the row, opened with Tab (`Command.actions`).
    pub actions: Vec<ServerCommand>,
    /// Listed only once the user types, such as one row per preset (`searchOnly`).
    pub search_only: bool,
    pub result: Option<Value>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServerInput {
    /// `text`, `process-form`, `project-form` or `timer-form`.
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    pub placeholder: Option<String>,
    /// The value the page starts from, such as a process's current name.
    pub value: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServerTarget {
    pub kind: String,
    pub project_id: String,
    pub process_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct ServerCommandList {
    #[serde(default)]
    commands: Vec<ServerCommand>,
}

/// The palette's sections, ordered as `SECTION_TITLES` in `lib/commandPalette.ts`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PaletteSection {
    Current,
    Create,
    Navigation,
    Agents,
    Processes,
    Worktrees,
    Projects,
    App,
    /// Agents and conversations found by their content, after everything else.
    Search,
}

impl PaletteSection {
    fn from_group(group: &str) -> Self {
        match group {
            "current" => Self::Current,
            "create" => Self::Create,
            "agent" => Self::Agents,
            "process" => Self::Processes,
            "worktree" => Self::Worktrees,
            "project" => Self::Projects,
            "app" => Self::App,
            _ => Self::Navigation,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Current => "Current",
            Self::Create => "Create",
            Self::Navigation => "Go to",
            Self::Agents => "Agents",
            Self::Processes => "Processes",
            Self::Worktrees => "Worktrees",
            Self::Projects => "Projects",
            Self::App => "Patterm",
            Self::Search => "Search",
        }
    }
}

/// The leading glyph of a palette row (mapped to `ds::icons` in the view).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteGlyph {
    Harness(String),
    Status(String),
    Stop,
    NewConversation,
    Review,
    SessionContext,
    Rocket,
    Todo,
    Scratchpad,
    Worktree,
    History,
    Media,
    Folder,
    Terminal,
    GoTo,
    Arrow,
    /// A native selector of the open conversation, by selector ID (`SELECTOR_ICONS`).
    Selector(String),
    Rename,
    Copy,
    Close,
    Settings,
    Feed,
    Usage,
    Sandboxes,
    Routines,
    Timer,
    Pause,
    Resume,
    Restart,
    Quit,
    /// Plain choices, such as models, leave out the icon column.
    None,
}

/// What Enter does on a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteAction {
    NewConversation,
    NewProject,
    StopResponse,
    ReviewChanges,
    ToggleSessionContext,
    ProjectPage(ProjectPageKind),
    GotoSession(String),
    /// Open a harness-owned native child in the conversation area. The managed parent
    /// session stays active.
    GotoNativeAgent {
        session_id: String,
        task_id: String,
    },
    GotoProject(String),
    /// A saved conversation, at a message if the search matched one.
    OpenHistory {
        project: Option<String>,
        conversation: String,
        message: Option<String>,
    },
    GotoTerminal(String),
    /// Drill into one of the open conversation's selectors.
    OpenSelector {
        id: String,
        label: String,
    },
    /// Apply a selector choice through `patterm:agent:configure`.
    Configure {
        selector: String,
        value: String,
    },
    /// Drill into the rename entry page.
    OpenRename,
    /// Rename the open agent to the entry page's text.
    RenameAgent,
    /// Drill into the open agent's subagents.
    OpenSubagents,
    /// Drill into every project's timers.
    OpenTimers,
    /// Copy text, such as the process ID, to the clipboard.
    Copy(String),
    /// Open the close confirmation for a session.
    CloseAgent(String),
    /// A backend row from `GET /api/commands`, run with `POST /api/commands/run`.
    Server {
        id: String,
        confirmation: Option<String>,
    },
    /// Open Settings, Usage, Sandboxes, or Scheduled.
    OpenSettings,
    OpenFeed,
    OpenUsage,
    OpenSandboxes,
    OpenRoutines,
    /// Drill into the launch page and its harness, preset and worktree choices.
    OpenLaunch,
    OpenLaunchField(PaletteLaunchField),
    ChooseTarget(String),
    ChooseHarness(HarnessId),
    ChoosePreset(usize),
    ChooseWorktree(Option<String>),
    ChoosePlacement(patterm_protocol::sandboxes::SessionPlacement),
    /// Launch with the page's choices and its input as the first message.
    LaunchAgent,
    /// Drill into the project's saved conversations.
    OpenConversations,
    /// Resume a saved conversation in a new agent.
    ResumeConversation(String),
    /// Choose the host filter for saved conversations (empty is all hosts).
    ChooseConversationHost(String),
    /// Show the host filter choices for saved conversations.
    OpenConversationHosts,
    /// Retry loading one host's saved conversations.
    RetryConversations(String),
    /// Fetch the next page of recent conversations from each host.
    LoadMoreConversations,
    /// Resume the open agent's conversation in a new process.
    RestartAgent,
    /// Open the conversation handoff modal for the active agent.
    HandoffAgent,
    /// Drill into a row's further actions (`Command.actions`).
    OpenActions {
        command: String,
        title: String,
    },
    /// Drill into a page that takes a value, such as a new process's command.
    OpenEntry(PaletteEntry),
    /// Run the entry page's command with the input's text.
    SubmitEntry,
    /// Run a process entry that relaunches on exit.
    SubmitEntryRestart,
    /// A duration preset on the timer page, such as `5m`.
    TimerPreset(String),
}

/// A page that holds a value instead of a filter (`PalettePage.entry`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteEntry {
    /// The command the page runs, such as `process:rename:process_7`.
    pub command: String,
    pub title: String,
    pub placeholder: String,
    pub kind: PaletteEntryKind,
    /// The value the input starts from, selected so typing replaces it.
    pub value: String,
}

/// What kind of value an entry page takes (`CommandInputDescriptor.type`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaletteEntryKind {
    /// A name, path or other plain text.
    #[default]
    Text,
    /// A command line (`process-form`).
    Process,
    /// A duration and an optional message (`timer-form`).
    Timer,
    /// A new project todo.
    Todo,
    /// A new project scratchpad.
    Scratchpad,
}

impl PaletteEntry {
    /// The footer's `↵ …` label and the empty row's leading verb.
    pub fn verb(&self) -> &'static str {
        match self.kind {
            PaletteEntryKind::Process => "Run",
            PaletteEntryKind::Timer => "Set timer",
            PaletteEntryKind::Todo | PaletteEntryKind::Scratchpad => "Create",
            PaletteEntryKind::Text => {
                if self.command.starts_with("process:rename:") {
                    "Rename"
                } else if self.command.starts_with("worktree:create") {
                    "Create"
                } else if self.command.starts_with("worktree:link") {
                    "Link"
                } else if self.command.starts_with("project:create") {
                    "Add"
                } else {
                    "Select"
                }
            }
        }
    }

    /// What the page says when Enter is pressed with an empty input.
    fn required_error(&self) -> &'static str {
        match self.kind {
            PaletteEntryKind::Process => "Type a command to run.",
            PaletteEntryKind::Timer => "Enter a duration like 30s, 5m, or 1h.",
            PaletteEntryKind::Todo => "Type a title.",
            PaletteEntryKind::Scratchpad => "Type a title.",
            PaletteEntryKind::Text if self.command.starts_with("process:rename:") => "Type a name.",
            PaletteEntryKind::Text if self.command.starts_with("worktree:create") => {
                "Type a name for the worktree."
            }
            PaletteEntryKind::Text if self.command.starts_with("worktree:link") => {
                "Type the path of the worktree."
            }
            PaletteEntryKind::Text if self.command.starts_with("project:create") => {
                "Type the path of the project."
            }
            PaletteEntryKind::Text => "Type a value.",
        }
    }
}

/// The setting a launch page drills into (`Launch agent…`'s Agent, Preset and Runs in).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteLaunchField {
    Target,
    Placement,
    Harness,
    Preset,
    Worktree,
}

impl PaletteLaunchField {
    pub fn title(self) -> &'static str {
        match self {
            Self::Target => "Target",
            Self::Placement => "Run on",
            Self::Harness => "Agent",
            Self::Preset => "Preset",
            Self::Worktree => "Runs in",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PaletteRow {
    pub id: String,
    pub label: String,
    pub hint: Option<String>,
    /// Rows for things (agents, projects) describe them under the name instead of at the right.
    pub hint_below: bool,
    pub section: PaletteSection,
    pub glyph: PaletteGlyph,
    /// Drill-in rows end with a chevron rather than an ellipsis.
    pub drills: bool,
    /// The row opens a page of further actions with Tab.
    pub actions: bool,
    /// The selected choice in a list of choices, marked with a check.
    pub current: bool,
    /// What Enter does on a row named after something, such as Switch (`Command.primary`).
    pub primary: Option<String>,
    /// The confirmation line shown while the row is armed (`confirmation` + `confirmVerb`).
    pub confirmation: Option<String>,
    pub action: PaletteAction,
}

/// Pages set settings and destructive actions apart from the rest (`actionCluster`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteCluster {
    Main,
    Settings,
    Danger,
}

impl PaletteRow {
    pub fn cluster(&self) -> PaletteCluster {
        match self.action {
            PaletteAction::OpenSelector { .. } | PaletteAction::OpenLaunchField(_) => {
                PaletteCluster::Settings
            }
            PaletteAction::CloseAgent(_) => PaletteCluster::Danger,
            PaletteAction::Server { .. }
                if self.id.starts_with("process:close")
                    || self.id.starts_with("worktree:abandon")
                    || self.id.starts_with("timer:cancel") =>
            {
                PaletteCluster::Danger
            }
            _ => PaletteCluster::Main,
        }
    }
}

/// The page the palette has drilled into (`pages` in `CommandPalette.vue`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PalettePage {
    Root,
    /// One selector's choices, such as the models.
    Selector {
        id: String,
        label: String,
    },
    /// The rename entry: the query holds the new name.
    Rename,
    /// The open agent's direct subagents.
    Subagents,
    /// Every project's timers, soonest first.
    Timers,
    /// `Launch agent…`: the launch and the settings it uses.
    Launch,
    /// One launch setting's choices.
    LaunchField(PaletteLaunchField),
    /// The open project's saved conversations.
    Conversations,
    /// Host filter choices for the saved-conversation page.
    ConversationHosts,
    /// A row's further actions, found by its command ID.
    Actions {
        command: String,
        title: String,
    },
    /// A command that takes a value in the input.
    Entry(PaletteEntry),
}

impl PalettePage {
    pub fn title(&self) -> &str {
        match self {
            Self::Root => "",
            Self::Selector { label, .. } => label,
            Self::Rename => "Rename agent",
            Self::Subagents => "Go to subagent",
            Self::Timers => "Timers",
            Self::Launch => "Launch agent",
            Self::LaunchField(field) => field.title(),
            Self::Conversations => "Resume conversation",
            Self::ConversationHosts => "Conversation host",
            Self::Actions { title, .. } => title,
            Self::Entry(entry) => &entry.title,
        }
    }

    /// Entry pages hold a value in the input instead of a filter.
    pub fn is_entry(&self) -> bool {
        matches!(self, Self::Rename | Self::Entry(_) | Self::Launch)
    }

    /// The footer's `↵ …` label on an entry page (`entry.verb`).
    pub fn enter_verb(&self) -> &'static str {
        match self {
            Self::Entry(entry) => entry.verb(),
            Self::Rename => "Rename",
            Self::Launch => "Launch",
            _ => "Select",
        }
    }
}

/// A rendered group of rows sharing a heading (top level only; search results are flat).
#[derive(Clone, Debug)]
pub struct PaletteGroup {
    pub title: Option<String>,
    /// `mt-1 border-t border-border/60 pt-1` above a page's later clusters.
    pub divider: bool,
    pub rows: Vec<(usize, PaletteRow)>,
}

/// A session or process rename shown locally while its server write is in flight.
struct PendingRename {
    token: u64,
    target: RenameTarget,
    previous_name: String,
    requested_name: String,
    /// The paired host name and permanent id the target belonged to when submitted.
    host: Option<String>,
    host_id: Option<String>,
    /// The server answered `{ name }`; keep the overlay until a workbench snapshot confirms it.
    acked: bool,
    /// The workbench fetch generation current at the acknowledgement. A later generation is a
    /// read issued after the ack, so even the previous name in it is authoritative.
    acked_generation: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RenameTarget {
    Session {
        session_id: String,
        process_id: String,
    },
    Process {
        process_id: String,
    },
}

/// The rename page's target, pinned when the page opens so a replaced process,
/// session or paired host under the same name cannot receive its write later.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RenameDraft {
    target: RenameTarget,
    host: Option<String>,
    host_id: Option<String>,
    /// A listed process row must still exist when submitted. Server command rows
    /// may name a process the local projection does not keep.
    known_record: bool,
}

pub struct PaletteState {
    pub open: bool,
    pub query: TextEdit,
    pub highlighted: usize,
    /// A destructive row waiting for a second Enter (`armedId` in `CommandPalette.vue`).
    pub armed: Option<String>,
    list_generation: u64,
    pub server_commands: Vec<ServerCommand>,
    pub loading: bool,
    pub error: Option<String>,
    /// The open pages, each with the query and highlight it held when it last opened a child.
    /// Empty is the catalogue (`Root`).
    pages: Vec<(PalettePage, String, usize)>,
    /// The catalogue's query and highlight, restored when its last page pops.
    root_query: String,
    root_highlighted: usize,
    /// Text a row asked to copy; the view hands it to the clipboard.
    pub pending_copy: Option<String>,
    /// The pinned target of the rename page currently open, if any.
    rename_draft: Option<RenameDraft>,
    /// The request token submitted from the rename page currently open. Replies for an
    /// older token may settle their own row but never close or edit this page's error.
    rename_attempt: Option<u64>,
    rename_seq: u64,
    pending_renames: Vec<PendingRename>,
    /// In-flight typed owner commands for paired palette rows.
    paired_commands: paired_commands::PairedCommandState,
    /// The second the timer countdowns last showed.
    timers_drawn: Option<i64>,
    search: search::PaletteSearch,
}

impl PaletteState {
    fn new() -> Self {
        Self {
            open: false,
            query: TextEdit::new(""),
            highlighted: 0,
            armed: None,
            list_generation: 0,
            server_commands: Vec::new(),
            loading: false,
            error: None,
            pages: Vec::new(),
            root_query: String::new(),
            root_highlighted: 0,
            pending_copy: None,
            rename_draft: None,
            rename_attempt: None,
            rename_seq: 0,
            pending_renames: Vec::new(),
            paired_commands: paired_commands::PairedCommandState::default(),
            timers_drawn: None,
            search: search::PaletteSearch::default(),
        }
    }

    /// The page drilled into; `Root` is the catalogue.
    pub fn page(&self) -> &PalettePage {
        self.pages.last().map(|(page, _, _)| page).unwrap_or(&PalettePage::Root)
    }

    /// The page below the open one, if any (`parentPage`).
    pub fn parent_page(&self) -> Option<&PalettePage> {
        let below = self.pages.len().checked_sub(2)?;
        Some(&self.pages[below].0)
    }

    /// Whether a page other than the catalogue is open.
    pub fn on_page(&self) -> bool {
        !self.pages.is_empty()
    }

    /// The entry page's descriptor, when it takes a value.
    pub fn entry(&self) -> Option<&PaletteEntry> {
        match self.page() {
            PalettePage::Entry(entry) => Some(entry),
            _ => None,
        }
    }
}

/// The `NewConversation` hero launcher's pickers. Harness, prompt, preset and worktree reuse
/// `ShellUiState`'s launch fields so both the dialog and the hero launch through
/// [`AppState::launch_agent`].
#[derive(Default)]
pub struct LauncherState {
    pub project_combo: ComboboxState,
    pub worktree_combo: ComboboxState,
    pub preset_combo: ComboboxState,
    pub model_combo: ComboboxState,
    pub reasoning_combo: ComboboxState,
    pub overrides: Option<super::settings::LaunchProfile>,
}

/// The `ContextHeader` chip whose popover is open, in the header's fixed chip order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextPopover {
    Worktrees,
    Links,
    Servers,
    Agents,
    Todos,
    Scratchpads,
    Secrets,
    /// The `+` chip's `w-56` "Add to this agent" list.
    Add,
}

impl ContextPopover {
    pub fn title(self) -> &'static str {
        match self {
            Self::Worktrees => "Worktrees",
            Self::Links => "Links",
            Self::Servers => "Servers",
            Self::Agents => "Agents",
            Self::Todos => "Todos",
            Self::Scratchpads => "Scratchpads",
            Self::Secrets => "Secrets",
            Self::Add => "Add to this agent",
        }
    }

    /// The element key of the chip's popover (`ctx-pop-worktrees`, …).
    pub fn key(self) -> &'static str {
        match self {
            Self::Worktrees => "ctx-pop-worktrees",
            Self::Links => "ctx-pop-links",
            Self::Servers => "ctx-pop-servers",
            Self::Agents => "ctx-pop-agents",
            Self::Todos => "ctx-pop-todos",
            Self::Scratchpads => "ctx-pop-scratchpads",
            Self::Secrets => "ctx-pop-secrets",
            Self::Add => "ctx-pop-add",
        }
    }

    /// The project page a list also has.
    pub fn page(self) -> Option<ProjectPageKind> {
        match self {
            Self::Worktrees => Some(ProjectPageKind::Worktrees),
            Self::Todos => Some(ProjectPageKind::Todos),
            Self::Scratchpads => Some(ProjectPageKind::Scratchpads),
            Self::Links | Self::Servers | Self::Agents | Self::Secrets | Self::Add => None,
        }
    }
}

/// The picker the `+` chip's list has stepped into (`ContextPicker` / `LinkAttachPopover`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddStep {
    Worktree,
    Todo,
    Scratchpad,
    Link,
}

/// One server in the agent family's Servers chip (`familyServers`): an owned process, or a
/// preview link.
#[derive(Clone, Debug)]
pub struct FamilyServer {
    pub key: String,
    pub label: String,
    pub port: Option<String>,
    /// The process's terminal, for its Logs button.
    pub pty_process_id: Option<String>,
    pub activity: Option<AgentActivity>,
    pub url: Option<String>,
}

/// A port from a command such as `pnpm dev --port 5173` or `serve :8080` (`processPort`).
pub fn command_port(command: &str) -> Option<&str> {
    let mut words = command.split_whitespace().peekable();
    while let Some(word) = words.next() {
        if matches!(word, "--port" | "-p" | "--listen")
            && let Some(next) = words.peek().filter(|w| w.chars().all(|ch| ch.is_ascii_digit()))
        {
            return Some(next);
        }
        if let Some(port) = word.strip_prefix("--port=") {
            return Some(port);
        }
        if let Some(port) = word.rsplit(':').next().filter(|p| {
            word.contains(':')
                && !p.is_empty()
                && p.len() <= 5
                && p.chars().all(|ch| ch.is_ascii_digit())
        }) {
            return Some(port);
        }
    }
    None
}

/// Sidebar list view options (`SidebarList.vue`, `SidebarViewOptions.vue`).
pub struct SidebarViewState {
    /// "Needs you" pressed: list only agents waiting on the user.
    pub only_waiting: bool,
    /// All agents across projects (Threads).
    pub all_agents: bool,
    /// Families whose subagent tree is folded.
    pub folded_families: HashSet<String>,
    /// Headings folded to their count.
    pub folded_groups: HashSet<String>,
    /// Needs you, Working and Idle under their own headings. Takes turns with Group by day.
    pub group_by_status: bool,
    /// Threads splits its list by day of last activity (`groupByDay`).
    pub group_by_day: bool,
    /// "Then by project": each day split by project (`groupByProject`); off, a day's
    /// agents mix across projects.
    pub group_by_project: bool,
    /// Leave out families that are working and not waiting on the user (`hideWorking`).
    pub hide_working: bool,
    /// Families with the most recent activity first (`sortByActivity`).
    pub sort_by_activity: bool,
    /// List snoozed agents, under a heading of their own at the end.
    pub show_snoozed: bool,
    /// List agents that bots started, and those they started in turn.
    pub show_bot_agents: bool,
    /// Those agents' sessions.
    pub(super) bot_started: HashSet<String>,
    /// Each family's status group while the list groups by status.
    pub(super) settled: HashMap<String, super::sidebar_view::SettledStatus>,
    /// The heading's view options menu is open.
    pub view_options_open: bool,
}

impl Default for SidebarViewState {
    fn default() -> Self {
        Self {
            only_waiting: false,
            all_agents: false,
            folded_families: HashSet::new(),
            folded_groups: HashSet::new(),
            group_by_status: false,
            group_by_day: true,
            group_by_project: false,
            hide_working: false,
            sort_by_activity: true,
            show_snoozed: false,
            show_bot_agents: true,
            bot_started: HashSet::new(),
            settled: HashMap::new(),
            view_options_open: false,
        }
    }
}

/// One option in the sidebar's view options menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarViewOption {
    GroupByStatus,
    GroupByDay,
    GroupByProject,
    SortByActivity,
    HideWorking,
    ShowSnoozed,
    ShowBotAgents,
}

/// A run of sidebar families under one project sub-heading; `project_id` is `None` when
/// the list doesn't split by project.
pub struct SidebarProjectGroup<'a> {
    pub project_id: Option<String>,
    pub roots: Vec<&'a SessionEntry>,
}

/// The families under one heading (none when `group` is `None`), possibly split by project.
pub struct SidebarSection<'a> {
    pub group: Option<ListGroup>,
    pub groups: Vec<SidebarProjectGroup<'a>>,
}

impl SidebarSection<'_> {
    pub fn roots(&self) -> impl Iterator<Item = &SessionEntry> {
        self.groups.iter().flat_map(|g| g.roots.iter().copied())
    }

    pub fn len(&self) -> usize {
        self.groups.iter().map(|g| g.roots.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub struct NavUiState {
    pub palette: PaletteState,
    pub launcher: LauncherState,
    pub sidebar: SidebarViewState,
    pub popover: Option<ContextPopover>,
    /// The `+` chip's list has stepped into one of its pickers.
    pub add_step: Option<AddStep>,
    /// The transcript is scrolled up from its end, so the jump-to-end button shows.
    pub transcript_far: bool,
    /// The ContextHeader goal line shows the whole recap.
    pub goal_open: bool,
    /// `+additions -deletions` per worktree, learnt from diff summaries.
    pub worktree_stats: HashMap<String, (u64, u64)>,
    /// A fixed `YYYY-MM-DD` "today" for deterministic demo snapshots.
    pub today_override: Option<String>,
    /// The notification list's Unread tab (`lastView` in `NotificationHistory.vue`); it
    /// outlives the tray closing.
    pub notifications_unread_only: bool,
    /// Mobile conversation header `⋯` actions sheet is open.
    pub agent_menu_open: bool,
    /// Single keys move between agents until Escape (`shortcuts`).
    pub navigating: bool,
}

impl NavUiState {
    /// Empty navigation state for live startup: no stats, no server rows, no fixed clock.
    pub fn live() -> Self {
        Self {
            palette: PaletteState::new(),
            launcher: LauncherState::default(),
            sidebar: SidebarViewState::default(),
            popover: None,
            add_step: None,
            transcript_far: false,
            goal_open: false,
            worktree_stats: HashMap::new(),
            today_override: None,
            notifications_unread_only: false,
            agent_menu_open: false,
            navigating: false,
        }
    }

    /// Offline fixtures: diff stats for the demo worktrees and a pinned date.
    pub fn demo() -> Self {
        let mut s = Self::live();
        s.worktree_stats.insert("wt_ctx".into(), (412, 87));
        s.worktree_stats.insert("wt_spike".into(), (96, 12));
        s.worktree_stats.insert("wt_main".into(), (31, 4));
        s.today_override = Some("2026-12-10".into());
        s.sidebar.show_snoozed = true;
        s
    }

    pub fn reset_for_live(&mut self) {
        *self = Self::live();
    }
}

/// The headings an agent list groups its families under: days in Threads, statuses, and
/// Snoozed at the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ListGroup {
    Today,
    Yesterday,
    Earlier,
    NeedsYou,
    Working,
    Idle,
    Snoozed,
}

impl ListGroup {
    pub const DAYS: [Self; 3] = [Self::Today, Self::Yesterday, Self::Earlier];
    pub const STATUSES: [Self; 3] = [Self::NeedsYou, Self::Working, Self::Idle];

    pub fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Yesterday => "Yesterday",
            Self::Earlier => "Earlier",
            Self::NeedsYou => "Needs you",
            Self::Working => "Working",
            Self::Idle => "Idle",
            Self::Snoozed => "Snoozed",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Yesterday => "yesterday",
            Self::Earlier => "earlier",
            Self::NeedsYou => "needs-you",
            Self::Working => "working",
            Self::Idle => "idle",
            Self::Snoozed => "snoozed",
        }
    }
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's `days_from_civil`).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn parse_day(s: &str) -> Option<i64> {
    if s.contains('T') {
        return super::routines::parse_iso(s).map(super::routines::local_day);
    }
    let date = s.get(..10)?;
    let mut parts = date.split('-');
    let y = parts.next()?.parse().ok()?;
    let m = parts.next()?.parse().ok()?;
    let d = parts.next()?.parse().ok()?;
    Some(days_from_civil(y, m, d))
}

fn today_days() -> Option<i64> {
    Some(super::routines::local_day(super::routines::now_secs()))
}

/// Lower is better; `None` hides the row (`rankedCommands` in `lib/commandPalette.ts`).
fn match_score(row: &PaletteRow, query: &str) -> Option<u8> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let label = row.label.to_lowercase();
    if label.starts_with(&q) {
        return Some(0);
    }
    // Looking for something else, such as "stop" or "agents", must not offer to stop it all.
    if row.id == QUIT_COMMAND {
        return None;
    }
    if label.split(|c: char| !c.is_alphanumeric()).any(|word| word.starts_with(&q)) {
        return Some(1);
    }
    if label.contains(&q) {
        return Some(2);
    }
    if row.hint.as_deref().is_some_and(|h| h.to_lowercase().contains(&q)) {
        return Some(3);
    }
    let mut chars = label.chars();
    q.chars()
        .filter(|c| !c.is_whitespace())
        .all(|qc| chars.any(|lc| lc == qc))
        .then_some(4)
}

fn session_subject(sess: &SessionEntry) -> String {
    let state = if session_awaiting_input(sess) {
        "Needs you"
    } else {
        match sess.activity {
            activity if activity.is_working() => "Working",
            AgentActivity::Error => "Failed",
            _ => "Idle",
        }
    };
    format!("{} · {state}", harness_label(&sess.harness))
}

/// A native child row's detail: its owner's provider and the child's own task state.
fn native_subject(owner: &SessionEntry, task: &Task) -> String {
    format!(
        "{} · {} · Read only",
        harness_label(&owner.harness),
        super::conversation::task_status_label(task.status)
    )
}

/// A direct subagent of the open managed session, either a Patterm session or a native child.
enum PaletteSubagent<'a> {
    Session(&'a SessionEntry),
    Native {
        owner: &'a SessionEntry,
        task: &'a Task,
    },
}

impl PaletteSubagent<'_> {
    fn row_id(&self) -> String {
        match self {
            Self::Session(child) => format!("goto:{}", child.id),
            Self::Native { owner, task } => {
                format!("goto-native:{}:{}", owner.id, task.id)
            }
        }
    }

    fn title(&self) -> String {
        match self {
            Self::Session(child) => child.title.clone(),
            Self::Native { task, .. } => task.label.clone(),
        }
    }

    fn subject(&self) -> String {
        match self {
            Self::Session(child) => session_subject(child),
            Self::Native { owner, task } => native_subject(owner, task),
        }
    }

    fn harness(&self) -> String {
        match self {
            Self::Session(child) => child.harness.clone(),
            Self::Native { owner, .. } => owner.harness.clone(),
        }
    }

    fn action(&self) -> PaletteAction {
        match self {
            Self::Session(child) => PaletteAction::GotoSession(child.id.clone()),
            Self::Native { owner, task } => PaletteAction::GotoNativeAgent {
                session_id: owner.id.clone(),
                task_id: task.id.clone(),
            },
        }
    }
}

/// The armed row's line: the server's confirmation, then how to finish it.
fn palette_confirmation_text(text: &str, verb: Option<&str>) -> String {
    format!(
        "{text} Press Enter again to {}. Esc to cancel.",
        verb.unwrap_or("confirm")
    )
}

/// The page a server row's `input` describes (`entryCommands` in `CommandPalette.vue`).
fn palette_entry(input: &ServerInput, id: &str, label: &str) -> PaletteEntry {
    let kind = match input.kind.as_str() {
        "process-form" => PaletteEntryKind::Process,
        "timer-form" => PaletteEntryKind::Timer,
        _ => PaletteEntryKind::Text,
    };
    let title = if input.title.trim().is_empty() {
        label.trim_end_matches('…').trim().to_owned()
    } else {
        input.title.clone()
    };
    let placeholder = input.placeholder.clone().unwrap_or_else(|| {
        match kind {
            PaletteEntryKind::Process => "Command, like pnpm run dev",
            PaletteEntryKind::Timer => "Duration and message, like 10m check the build",
            _ => "Type a value…",
        }
        .to_owned()
    });
    PaletteEntry {
        command: id.to_owned(),
        title,
        placeholder,
        kind,
        value: input.value.clone().unwrap_or_default(),
    }
}

/// The timer page's preset durations, as `CommandPalette.vue` lists them.
const TIMER_PRESETS: [(&str, &str); 5] = [
    ("30s", "30 seconds"),
    ("1m", "1 minute"),
    ("5m", "5 minutes"),
    ("15m", "15 minutes"),
    ("1h", "1 hour"),
];

/// Durations such as `30s`, `5m`, `1.5h` or `250ms`; a bare number is seconds
/// (`parseDurationSeconds`).
fn parse_duration_seconds(value: &str) -> Option<f64> {
    let value = value.trim().to_ascii_lowercase();
    let (amount, unit) = match value.find(|c: char| !c.is_ascii_digit() && c != '.') {
        Some(at) => (&value[..at], &value[at..]),
        None => (value.as_str(), ""),
    };
    let amount: f64 = amount.parse().ok()?;
    if !amount.is_finite() {
        return None;
    }
    match unit.trim() {
        "" | "s" => Some(amount),
        "ms" => Some(amount / 1000.0),
        "m" => Some(amount * 60.0),
        "h" => Some(amount * 60.0 * 60.0),
        _ => None,
    }
}

/// Durations in words, such as `1 hour 30 minutes` (`describeDuration`).
fn describe_duration(seconds: f64) -> String {
    let total = seconds.ceil().max(1.0) as u64;
    let parts = [
        (total / 3600, "hour"),
        ((total % 3600) / 60, "minute"),
        (total % 60, "second"),
    ];
    parts
        .into_iter()
        .filter(|(amount, _)| *amount > 0)
        .map(|(amount, unit)| format!("{amount} {unit}{}", if amount == 1 { "" } else { "s" }))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `timerLabel`: its own label, else what it waits for.
fn timer_label(timer: &Timer) -> String {
    timer.label.clone().unwrap_or_else(|| {
        match timer.kind {
            TimerKind::Delay => "Timer",
            TimerKind::IdleAny => "When any is idle",
            TimerKind::IdleAll => "When all are idle",
            TimerKind::ReportAny => "When any reports",
            TimerKind::ReportAll => "When all report",
            TimerKind::Output => "Watching output",
        }
        .into()
    })
}

/// `timerRemaining`. A watch timer's deadline is only its rescue timeout, so it reads as an
/// upper bound.
fn timer_remaining(timer: &Timer, now_ms: i64) -> Option<String> {
    if timer.status == TimerStatus::Paused {
        return Some("Paused".into());
    }
    let left = timer.fires_at_unix_ms?.saturating_sub(now_ms).max(0);
    let seconds = (left + 999) / 1000;
    let minutes = seconds / 60;
    let text = match (minutes / 60, minutes) {
        (0, 0) => format!("{seconds}s"),
        (0, _) => format!("{minutes}m {}s", seconds % 60),
        (hours, _) => format!("{hours}h {}m", minutes % 60),
    };
    Some(if timer.kind == TimerKind::Delay {
        text
    } else {
        format!("≤ {text}")
    })
}

/// The text of a copy action (`rendererAction: 'copy'`).
fn copy_text(cmd: &ServerCommand) -> Option<String> {
    let result = cmd.result.as_ref()?;
    (result.get("rendererAction").and_then(Value::as_str) == Some("copy"))
        .then(|| result.get("text").and_then(Value::as_str).map(str::to_owned))
        .flatten()
}
/// The owner rename route (`PUT /api/processes/{process}/name`), allowlisted for paired
/// hosts. A qualified id stays one encoded path segment so the relay unqualifies it.
fn rename_process_command(token: u64, process_id: &str, name: &str) -> NetCommand {
    NetCommand::HttpPut {
        id: format!("{PALETTE_RENAME_ID}{token}"),
        path: format!("/api/processes/{}/name", url_encode_component(process_id)),
        body: Some(json!({ "name": name })),
    }
}

fn server_glyph(cmd: &ServerCommand) -> PaletteGlyph {
    if let Some(target) = &cmd.target {
        match target.kind.as_str() {
            "process" => return PaletteGlyph::Terminal,
            "worktree" => return PaletteGlyph::Worktree,
            "project" => return PaletteGlyph::Folder,
            "agent" => return PaletteGlyph::GoTo,
            _ => {}
        }
    }
    let id = cmd.id.as_str();
    if id.starts_with("process:rename") {
        PaletteGlyph::Rename
    } else if id.starts_with("renderer:copy") {
        PaletteGlyph::Copy
    } else if id.starts_with("process:close") || id.starts_with("worktree:abandon") {
        PaletteGlyph::Close
    } else if id.starts_with("process:stop") || id.starts_with("integrated:interrupt") {
        PaletteGlyph::Stop
    } else if id.starts_with("process:restart")
        || id.starts_with("integrated:restart")
        || id == RESTART_AGENTS_COMMAND
    {
        PaletteGlyph::Restart
    } else if id == QUIT_COMMAND {
        PaletteGlyph::Quit
    } else if id.starts_with("timer:pause:") {
        PaletteGlyph::Pause
    } else if id.starts_with("timer:resume:") {
        PaletteGlyph::Resume
    } else if id.starts_with("timer:cancel:") {
        PaletteGlyph::Close
    } else if id.starts_with("timer:") {
        PaletteGlyph::Timer
    } else if id.starts_with("goto:") {
        PaletteGlyph::GoTo
    } else if id.starts_with("worktree:") {
        PaletteGlyph::Worktree
    } else if id.starts_with("history:") {
        PaletteGlyph::History
    } else if id.starts_with("renderer:settings") {
        PaletteGlyph::Settings
    } else if id.starts_with("renderer:feed") {
        PaletteGlyph::Feed
    } else if id.starts_with("renderer:usage") {
        PaletteGlyph::Usage
    } else if id.starts_with("renderer:sandboxes") {
        PaletteGlyph::Sandboxes
    } else if id.starts_with("renderer:routines") {
        PaletteGlyph::Routines
    } else if id.contains("terminal") || id.starts_with("spawn:process") {
        PaletteGlyph::Terminal
    } else if id.contains("project") {
        PaletteGlyph::Folder
    } else {
        PaletteGlyph::Arrow
    }
}

impl AppState {
    // ── Command palette ────────────────────────────────────────────────────

    pub fn open_palette(&mut self) {
        self.resume_palette_close();
        let p = &mut self.nav.palette;
        p.open = true;
        p.query = TextEdit::new("");
        p.highlighted = 0;
        p.armed = None;
        p.error = None;
        p.pages.clear();
        p.root_query.clear();
        p.root_highlighted = 0;
        p.search.reset();
        p.rename_draft = None;
        p.rename_attempt = None;
        self.nav.popover = None;
        self.ensure_launch_host_data();
        self.request_palette_commands();
    }

    pub fn close_palette(&mut self) {
        self.resume_palette_close();
        let p = &mut self.nav.palette;
        p.open = false;
        p.armed = None;
        p.pages.clear();
        p.rename_draft = None;
        p.rename_attempt = None;
    }

    fn rename_draft_for_session(&self, session: &SessionEntry) -> RenameDraft {
        let process_id = if session.process_id.is_empty() {
            session.id.clone()
        } else {
            session.process_id.clone()
        };
        let host_id = session.host.as_deref().and_then(|host| self.peers.get(host).cloned());
        RenameDraft {
            target: RenameTarget::Session {
                session_id: session.id.clone(),
                process_id,
            },
            host: session.host.clone(),
            host_id,
            known_record: true,
        }
    }

    fn rename_draft_for_process(&self, process_id: &str) -> Option<RenameDraft> {
        if process_id.is_empty() {
            return None;
        }
        let listed = self.processes.iter().find(|process| process.id == process_id);
        let host = match listed {
            Some(process) => process.host.clone(),
            None => process_id.split_once(':').map(|(host, _)| host.to_owned()),
        };
        let host_id = host.as_deref().and_then(|host| self.peers.get(host).cloned());
        Some(RenameDraft {
            target: RenameTarget::Process {
                process_id: process_id.to_owned(),
            },
            host,
            host_id,
            known_record: listed.is_some(),
        })
    }

    /// Open the palette's rename page for any session, such as a sidebar row that is not
    /// the open agent. The target's process id, host and permanent host id are pinned now.
    pub fn open_agent_rename(&mut self, session_id: &str) -> bool {
        let Some(session) = self.sessions.iter().find(|session| session.id == session_id).cloned()
        else {
            return false;
        };
        let draft = self.rename_draft_for_session(&session);
        self.open_palette();
        self.nav.palette.rename_draft = Some(draft);
        self.palette_push(PalettePage::Rename);
        true
    }

    /// Open the palette's process-name entry page for any process row.
    pub fn open_process_rename(&mut self, process_id: &str) -> bool {
        let Some(process) = self.processes.iter().find(|p| p.id == process_id) else {
            return false;
        };
        let name = process.name.clone();
        let draft = self.rename_draft_for_process(process_id);
        self.open_palette();
        self.nav.palette.rename_draft = draft;
        self.palette_push(PalettePage::Entry(PaletteEntry {
            command: format!("process:rename:{process_id}"),
            title: "Rename process".into(),
            placeholder: "Process name".into(),
            kind: PaletteEntryKind::Text,
            value: name,
        }));
        true
    }

    /// Drill into `page`, remembering the open page's query and highlight. A list of choices
    /// opens on the current one; an entry page starts from its current value, selected.
    pub fn palette_push(&mut self, page: PalettePage) {
        let rename_draft = if matches!(page, PalettePage::Rename) {
            self.nav.palette.rename_draft.clone().or_else(|| {
                self.palette_current_session()
                    .cloned()
                    .map(|session| self.rename_draft_for_session(&session))
            })
        } else if let PalettePage::Entry(entry) = &page
            && let Some(process_id) = entry.command.strip_prefix("process:rename:")
        {
            self.rename_draft_for_process(process_id)
        } else {
            None
        };
        let value = match &page {
            PalettePage::Rename => match &rename_draft {
                Some(RenameDraft {
                    target: RenameTarget::Session { session_id, .. },
                    ..
                }) => self
                    .sessions
                    .iter()
                    .find(|session| session.id == *session_id)
                    .map(|session| session.title.clone())
                    .unwrap_or_default(),
                Some(_) => String::new(),
                None => self
                    .palette_current_session()
                    .map(|session| session.title.clone())
                    .unwrap_or_default(),
            },
            PalettePage::Entry(entry) => entry.value.clone(),
            _ => String::new(),
        };
        let current = matches!(&page, PalettePage::Selector { .. } | PalettePage::LaunchField(_))
            .then(|| self.palette_page_rows(&page).iter().position(|r| r.current))
            .flatten();
        let p = &mut self.nav.palette;
        let (query, highlighted) = (p.query.text.clone(), p.highlighted);
        match p.pages.last_mut() {
            Some(top) => {
                top.1 = query;
                top.2 = highlighted;
            }
            None => {
                p.root_query = query;
                p.root_highlighted = highlighted;
            }
        }
        p.pages.push((page, String::new(), 0));
        p.rename_draft = rename_draft;
        p.rename_attempt = None;
        p.query = TextEdit::new(&value);
        if !value.is_empty() {
            // `queryInput.value?.select()`: typing replaces the value the page started from.
            p.query.set_selection(0, value.len());
        }
        p.armed = None;
        p.error = None;
        p.highlighted = current.unwrap_or(0);
    }

    /// Back one page, with its query and highlight as they were.
    pub fn palette_pop(&mut self) {
        let was_resume_page = matches!(
            self.nav.palette.page(),
            PalettePage::Conversations | PalettePage::ConversationHosts
        );
        let p = &mut self.nav.palette;
        if p.pages.pop().is_none() {
            return;
        }
        p.rename_draft = None;
        p.rename_attempt = None;
        let (query, highlighted) = match p.pages.last_mut() {
            Some(top) => (top.1.clone(), top.2),
            None => (p.root_query.clone(), p.root_highlighted),
        };
        p.query = TextEdit::new(&query);
        p.highlighted = highlighted;
        p.armed = None;
        p.error = None;
        self.clamp_palette_highlight();
        if was_resume_page
            && !matches!(
                self.nav.palette.page(),
                PalettePage::Conversations | PalettePage::ConversationHosts
            )
        {
            self.resume_palette_close();
        }
    }

    pub fn toggle_palette(&mut self) {
        if self.nav.palette.open {
            self.close_palette();
        } else {
            self.open_palette();
        }
    }

    /// `GET /api/commands` with the client's routed context as its query.
    fn request_palette_commands(&mut self) {
        self.palette_paired_capture_peers();
        if self.conn != ConnState::Live {
            return;
        }
        let Some(net) = self.net.clone() else { return };
        let mut query = Vec::new();
        if let Some(pid) = &self.selected_project_id {
            query.push(format!("active_project_id={}", url_encode_component(pid)));
        }
        query.push(format!("active_tab={}", self.palette_tab_name()));
        if self.tab == Tab::Conversation
            && let Some(sess) = self.active_session()
        {
            query.push(format!("active_session_id={}", url_encode_component(&sess.id)));
            query.push(format!(
                "active_process_id={}",
                url_encode_component(&sess.process_id)
            ));
        }
        if self.tab == Tab::Terminal
            && let Some(pty) = &self.selected_pty_id
        {
            query.push(format!("active_terminal_id={}", url_encode_component(pty)));
        }
        // A previous project's commands must never run in the current context.
        let palette = &mut self.nav.palette;
        palette.server_commands.clear();
        palette.list_generation = palette.list_generation.wrapping_add(1);
        palette.loading = true;
        net.send(NetCommand::HttpGet {
            id: format!("{PALETTE_LIST_ID}{}", palette.list_generation),
            path: format!("/api/commands?{}", query.join("&")),
        });
    }

    fn palette_tab_name(&self) -> &'static str {
        match self.tab {
            Tab::Conversation | Tab::NewConversation => "agents",
            Tab::Bots => "bots",
            Tab::Terminal => "terminals",
            Tab::Diff => "worktrees",
            Tab::ProjectPages => match self.context.page {
                ProjectPageKind::Todos => "todos",
                ProjectPageKind::Scratchpads => "scratchpads",
                ProjectPageKind::Worktrees => "worktrees",
                ProjectPageKind::History => "history",
                ProjectPageKind::Media => "media",
            },
            Tab::Settings => "settings",
            Tab::Routines => "routines",
            Tab::Usage => "usage",
            Tab::Sandboxes => "sandboxes",
            Tab::Feed => "feed",
        }
    }

    fn palette_context(&self) -> Value {
        let session = (self.tab == Tab::Conversation).then(|| self.active_session()).flatten();
        json!({
            "active_project_id": self.selected_project_id,
            "active_terminal_id": (self.tab == Tab::Terminal).then(|| self.selected_pty_id.clone()).flatten(),
            "active_tab": self.palette_tab_name(),
            "active_session_id": session.map(|s| s.id.clone()),
            "active_process_id": session.map(|s| s.process_id.clone()),
        })
    }

    /// Replies for [`PALETTE_LIST_ID`], [`PALETTE_RENAME_ID`] and [`PALETTE_RUN_ID`].
    pub(crate) fn palette_on_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        match id {
            id if id.starts_with(PALETTE_LIST_ID) => {
                if id.strip_prefix(PALETTE_LIST_ID).and_then(|n| n.parse().ok())
                    != Some(self.nav.palette.list_generation)
                {
                    return;
                }
                self.nav.palette.loading = false;
                if !ok {
                    self.nav.palette.error =
                        Some(error.unwrap_or_else(|| "Could not load commands.".into()));
                    return;
                }
                let list = result
                    .and_then(|v| serde_json::from_value::<ServerCommandList>(v).ok())
                    .unwrap_or_default();
                self.nav.palette.server_commands = list.commands;
                self.clamp_palette_highlight();
            }
            id if id.starts_with(PALETTE_RENAME_ID) => {
                self.palette_on_rename_reply(id, ok, result, error);
            }
            PALETTE_RUN_ID => {
                if !ok {
                    self.shell.launch_error = None;
                    self.action_failed(error, "Command failed");
                    return;
                }
                let Some(result) = result else { return };
                if let Some(message) = result.get("message").and_then(Value::as_str) {
                    self.shell.feedback = Some((Feedback::Notice(message.to_owned()), None));
                }
                if let Some(nav) = result.get("navigate") {
                    self.apply_palette_navigate(nav);
                }
                if result.get("refresh").and_then(Value::as_bool) == Some(true) {
                    self.request_workbench_sync(false);
                }
                if result.get("rendererAction").and_then(Value::as_str) == Some("settings") {
                    self.open_settings(super::settings::SettingsSection::LookAndFeel);
                }
                if result.get("rendererAction").and_then(Value::as_str) == Some("copy")
                    && let Some(text) = result.get("text").and_then(Value::as_str)
                {
                    self.nav.palette.pending_copy = Some(text.to_owned());
                }
            }
            _ => {}
        }
    }

    fn rename_host_matches(&self, pending: &PendingRename) -> bool {
        match pending.host.as_deref() {
            Some(host) => self.peers.get(host).map(String::as_str) == pending.host_id.as_deref(),
            None => pending.host_id.is_none(),
        }
    }

    /// The rename page's pinned target must still be the same record on the same paired
    /// host identity; any replacement, move or host re-pairing requires reopening the page.
    fn validate_rename_draft(&self, draft: &RenameDraft) -> Result<(), String> {
        match draft.host.as_deref() {
            Some(host) => {
                let Some(expected) = draft.host_id.as_deref() else {
                    return Err("This paired host is not available.".into());
                };
                if self.peers.get(host).map(String::as_str) != Some(expected) {
                    return Err(
                        "This host changed while Rename was open. Reopen Rename to try again."
                            .into(),
                    );
                }
            }
            None if draft.host_id.is_some() => {
                return Err(
                    "This host changed while Rename was open. Reopen Rename to try again.".into()
                );
            }
            None => {}
        }
        match &draft.target {
            RenameTarget::Session {
                session_id,
                process_id,
            } => {
                let Some(session) = self.sessions.iter().find(|session| session.id == *session_id)
                else {
                    return Err("This agent is no longer available.".into());
                };
                let current_process = if session.process_id.is_empty() {
                    session.id.as_str()
                } else {
                    session.process_id.as_str()
                };
                if session.host.as_deref() != draft.host.as_deref()
                    || current_process != process_id.as_str()
                {
                    return Err(
                        "This agent changed while Rename was open. Reopen Rename to try again."
                            .into(),
                    );
                }
            }
            RenameTarget::Process { process_id } => {
                if let Some(process) =
                    self.processes.iter().find(|process| process.id == *process_id)
                {
                    if process.host.as_deref() != draft.host.as_deref() {
                        return Err(
                            "This process changed while Rename was open. Reopen Rename to try again."
                                .into(),
                        );
                    }
                } else if draft.known_record {
                    return Err("This process is no longer available.".into());
                }
            }
        }
        Ok(())
    }

    /// The held workbench's title for a session, matching the projected session title.
    fn authoritative_session_title(&self, session_id: &str) -> Option<String> {
        let held = self.held_workbench.as_ref()?;
        held.snapshot
            .projects
            .iter()
            .flat_map(|project| &project.project_sessions)
            .find(|session| session.id == session_id)
            .map(|session| {
                session
                    .title
                    .clone()
                    .or_else(|| session.display_name.clone())
                    .or_else(|| session.last_title.clone())
                    .unwrap_or_else(|| session.harness.clone().unwrap_or_else(|| "Agent".into()))
            })
    }

    fn authoritative_process_name(&self, process_id: &str) -> Option<String> {
        let held = self.held_workbench.as_ref()?;
        held.snapshot
            .projects
            .iter()
            .flat_map(|project| &project.processes)
            .find(|process| process.id == process_id)
            .map(|process| process.name.clone())
    }

    /// Undo an optimistic name when its write failed or its connection went away, unless the
    /// authoritative workbench already has the requested name.
    fn restore_rename(&mut self, pending: &PendingRename) {
        match &pending.target {
            RenameTarget::Session {
                session_id,
                process_id: _,
            } => {
                let authoritative = self.authoritative_session_title(session_id);
                if authoritative.as_deref() == Some(pending.requested_name.as_str()) {
                    return;
                }
                if let Some(session) =
                    self.sessions.iter_mut().find(|session| session.id == *session_id)
                    && session.title == pending.requested_name
                {
                    session.title = authoritative.unwrap_or_else(|| pending.previous_name.clone());
                }
            }
            RenameTarget::Process { process_id } => {
                let authoritative = self.authoritative_process_name(process_id);
                if authoritative.as_deref() == Some(pending.requested_name.as_str()) {
                    return;
                }
                if let Some(process) =
                    self.processes.iter_mut().find(|process| process.id == *process_id)
                    && process.name == pending.requested_name
                {
                    process.name = authoritative.unwrap_or_else(|| pending.previous_name.clone());
                }
            }
        }
    }

    /// Reconcile optimistic renames after a workbench projection or a host mapping changed.
    /// A snapshot confirming the new name settles the rename; an older snapshot must not
    /// briefly flip the row back while the write is in flight, and a later authoritative
    /// name from another rename replaces an acknowledged overlay instead of being hidden.
    pub(crate) fn palette_reconcile_renames(&mut self) {
        if self.nav.palette.pending_renames.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.nav.palette.pending_renames);
        for rename in pending {
            if !self.rename_host_matches(&rename) {
                // The name now belongs to a replacement host; never overlay or settle on it.
                continue;
            }
            let keep = match &rename.target {
                RenameTarget::Session { session_id, .. } => {
                    match self.authoritative_session_title(session_id) {
                        Some(title) if title == rename.requested_name => {
                            if let Some(session) =
                                self.sessions.iter_mut().find(|session| session.id == *session_id)
                            {
                                session.title = title;
                            }
                            false
                        }
                        Some(title)
                            if rename.acked
                                && (title != rename.previous_name
                                    || rename.acked_generation.is_some_and(|generation| {
                                        self.workbench_generation > generation
                                    })) =>
                        {
                            if let Some(session) =
                                self.sessions.iter_mut().find(|session| session.id == *session_id)
                            {
                                session.title = title;
                            }
                            false
                        }
                        Some(_) => {
                            if let Some(session) =
                                self.sessions.iter_mut().find(|session| session.id == *session_id)
                            {
                                session.title = rename.requested_name.clone();
                            }
                            true
                        }
                        None => false,
                    }
                }
                RenameTarget::Process { process_id } => {
                    match self.authoritative_process_name(process_id) {
                        Some(name) if name == rename.requested_name => {
                            if let Some(process) =
                                self.processes.iter_mut().find(|process| process.id == *process_id)
                            {
                                process.name = name;
                            }
                            false
                        }
                        Some(name)
                            if rename.acked
                                && (name != rename.previous_name
                                    || rename.acked_generation.is_some_and(|generation| {
                                        self.workbench_generation > generation
                                    })) =>
                        {
                            if let Some(process) =
                                self.processes.iter_mut().find(|process| process.id == *process_id)
                            {
                                process.name = name;
                            }
                            false
                        }
                        Some(_) => {
                            if let Some(process) =
                                self.processes.iter_mut().find(|process| process.id == *process_id)
                            {
                                process.name = rename.requested_name.clone();
                            }
                            true
                        }
                        None => false,
                    }
                }
            };
            if keep {
                self.nav.palette.pending_renames.push(rename);
            }
        }
    }

    /// A connection loss abandons in-flight renames and voids the open rename page: roll
    /// back what never showed up in an authoritative snapshot, and never replay the write
    /// or let the page dispatch to a target reevaluated after reconnecting.
    pub(crate) fn palette_on_disconnect(&mut self) {
        let pending = std::mem::take(&mut self.nav.palette.pending_renames);
        for rename in pending {
            if self.rename_host_matches(&rename) {
                self.restore_rename(&rename);
            }
        }
        self.nav.palette.rename_draft = None;
        self.nav.palette.rename_attempt = None;
        self.nav.palette.loading = false;
        self.nav.palette.search.reset();
        self.palette_paired_on_disconnect();
    }

    fn palette_on_rename_page(&self) -> bool {
        matches!(self.nav.palette.page(), PalettePage::Rename)
            || self.nav.palette.entry().is_some_and(|entry| {
                entry.kind == PaletteEntryKind::Text && entry.command.starts_with("process:rename:")
            })
    }

    /// A `PUT /api/processes/{id}/name` reply: stale tokens are ignored; a refusal rolls
    /// back and edits the open page only when it belongs to the same attempt; success keeps
    /// the overlay until the workbench confirms it and never closes an unrelated dialog.
    fn palette_on_rename_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let Some(token) =
            id.strip_prefix(PALETTE_RENAME_ID).and_then(|rest| rest.parse::<u64>().ok())
        else {
            return;
        };
        let Some(index) = self
            .nav
            .palette
            .pending_renames
            .iter()
            .position(|pending| pending.token == token)
        else {
            return;
        };
        if !self.rename_host_matches(&self.nav.palette.pending_renames[index]) {
            self.nav.palette.pending_renames.remove(index);
            return;
        }
        let same_attempt = self.nav.palette.rename_attempt == Some(token);
        if !ok {
            let pending = self.nav.palette.pending_renames.remove(index);
            self.restore_rename(&pending);
            let message =
                error
                    .filter(|message| !message.trim().is_empty())
                    .unwrap_or_else(|| match pending.target {
                        RenameTarget::Session { .. } => "Could not rename the agent".into(),
                        RenameTarget::Process { .. } => "Could not rename the process".into(),
                    });
            if same_attempt {
                self.nav.palette.rename_attempt = None;
                self.nav.palette.error = Some(message);
            }
            if self.conn == ConnState::Live {
                self.request_workbench_sync(false);
            }
            return;
        }
        let requested = self.nav.palette.pending_renames[index].requested_name.clone();
        let returned = result
            .as_ref()
            .and_then(|value| value.get("name"))
            .and_then(Value::as_str)
            .map(str::trim);
        if returned != Some(requested.as_str()) {
            let pending = self.nav.palette.pending_renames.remove(index);
            self.restore_rename(&pending);
            let message = match pending.target {
                RenameTarget::Session { .. } => {
                    "Rename saved, but the agent changed unexpectedly".into()
                }
                RenameTarget::Process { .. } => {
                    "Rename saved, but the process changed unexpectedly".into()
                }
            };
            if same_attempt {
                self.nav.palette.rename_attempt = None;
                self.nav.palette.error = Some(message);
            }
            if self.conn == ConnState::Live {
                self.request_workbench_sync(true);
            }
            return;
        }
        self.nav.palette.pending_renames[index].acked = true;
        self.nav.palette.pending_renames[index].acked_generation = Some(self.workbench_generation);
        self.palette_reconcile_renames();
        if same_attempt {
            self.nav.palette.rename_attempt = None;
            self.nav.palette.error = None;
            if self.nav.palette.open && self.palette_on_rename_page() {
                self.close_palette();
            }
        }
        if self.conn == ConnState::Live {
            self.request_workbench_sync(false);
        }
    }

    /// A `CommandRunResult.navigate`: open the project, then the tab, terminal, agent or
    /// process it names.
    fn apply_palette_navigate(&mut self, nav: &Value) {
        if let Some(pid) = nav.get("projectId").and_then(Value::as_str)
            && self.selected_project_id.as_deref() != Some(pid)
        {
            self.select_project(pid);
        }
        if let Some(tab) = nav.get("tab").and_then(Value::as_str) {
            self.open_palette_tab(tab);
        }
        if let Some(sid) = nav.get("sessionId").and_then(Value::as_str) {
            self.select_session(sid);
        }
        if let Some(pty) = nav.get("terminalProcessId").and_then(Value::as_str) {
            self.select_pty(pty);
        }
        if let Some(process_id) = nav.get("processId").and_then(Value::as_str) {
            // A process row's ID is not a PTY ID: navigate through the process's terminal.
            if let Some(pty) = self
                .processes
                .iter()
                .find(|p| p.id == process_id)
                .map(|p| p.pty_process_id.clone())
            {
                self.select_pty(&pty);
            }
        }
    }

    /// A project page or app tab named by a command's `navigate.tab`.
    fn open_palette_tab(&mut self, tab: &str) {
        let page = match tab {
            "todos" => Some(ProjectPageKind::Todos),
            "scratchpads" => Some(ProjectPageKind::Scratchpads),
            "worktrees" => Some(ProjectPageKind::Worktrees),
            "history" => Some(ProjectPageKind::History),
            "media" => Some(ProjectPageKind::Media),
            _ => None,
        };
        if let Some(page) = page {
            self.context.page = page;
            self.open_tab(Tab::ProjectPages);
            return;
        }
        match tab {
            "settings" => self.open_settings(super::settings::SettingsSection::LookAndFeel),
            "routines" => self.open_routines_list(),
            "usage" => self.open_tab(Tab::Usage),
            "sandboxes" => self.open_tab(Tab::Sandboxes),
            "feed" => self.open_tab(Tab::Feed),
            "bots" => self.open_tab(Tab::Bots),
            "agents" => self.open_tab(Tab::Conversation),
            "terminals" => self.open_tab(Tab::Terminal),
            _ => {}
        }
    }

    /// Every row the palette offers before filtering, in section order.
    pub fn palette_rows(&self) -> Vec<PaletteRow> {
        let mut rows = Vec::new();
        let project_id = self.selected_project_id.clone();
        let current = (self.tab == Tab::Conversation).then(|| self.active_session()).flatten();
        let selected_native = (self.tab == Tab::Conversation)
            .then(|| self.selected_native_agent().map(str::to_owned))
            .flatten();
        let row = |id: String,
                   label: &str,
                   section: PaletteSection,
                   glyph: PaletteGlyph,
                   action: PaletteAction| PaletteRow {
            id,
            label: label.into(),
            hint: None,
            hint_below: false,
            section,
            glyph,
            drills: false,
            actions: false,
            current: false,
            primary: None,
            confirmation: None,
            action,
        };

        if let Some(sess) = current {
            if selected_native.is_some() {
                // A native child is read-only and never a managed process: only way back.
                let mut parent = row(
                    format!("goto:{}", sess.id),
                    "Go to parent agent",
                    PaletteSection::Current,
                    PaletteGlyph::Harness(sess.harness.clone()),
                    PaletteAction::GotoSession(sess.id.clone()),
                );
                parent.hint = Some(sess.title.clone());
                rows.push(parent);
            } else {
                // Vue's `RESPONDING`: working, thinking, a permission prompt, or a question.
                let responding = sess.activity.is_working() || sess.activity.awaits_input();
                if responding {
                    rows.push(row(
                        format!("integrated:interrupt:{}", sess.process_id),
                        "Stop response",
                        PaletteSection::Current,
                        PaletteGlyph::Stop,
                        PaletteAction::StopResponse,
                    ));
                }
                // A top-level agent resumes its conversation in a new process (`integrated:restart`).
                if sess.parent_id.is_none() {
                    let mut restart = row(
                        format!("integrated:restart:{}", sess.process_id),
                        "Restart agent",
                        PaletteSection::Current,
                        PaletteGlyph::Restart,
                        PaletteAction::RestartAgent,
                    );
                    restart.hint = Some("Resume this conversation in a new process".into());
                    if responding {
                        restart.confirmation = Some(palette_confirmation_text(
                            "This agent is responding, and restarting stops it.",
                            Some("restart it"),
                        ));
                    }
                    rows.push(restart);
                    let mut handoff = row(
                        format!("integrated:handoff:{}", sess.process_id),
                        "Hand off agent",
                        PaletteSection::Current,
                        PaletteGlyph::Restart,
                        PaletteAction::HandoffAgent,
                    );
                    handoff.hint = Some("Move this conversation to another agent or model".into());
                    rows.push(handoff);
                }
                if let Some(wt) = self
                    .worktrees
                    .iter()
                    .find(|w| Some(&w.id) == self.selected_worktree_id.as_ref())
                {
                    let mut review = row(
                        format!("renderer:review:{}", sess.id),
                        "Review changes",
                        PaletteSection::Current,
                        PaletteGlyph::Review,
                        PaletteAction::ReviewChanges,
                    );
                    review.hint =
                        Some(wt.branch.rsplit('/').next().unwrap_or(&wt.branch).to_owned());
                    rows.push(review);
                }
                let mut context = row(
                    format!("renderer:session-context:{}", sess.id),
                    "Open session context",
                    PaletteSection::Current,
                    PaletteGlyph::SessionContext,
                    PaletteAction::ToggleSessionContext,
                );
                context.hint = Some("Worktrees, todos, scratchpads, and links".into());
                rows.push(context);
                rows.extend(self.palette_session_rows(sess));
            }
        }

        if project_id.is_some() {
            rows.push(row(
                "renderer:new-conversation".into(),
                "New conversation",
                PaletteSection::Create,
                PaletteGlyph::NewConversation,
                PaletteAction::NewConversation,
            ));
            let mut launch = row(
                "page:launch".into(),
                "Launch agent…",
                PaletteSection::Create,
                PaletteGlyph::Rocket,
                PaletteAction::OpenLaunch,
            );
            launch.hint = Some(self.shell.launch_harness.label().into());
            launch.drills = true;
            rows.push(launch);
            // Saved conversations resume in place or beside the open agent.
            let mut conversations = row(
                "page:conversations".into(),
                "Resume conversation…",
                PaletteSection::Create,
                PaletteGlyph::History,
                PaletteAction::OpenConversations,
            );
            conversations.hint = Some(match self.context.history.len() {
                0 => "Saved conversations".into(),
                1 => "1 recent".into(),
                n => format!("{n} recent"),
            });
            conversations.drills = true;
            rows.push(conversations);
            for (id, label, placeholder, kind) in [
                (
                    "renderer:todo-create",
                    "New todo",
                    "What needs doing?",
                    PaletteEntryKind::Todo,
                ),
                (
                    "renderer:scratchpad-create",
                    "New scratchpad",
                    "Scratchpad title",
                    PaletteEntryKind::Scratchpad,
                ),
            ] {
                let mut new = row(
                    id.into(),
                    label,
                    PaletteSection::Create,
                    if kind == PaletteEntryKind::Todo {
                        PaletteGlyph::Todo
                    } else {
                        PaletteGlyph::Scratchpad
                    },
                    PaletteAction::OpenEntry(PaletteEntry {
                        command: id.into(),
                        title: label.into(),
                        placeholder: placeholder.into(),
                        kind,
                        value: String::new(),
                    }),
                );
                new.drills = true;
                rows.push(new);
            }
        }
        rows.push(row(
            "renderer:project-create".into(),
            "New project",
            PaletteSection::Create,
            PaletteGlyph::Folder,
            PaletteAction::NewProject,
        ));

        if let Some(pid) = &project_id {
            for (label, kind, glyph) in [
                ("Todos", ProjectPageKind::Todos, PaletteGlyph::Todo),
                ("Scratchpads", ProjectPageKind::Scratchpads, PaletteGlyph::Scratchpad),
                ("Worktrees", ProjectPageKind::Worktrees, PaletteGlyph::Worktree),
                (
                    "Conversation history",
                    ProjectPageKind::History,
                    PaletteGlyph::History,
                ),
                ("Media", ProjectPageKind::Media, PaletteGlyph::Media),
            ] {
                rows.push(row(
                    format!("navigate:project-tab:{pid}:{}", label.to_lowercase()),
                    label,
                    PaletteSection::Navigation,
                    glyph,
                    PaletteAction::ProjectPage(kind),
                ));
            }
        }
        let timers = self.palette_timers();
        if !timers.is_empty() {
            let mut page = row(
                "page:timers".into(),
                "Timers",
                PaletteSection::Navigation,
                PaletteGlyph::Timer,
                PaletteAction::OpenTimers,
            );
            let count = match timers.len() {
                1 => "1 timer".to_owned(),
                n => format!("{n} timers"),
            };
            let next = timers
                .iter()
                .find(|(_, timer)| timer.status == TimerStatus::Pending)
                .filter(|(_, timer)| timer.fires_at_unix_ms.is_some())
                .and_then(|(_, timer)| timer_remaining(timer, now_ms()));
            page.hint = Some(match next {
                Some(next) => format!("{count} · next in {next}"),
                None => count,
            });
            page.drills = true;
            rows.push(page);
        }
        rows.push(row(
            "renderer:feed".into(),
            "Feed",
            PaletteSection::Navigation,
            PaletteGlyph::Feed,
            PaletteAction::OpenFeed,
        ));
        rows.push(row(
            "renderer:usage".into(),
            "Usage",
            PaletteSection::Navigation,
            PaletteGlyph::Usage,
            PaletteAction::OpenUsage,
        ));
        rows.push(row(
            "renderer:sandboxes".into(),
            "Sandboxes",
            PaletteSection::Navigation,
            PaletteGlyph::Sandboxes,
            PaletteAction::OpenSandboxes,
        ));
        rows.push(row(
            "renderer:routines".into(),
            "Automations",
            PaletteSection::Navigation,
            PaletteGlyph::Routines,
            PaletteAction::OpenRoutines,
        ));
        rows.push(row(
            "renderer:settings".into(),
            "Settings",
            PaletteSection::Navigation,
            PaletteGlyph::Settings,
            PaletteAction::OpenSettings,
        ));

        for sess in self.sessions.iter().filter(|s| {
            project_id.as_deref().is_none_or(|pid| s.project_id == pid)
                && current.is_none_or(|c| c.id != s.id)
        }) {
            let mut agent = row(
                format!("goto:{}", sess.id),
                &sess.title,
                PaletteSection::Agents,
                PaletteGlyph::Harness(sess.harness.clone()),
                PaletteAction::GotoSession(sess.id.clone()),
            );
            agent.hint = Some(session_subject(sess));
            agent.hint_below = true;
            rows.push(agent);
        }

        // The server lists process and worktree rows with their actions, so the local list only
        // stands in offline, when there is no catalogue to read.
        if self.nav.palette.server_commands.is_empty() {
            for proc in self
                .processes
                .iter()
                .filter(|p| project_id.as_deref().is_none_or(|pid| p.project_id == pid))
            {
                let mut process = row(
                    format!("navigate:process:{}", proc.id),
                    &proc.name,
                    PaletteSection::Processes,
                    PaletteGlyph::Terminal,
                    PaletteAction::GotoTerminal(proc.pty_process_id.clone()),
                );
                process.hint = (!proc.command.is_empty() && proc.command != proc.name)
                    .then(|| proc.command.clone());
                process.hint_below = true;
                rows.push(process);
            }
        }

        for project in self.projects.iter().filter(|p| project_id.as_deref() != Some(p.id.as_str()))
        {
            let mut project_row = row(
                format!("navigate:project:{}", project.id),
                &project.name,
                PaletteSection::Projects,
                PaletteGlyph::Folder,
                PaletteAction::GotoProject(project.id.clone()),
            );
            project_row.hint = Some(match &project.host {
                Some(host) => format!("{} · on {host}", project.path),
                None => project.path.clone(),
            });
            project_row.hint_below = true;
            rows.push(project_row);
        }

        // Rows the server offers here: processes, worktrees, and Create rows. A row's page
        // takes its value (such as a process name) or lists its further actions.
        let typed = !self.nav.palette.query.text.trim().is_empty();
        let known: HashSet<String> = rows.iter().map(|r| r.id.clone()).collect();
        for cmd in &self.nav.palette.server_commands {
            if known.contains(&cmd.id)
                || (cmd.search_only && !typed)
                // The client's own project rows and a destination it does not have.
                || cmd.id.starts_with("navigate:project:")
                || cmd.id == "renderer:workspace-search"
            {
                continue;
            }
            // A row's input drills into an entry page; further actions open with Tab. A page
            // row (`kind: page`) opens its actions on Enter, and so does Vue's.
            let page_row = cmd.kind == "page" && !cmd.actions.is_empty();
            let drills = cmd.input.is_some() || page_row;
            let action = match (&cmd.input, page_row) {
                (Some(input), _) => {
                    PaletteAction::OpenEntry(palette_entry(input, &cmd.id, &cmd.label))
                }
                (None, true) => PaletteAction::OpenActions {
                    command: cmd.id.clone(),
                    title: cmd.label.trim_end_matches('…').to_owned(),
                },
                (None, false) => PaletteAction::Server {
                    id: cmd.id.clone(),
                    confirmation: cmd.confirmation.clone(),
                },
            };
            let mut server_row = row(
                cmd.id.clone(),
                &cmd.label,
                PaletteSection::from_group(&cmd.group),
                server_glyph(cmd),
                action,
            );
            server_row.hint = cmd.hint.clone();
            server_row.hint_below = cmd.target.is_some();
            server_row.drills = drills;
            server_row.actions = !cmd.actions.is_empty();
            server_row.primary = cmd.primary.clone();
            server_row.confirmation = cmd
                .confirmation
                .as_deref()
                .or((cmd.id == QUIT_COMMAND).then_some(QUIT_WITH_NOTHING_RUNNING))
                .map(|text| palette_confirmation_text(text, cmd.confirm_verb.as_deref()));
            rows.push(server_row);
        }

        // Stable sort by section keeps each section's rows together, as the Vue catalogue does.
        let order = [
            PaletteSection::Current,
            PaletteSection::Create,
            PaletteSection::Agents,
            PaletteSection::Processes,
            PaletteSection::Navigation,
            PaletteSection::Worktrees,
            PaletteSection::Projects,
            PaletteSection::App,
        ];
        rows.sort_by_key(|r| order.iter().position(|s| *s == r.section).unwrap_or(99));
        rows
    }

    /// The open agent's settings and actions after its main ones (`paletteAgentActions` with
    /// `withIntegratedSelectors`): its selectors, Rename, the parent and subagent jumps, Copy
    /// process ID and Close agent.
    fn palette_session_rows(&self, sess: &SessionEntry) -> Vec<PaletteRow> {
        let mut rows = Vec::new();
        let row =
            |id: String, label: &str, hint: Option<String>, glyph, drills, action| PaletteRow {
                id,
                label: label.into(),
                hint,
                hint_below: false,
                section: PaletteSection::Current,
                glyph,
                drills,
                actions: false,
                current: false,
                primary: None,
                confirmation: None,
                action,
            };
        for selector in self.conversation.selectors().iter().filter(|s| s.options.len() > 1) {
            let hint = selector
                .options
                .iter()
                .find(|o| o.value == selector.value)
                .map(|o| o.label.clone())
                .unwrap_or_else(|| selector.value.clone());
            rows.push(row(
                format!("integrated:selector:{}:{}", sess.process_id, selector.id),
                &selector.label,
                Some(hint),
                PaletteGlyph::Selector(selector.id.clone()),
                true,
                PaletteAction::OpenSelector {
                    id: selector.id.clone(),
                    label: selector.label.clone(),
                },
            ));
        }
        rows.push(row(
            format!("process:rename:{}", sess.process_id),
            "Rename agent…",
            Some(sess.title.clone()),
            PaletteGlyph::Rename,
            false,
            PaletteAction::OpenRename,
        ));
        // A live agent takes a delay timer that calls it back (`timer:set:<pid>`).
        if !super::conversation::session_ended(&sess.status) {
            rows.push(row(
                format!("timer:set:{}", sess.process_id),
                "Set timer…",
                Some(sess.title.clone()),
                PaletteGlyph::Timer,
                true,
                PaletteAction::OpenEntry(PaletteEntry {
                    command: format!("timer:set:{}", sess.process_id),
                    title: "Set timer".into(),
                    placeholder: "Duration and message, like 10m check the build".into(),
                    kind: PaletteEntryKind::Timer,
                    value: String::new(),
                }),
            ));
        }
        if let Some(parent) = sess
            .parent_id
            .as_deref()
            .and_then(|pid| self.sessions.iter().find(|s| s.id == pid))
        {
            rows.push(row(
                format!("goto:{}", parent.id),
                "Go to parent agent",
                Some(parent.title.clone()),
                PaletteGlyph::Harness(parent.harness.clone()),
                false,
                PaletteAction::GotoSession(parent.id.clone()),
            ));
        }
        let children = self.palette_subagents(sess);
        match children.as_slice() {
            [] => {}
            [child] => rows.push(row(
                child.row_id(),
                "Go to subagent",
                Some(child.title()),
                PaletteGlyph::Harness(child.harness()),
                false,
                child.action(),
            )),
            many => rows.push(row(
                format!("page:subagents:{}", sess.id),
                "Go to subagent…",
                Some(format!("{} subagents", many.len())),
                PaletteGlyph::GoTo,
                true,
                PaletteAction::OpenSubagents,
            )),
        }
        rows.push(row(
            format!("renderer:copy:{}", sess.process_id),
            "Copy process ID",
            Some(sess.process_id.clone()),
            PaletteGlyph::Copy,
            false,
            PaletteAction::Copy(sess.process_id.clone()),
        ));
        rows.push(row(
            format!("process:close:{}", sess.process_id),
            "Close agent",
            Some(sess.title.clone()),
            PaletteGlyph::Close,
            false,
            PaletteAction::CloseAgent(sess.id.clone()),
        ));
        rows
    }

    /// Every project's timers, soonest first (`paletteTimers`).
    fn palette_timers(&self) -> Vec<(&ProjectWorkbench, &Timer)> {
        let projects = self.held_workbench.iter().flat_map(|held| &held.snapshot.projects);
        let mut timers: Vec<_> = projects
            .flat_map(|project| project.timers.iter().map(move |timer| (project, timer)))
            .collect();
        timers.sort_by_key(|(_, timer)| {
            (timer.fires_at_unix_ms.unwrap_or(i64::MAX), timer.created_at_unix_ms)
        });
        timers
    }

    /// The timers as commands with their actions (`timerRows`). A paired host doesn't take
    /// timer changes from here, so its timers only lead to their agent.
    fn palette_timer_commands(&self) -> Vec<ServerCommand> {
        let now = now_ms();
        self.palette_timers()
            .into_iter()
            .map(|(project, timer)| {
                let owner = timer.owner_process_id.as_deref();
                let session = self.sessions.iter().find(|s| owner == Some(s.process_id.as_str()));
                let owner_name = session
                    .map(|s| s.title.as_str())
                    .or_else(|| {
                        self.processes
                            .iter()
                            .find(|p| owner == Some(p.id.as_str()))
                            .map(|p| p.name.as_str())
                    })
                    .unwrap_or("Patterm");
                let host = super::history_source::history_host_of(&timer.id);
                let project = &project.project.project;
                let hint = [
                    timer_remaining(timer, now),
                    Some(owner_name.to_owned()),
                    (self.selected_project_id.as_deref() != Some(project.id.as_str()))
                        .then(|| project.name.clone()),
                    host.map(|host| format!("on {host}")),
                ];
                let label = timer_label(timer);
                let action = |id: String, label: &str| ServerCommand {
                    id,
                    label: label.into(),
                    ..ServerCommand::default()
                };
                let mut actions = Vec::new();
                if host.is_none() {
                    actions.push(if timer.status == TimerStatus::Paused {
                        action(format!("timer:resume:{}", timer.id), "Resume timer")
                    } else {
                        action(format!("timer:pause:{}", timer.id), "Pause timer")
                    });
                }
                if let Some(session) =
                    session.filter(|s| !super::conversation::session_ended(&s.status))
                {
                    actions.push(action(format!("goto:{}", session.id), "Go to agent"));
                }
                if host.is_none() {
                    actions.push(action(format!("timer:cancel:{}", timer.id), "Cancel timer"));
                }
                ServerCommand {
                    id: format!("timer:{}", timer.id),
                    label,
                    hint: Some(hint.into_iter().flatten().collect::<Vec<_>>().join(" · ")),
                    actions,
                    ..ServerCommand::default()
                }
            })
            .collect()
    }

    /// Whether the open palette shows a countdown, and wakes for its next second.
    pub(super) fn palette_timers_poll(&mut self, tx: &mut rune::Tx) -> bool {
        let page = self.nav.palette.page();
        if !self.nav.palette.open
            || !matches!(page, PalettePage::Root | PalettePage::Timers)
            || self.palette_timers().is_empty()
        {
            self.nav.palette.timers_drawn = None;
            return false;
        }
        let now = now_ms();
        let left = (1000 - now.rem_euclid(1000)).clamp(1, 1000);
        tx.wake_after(std::time::Duration::from_millis(left as u64));
        self.nav.palette.timers_drawn.replace(now / 1000) != Some(now / 1000)
    }

    fn palette_current_session(&self) -> Option<&SessionEntry> {
        (self.tab == Tab::Conversation).then(|| self.active_session()).flatten()
    }

    /// The open agent's direct Patterm subagents and its native children (at any native
    /// depth, so a grandchild stays reachable from the managed parent's palette page).
    fn palette_subagents<'a>(&'a self, sess: &'a SessionEntry) -> Vec<PaletteSubagent<'a>> {
        let mut children: Vec<PaletteSubagent<'a>> = self
            .sessions
            .iter()
            .filter(|s| s.parent_id.as_deref() == Some(sess.id.as_str()))
            .map(PaletteSubagent::Session)
            .collect();
        children
            .extend(sess.native_tasks().map(|task| PaletteSubagent::Native { owner: sess, task }));
        children
    }

    /// The rows of the page the palette has drilled into.
    fn palette_page_rows(&self, page: &PalettePage) -> Vec<PaletteRow> {
        let row =
            |id: String, label: String, hint: Option<String>, glyph, current, action| PaletteRow {
                id,
                label,
                hint,
                hint_below: false,
                section: PaletteSection::Current,
                glyph,
                drills: false,
                actions: false,
                current,
                primary: None,
                confirmation: None,
                action,
            };
        match page {
            PalettePage::Root => Vec::new(),
            PalettePage::Selector { id, .. } => {
                let Some(selector) = self.conversation.selectors().iter().find(|s| &s.id == id)
                else {
                    return Vec::new();
                };
                selector
                    .options
                    .iter()
                    .map(|option| {
                        row(
                            format!("integrated:configure:{}:{}", selector.id, option.value),
                            option.label.clone(),
                            option.description.clone(),
                            PaletteGlyph::None,
                            option.value == selector.value,
                            PaletteAction::Configure {
                                selector: selector.id.clone(),
                                value: option.value.clone(),
                            },
                        )
                    })
                    .collect()
            }
            PalettePage::Rename => {
                let name = self.nav.palette.query.text.trim();
                vec![row(
                    "process:rename".into(),
                    if name.is_empty() {
                        "Rename agent".into()
                    } else {
                        format!("Rename to “{name}”")
                    },
                    None,
                    PaletteGlyph::Rename,
                    false,
                    PaletteAction::RenameAgent,
                )]
            }
            PalettePage::Subagents => {
                let Some(sess) = self.palette_current_session() else {
                    return Vec::new();
                };
                self.palette_subagents(sess)
                    .into_iter()
                    .map(|child| PaletteRow {
                        hint_below: true,
                        ..row(
                            child.row_id(),
                            child.title(),
                            Some(child.subject()),
                            PaletteGlyph::Harness(child.harness()),
                            false,
                            child.action(),
                        )
                    })
                    .collect()
            }
            PalettePage::Timers => self
                .palette_timer_commands()
                .into_iter()
                .map(|timer| PaletteRow {
                    hint_below: true,
                    ..row(
                        timer.id.clone(),
                        timer.label.clone(),
                        timer.hint,
                        PaletteGlyph::Timer,
                        false,
                        PaletteAction::OpenActions {
                            command: timer.id,
                            title: timer.label,
                        },
                    )
                })
                .collect(),
            PalettePage::Launch => self.palette_launch_rows(),
            PalettePage::LaunchField(field) => self.palette_launch_field_rows(*field),
            PalettePage::Conversations => self.resume_palette_rows(),
            PalettePage::ConversationHosts => self.resume_conversation_host_rows(),
            PalettePage::Actions { command, .. } => {
                // A timer's actions follow it, so Pause becomes Resume once it is paused.
                let timers = if command.starts_with("timer:") {
                    self.palette_timer_commands()
                } else {
                    Vec::new()
                };
                let Some(opened) = self
                    .nav
                    .palette
                    .server_commands
                    .iter()
                    .chain(&timers)
                    .find(|cmd| &cmd.id == command)
                else {
                    return Vec::new();
                };
                opened
                    .actions
                    .iter()
                    .map(|action| {
                        let mut item = row(
                            action.id.clone(),
                            action.label.clone(),
                            action.hint.clone(),
                            server_glyph(action),
                            false,
                            match &action.input {
                                Some(input) => PaletteAction::OpenEntry(palette_entry(
                                    input,
                                    &action.id,
                                    &action.label,
                                )),
                                None => {
                                    match (copy_text(action), action.id.strip_prefix("goto:")) {
                                        (Some(text), _) => PaletteAction::Copy(text),
                                        (None, Some(session)) => {
                                            PaletteAction::GotoSession(session.to_owned())
                                        }
                                        (None, None) => PaletteAction::Server {
                                            id: action.id.clone(),
                                            confirmation: action.confirmation.clone(),
                                        },
                                    }
                                }
                            },
                        );
                        item.section = PaletteSection::from_group(&action.group);
                        item.drills = action.input.is_some();
                        item.primary = action.primary.clone();
                        item.confirmation = action.confirmation.as_ref().map(|text| {
                            palette_confirmation_text(text, action.confirm_verb.as_deref())
                        });
                        item
                    })
                    .collect()
            }
            PalettePage::Entry(entry) => self.palette_entry_rows(entry),
        }
    }

    /// `Launch agent…`: the launch, then the settings it uses (`launchPageCommands`).
    fn palette_launch_rows(&self) -> Vec<PaletteRow> {
        let harness = self.shell.launch_harness;
        let profile = self.selected_launch_profile(harness, self.shell.launch_preset);
        let row = |id: String, label: String, hint: Option<String>, glyph, action| PaletteRow {
            id,
            label,
            hint,
            hint_below: false,
            section: PaletteSection::Create,
            glyph,
            drills: true,
            actions: false,
            current: false,
            primary: None,
            confirmation: None,
            action,
        };
        let mut go = row(
            "launch:go".into(),
            format!("Launch {}", harness.label()),
            (!self.nav.palette.query.text.trim().is_empty())
                .then(|| "With this first message".into()),
            PaletteGlyph::Rocket,
            PaletteAction::LaunchAgent,
        );
        go.drills = false;
        let mut rows = vec![
            go,
            row(
                "launch:field:target".into(),
                "Target".into(),
                Some(self.palette_launch_target_label()),
                PaletteGlyph::Folder,
                PaletteAction::OpenLaunchField(PaletteLaunchField::Target),
            ),
        ];
        if self.launch_shows_run_on() {
            let placement_label = match self.resolved_launch_placement() {
                patterm_protocol::sandboxes::SessionPlacement::Local => "Local",
                patterm_protocol::sandboxes::SessionPlacement::Sandbox => "New sandbox (Sprites)",
            };
            rows.push(row(
                "launch:field:placement".into(),
                "Run on".into(),
                Some(placement_label.into()),
                PaletteGlyph::Selector("placement".into()),
                PaletteAction::OpenLaunchField(PaletteLaunchField::Placement),
            ));
        }
        rows.extend([
            row(
                "launch:field:harness".into(),
                "Agent".into(),
                Some(harness.label().to_owned()),
                PaletteGlyph::Harness(harness.as_str().to_owned()),
                PaletteAction::OpenLaunchField(PaletteLaunchField::Harness),
            ),
            row(
                "launch:field:presetId".into(),
                "Preset".into(),
                Some(profile.name.clone()),
                PaletteGlyph::Selector("preset".into()),
                PaletteAction::OpenLaunchField(PaletteLaunchField::Preset),
            ),
            row(
                "launch:field:worktreeId".into(),
                "Runs in".into(),
                Some(self.palette_launch_worktree_label()),
                PaletteGlyph::Worktree,
                PaletteAction::OpenLaunchField(PaletteLaunchField::Worktree),
            ),
        ]);
        rows
    }

    fn palette_launch_target_label(&self) -> String {
        let Some(project) = self.active_project() else {
            return "No project".into();
        };
        let name = self.display_project_name(project);
        let host = self.launch_target_host();
        format!("{name} · {}", host.as_deref().unwrap_or(self.this_host_label()))
    }

    fn palette_launch_worktree_label(&self) -> String {
        match &self.shell.launch_worktree {
            Some(id) => self
                .worktrees
                .iter()
                .find(|w| &w.id == id)
                .map(|w| w.branch.rsplit('/').next().unwrap_or(&w.branch).to_owned())
                .unwrap_or_else(|| "Project directory".into()),
            None => "Project directory".into(),
        }
    }

    /// One launch setting's choices: the available agents, their presets, or the project's
    /// worktrees (`launchHarnesses`, `launchPresets`, `launchWorktrees`).
    fn palette_launch_field_rows(&self, field: PaletteLaunchField) -> Vec<PaletteRow> {
        let row =
            |id: String, label: String, hint: Option<String>, glyph, current, action| PaletteRow {
                id,
                label,
                hint,
                hint_below: false,
                section: PaletteSection::Create,
                glyph,
                drills: false,
                actions: false,
                current,
                primary: None,
                confirmation: None,
                action,
            };
        let harness = self.shell.launch_harness;
        match field {
            PaletteLaunchField::Target => {
                let project_name = self
                    .active_project()
                    .map(|project| self.display_project_name(project).to_owned())
                    .unwrap_or_else(|| "No project".into());
                let selected = self.selected_launch_target_id();
                self.active_launch_targets()
                    .into_iter()
                    .map(|target| {
                        let hint = target.host.unwrap_or_else(|| self.this_host_label().to_owned());
                        let current =
                            selected.as_deref() == Some(target.target_project_id.as_str());
                        row(
                            format!("launch:set:target:{}", target.target_project_id),
                            project_name.clone(),
                            Some(hint),
                            PaletteGlyph::Folder,
                            current,
                            PaletteAction::ChooseTarget(target.target_project_id),
                        )
                    })
                    .collect()
            }
            PaletteLaunchField::Placement => {
                use patterm_protocol::sandboxes::SessionPlacement;
                let current = self.resolved_launch_placement();
                vec![
                    row(
                        "launch:set:placement:local".into(),
                        "Local".into(),
                        Some("Run directly on the selected host".into()),
                        PaletteGlyph::Folder,
                        current == SessionPlacement::Local,
                        PaletteAction::ChoosePlacement(SessionPlacement::Local),
                    ),
                    row(
                        "launch:set:placement:sandbox".into(),
                        "New sandbox".into(),
                        Some("Isolated Sprites sandbox (Claude or Codex)".into()),
                        PaletteGlyph::Rocket,
                        current == SessionPlacement::Sandbox,
                        PaletteAction::ChoosePlacement(SessionPlacement::Sandbox),
                    ),
                ]
            }
            PaletteLaunchField::Harness => self
                .launch_harnesses()
                .into_iter()
                .map(|candidate| {
                    row(
                        format!("launch:set:harness:{}", candidate.as_str()),
                        candidate.label().to_owned(),
                        None,
                        PaletteGlyph::Harness(candidate.as_str().to_owned()),
                        candidate == harness,
                        PaletteAction::ChooseHarness(candidate),
                    )
                })
                .collect(),
            PaletteLaunchField::Preset => self
                .launch_profiles(harness)
                .into_iter()
                .enumerate()
                .map(|(index, profile)| {
                    let hint = [profile.model.clone(), profile.reasoning.clone()]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · ");
                    row(
                        format!("launch:set:presetId:{index}"),
                        profile.name,
                        (!hint.is_empty()).then_some(hint),
                        PaletteGlyph::None,
                        index == self.shell.launch_preset,
                        PaletteAction::ChoosePreset(index),
                    )
                })
                .collect(),
            PaletteLaunchField::Worktree => {
                let mut rows = vec![row(
                    "launch:set:worktreeId:".into(),
                    "Project directory".into(),
                    None,
                    PaletteGlyph::Folder,
                    self.shell.launch_worktree.is_none(),
                    PaletteAction::ChooseWorktree(None),
                )];
                rows.extend(self.launch_worktrees().into_iter().map(|w| {
                    row(
                        format!("launch:set:worktreeId:{}", w.id),
                        w.branch.rsplit('/').next().unwrap_or(&w.branch).to_owned(),
                        Some(w.path.clone()),
                        PaletteGlyph::Worktree,
                        self.shell.launch_worktree.as_deref() == Some(w.id.as_str()),
                        PaletteAction::ChooseWorktree(Some(w.id.clone())),
                    )
                }));
                rows
            }
        }
    }

    /// A page that takes a value (`entryCommands`): the rows say what Enter does with it.
    fn palette_entry_rows(&self, entry: &PaletteEntry) -> Vec<PaletteRow> {
        let text = self.nav.palette.query.text.trim().to_owned();
        let row = |id: &str, label: String, hint: Option<String>, glyph, action| PaletteRow {
            id: id.into(),
            label,
            hint,
            hint_below: false,
            section: PaletteSection::Current,
            glyph,
            drills: false,
            actions: false,
            current: false,
            primary: None,
            confirmation: None,
            action,
        };
        match entry.kind {
            PaletteEntryKind::Timer => {
                if text.is_empty() {
                    return TIMER_PRESETS
                        .iter()
                        .map(|(duration, label)| {
                            row(
                                &format!("timer:set:{duration}"),
                                (*label).into(),
                                None,
                                PaletteGlyph::None,
                                PaletteAction::TimerPreset((*duration).into()),
                            )
                        })
                        .collect();
                }
                let (duration, message) = match text.split_once(char::is_whitespace) {
                    Some((duration, message)) => (duration, message.trim()),
                    None => (text.as_str(), ""),
                };
                match parse_duration_seconds(duration) {
                    Some(seconds) if seconds > 0.0 => vec![row(
                        "timer:set",
                        format!("Set timer for {}", describe_duration(seconds)),
                        Some(if message.is_empty() {
                            "Sends the default reminder".into()
                        } else {
                            format!("Sends “{message}”")
                        }),
                        PaletteGlyph::Timer,
                        PaletteAction::SubmitEntry,
                    )],
                    _ => vec![row(
                        "timer:set",
                        "Set timer".into(),
                        Some("Start with a duration, like 10m".into()),
                        PaletteGlyph::Timer,
                        PaletteAction::SubmitEntry,
                    )],
                }
            }
            PaletteEntryKind::Process => vec![
                row(
                    "process:run",
                    if text.is_empty() {
                        "Run a command".into()
                    } else {
                        format!("Run “{text}”")
                    },
                    None,
                    PaletteGlyph::Terminal,
                    PaletteAction::SubmitEntry,
                ),
                row(
                    "process:run-restart",
                    if text.is_empty() {
                        "Run and relaunch on exit".into()
                    } else {
                        format!("Run “{text}” and relaunch on exit")
                    },
                    None,
                    PaletteGlyph::Restart,
                    PaletteAction::SubmitEntryRestart,
                ),
            ],
            kind => {
                let label = if text.is_empty() {
                    entry.title.clone()
                } else {
                    match (kind, entry.command.as_str()) {
                        (PaletteEntryKind::Todo, _) => format!("Create todo “{text}”"),
                        (PaletteEntryKind::Scratchpad, _) => {
                            format!("Create scratchpad “{text}”")
                        }
                        (_, command) if command.starts_with("process:rename:") => {
                            format!("Rename to “{text}”")
                        }
                        (_, command) if command.starts_with("worktree:create") => {
                            format!("Create worktree “{text}”")
                        }
                        (_, command) if command.starts_with("worktree:link") => {
                            format!("Link {text}")
                        }
                        _ => format!("{} “{text}”", entry.verb()),
                    }
                };
                vec![row(
                    "entry:submit",
                    label,
                    None,
                    if kind == PaletteEntryKind::Todo {
                        PaletteGlyph::Todo
                    } else if kind == PaletteEntryKind::Scratchpad {
                        PaletteGlyph::Scratchpad
                    } else {
                        PaletteGlyph::Rename
                    },
                    PaletteAction::SubmitEntry,
                )]
            }
        }
    }

    /// Rows matching the current query, ranked; unfiltered rows keep section order. A page
    /// lists its own rows, filtered unless it takes an entry.
    pub fn palette_visible(&self) -> Vec<PaletteRow> {
        let page = self.nav.palette.page();
        let query = if page.is_entry() {
            String::new()
        } else {
            self.nav.palette.query.text.clone()
        };
        let source = if *page == PalettePage::Root {
            self.palette_rows()
        } else {
            self.palette_page_rows(page)
        };
        // The saved-conversation page already merged, ordered and filtered its
        // host results (including server-side body matches), so do not re-rank them.
        if *page == PalettePage::Conversations {
            return source;
        }
        let mut scored: Vec<(u8, usize, PaletteRow)> = source
            .into_iter()
            .enumerate()
            .filter_map(|(i, row)| match_score(&row, &query).map(|s| (s, i, row)))
            .collect();
        if !query.trim().is_empty() {
            scored.sort_by_key(|(s, i, _)| (*s, *i));
        }
        let mut rows: Vec<PaletteRow> = scored.into_iter().map(|(_, _, row)| row).collect();
        if *page == PalettePage::Root && !query.trim().is_empty() {
            let found = self.palette_search_rows(&rows);
            rows.extend(found);
        }
        rows
    }

    /// Visible rows grouped under section headings; a query flattens them. The open agent's
    /// rows, like a page's, set their settings and Close apart behind a divider.
    pub fn palette_groups(&self) -> Vec<PaletteGroup> {
        let rows = self.palette_visible();
        let page = self.nav.palette.page();
        let filtered = !page.is_entry() && !self.nav.palette.query.text.trim().is_empty();
        if filtered {
            let (found, commands): (Vec<_>, Vec<_>) = rows
                .into_iter()
                .enumerate()
                .partition(|(_, row)| row.section == PaletteSection::Search);
            let divider = !commands.is_empty();
            return [(commands, false), (found, divider)]
                .into_iter()
                .filter(|(rows, _)| !rows.is_empty())
                .map(|(rows, divider)| PaletteGroup {
                    title: None,
                    divider,
                    rows,
                })
                .collect();
        }
        let on_page = *page != PalettePage::Root;
        let current_title = self.active_session().map(|s| s.title.clone());
        let mut groups: Vec<PaletteGroup> = Vec::new();
        let mut last: Option<(PaletteSection, PaletteCluster)> = None;
        for (i, row) in rows.into_iter().enumerate() {
            let key = (row.section, row.cluster());
            if last == Some(key) {
                if let Some(g) = groups.last_mut() {
                    g.rows.push((i, row));
                }
                continue;
            }
            let same_section = last.is_some_and(|(section, _)| section == row.section);
            last = Some(key);
            let (title, divider) = if on_page {
                (None, !groups.is_empty())
            } else if same_section {
                (None, true)
            } else if row.section == PaletteSection::Current {
                (Some(current_title.clone().unwrap_or_else(|| "Current".into())), false)
            } else {
                (Some(row.section.title().into()), false)
            };
            groups.push(PaletteGroup {
                title,
                divider,
                rows: vec![(i, row)],
            });
        }
        groups
    }

    fn clamp_palette_highlight(&mut self) {
        let len = self.palette_visible().len();
        let p = &mut self.nav.palette;
        if len == 0 {
            p.highlighted = 0;
        } else if p.highlighted >= len {
            p.highlighted = len - 1;
        }
    }

    pub fn palette_query_changed(&mut self) {
        self.nav.palette.highlighted = 0;
        self.nav.palette.armed = None;
        self.resume_palette_query_changed();
    }

    pub fn palette_move(&mut self, delta: i32) {
        let len = self.palette_visible().len() as i32;
        if len == 0 {
            return;
        }
        let p = &mut self.nav.palette;
        p.armed = None;
        p.highlighted = ((p.highlighted as i32 + delta).rem_euclid(len)) as usize;
        let highlighted = p.highlighted;
        if matches!(self.nav.palette.page(), PalettePage::Conversations)
            && highlighted + 3 >= len as usize
        {
            self.resume_palette_load_more();
        }
    }

    pub fn palette_hover(&mut self, index: usize) {
        if self.nav.palette.highlighted != index {
            self.nav.palette.highlighted = index;
            self.nav.palette.armed = None;
        }
    }

    pub fn palette_run_highlighted(&mut self) {
        let rows = self.palette_visible();
        let Some(row) = rows.get(self.nav.palette.highlighted).cloned() else {
            return;
        };
        self.palette_run(row);
    }

    pub fn palette_run_index(&mut self, index: usize) {
        self.nav.palette.highlighted = index;
        self.palette_run_highlighted();
    }

    fn palette_run(&mut self, row: PaletteRow) {
        let row_id = row.id.clone();
        if row.confirmation.is_some() && self.nav.palette.armed.as_deref() != Some(row.id.as_str())
        {
            self.nav.palette.armed = Some(row.id.clone());
            return;
        }
        // Pages and choices keep the palette open.
        if self.palette_drill(&row.action) {
            return;
        }
        match row.action.clone() {
            PaletteAction::ChooseTarget(id) => {
                self.choose_launch_target(&id);
                self.nav.palette.armed = None;
                self.palette_pop();
                return;
            }
            PaletteAction::ChooseHarness(harness) => {
                self.choose_launch_harness(harness);
                self.nav.palette.armed = None;
                self.palette_pop();
                return;
            }
            PaletteAction::ChoosePreset(index) => {
                self.shell.launch_preset = index;
                self.nav.palette.armed = None;
                self.palette_pop();
                return;
            }
            PaletteAction::ChooseWorktree(id) => {
                self.shell.launch_worktree = id;
                self.sandboxes.clear_eligibility();
                self.ensure_launch_sandbox_eligibility();
                self.nav.palette.armed = None;
                self.palette_pop();
                return;
            }
            PaletteAction::ChoosePlacement(placement) => {
                self.choose_launch_placement(placement);
                self.nav.palette.armed = None;
                self.palette_pop();
                return;
            }
            PaletteAction::ChooseConversationHost(project) => {
                self.resume_set_host_filter(&project);
                self.nav.palette.armed = None;
                self.palette_pop();
                self.nav.palette.highlighted = 0;
                return;
            }
            PaletteAction::RetryConversations(project) => {
                self.nav.palette.armed = None;
                self.resume_retry_source(&project);
                return;
            }
            PaletteAction::LoadMoreConversations => {
                self.nav.palette.armed = None;
                self.resume_palette_load_more();
                return;
            }
            _ => {}
        }
        let text = self.nav.palette.query.text.trim().to_owned();
        let entry = self.nav.palette.entry().cloned();
        if matches!(row.action, PaletteAction::RenameAgent) && text.is_empty() {
            self.nav.palette.error = Some("Type a name.".into());
            return;
        }
        // The hero's own launch needs a first message, so the palette's launch over it does too.
        if matches!(row.action, PaletteAction::LaunchAgent)
            && text.is_empty()
            && self.tab == Tab::NewConversation
        {
            self.nav.palette.error = Some("Type a first message to launch from here.".into());
            return;
        }
        // Keep the palette open with the block reason if New sandbox cannot launch now
        // (e.g. settings refreshing/disabled, unsupported harness, missing token, or folder ineligible).
        if matches!(row.action, PaletteAction::LaunchAgent)
            && let Some(reason) = self.launch_sandbox_block_reason()
        {
            self.nav.palette.error = Some(reason);
            return;
        }
        if let Some(entry) = &entry
            && matches!(
                row.action,
                PaletteAction::SubmitEntry | PaletteAction::SubmitEntryRestart
            )
        {
            let valid = match entry.kind {
                PaletteEntryKind::Timer => text
                    .split_whitespace()
                    .next()
                    .and_then(parse_duration_seconds)
                    .is_some_and(|seconds| seconds > 0.0),
                _ => !text.is_empty(),
            };
            if !valid {
                // Validate before closing so typos can be fixed inline.
                self.nav.palette.error = Some(entry.required_error().into());
                return;
            }
        }
        // Closing would lose what was typed.
        if self.nav.palette.page().is_entry()
            && let Some(message) = self.palette_connection_error()
        {
            self.nav.palette.error = Some(message);
            return;
        }
        // Renames stay open until the server answers, so a refusal is shown here and can be
        // corrected without losing the page. Demo renames settle locally and close.
        if matches!(row.action, PaletteAction::RenameAgent) {
            self.usage_telemetry_record_command(&row.id);
            self.palette_rename_agent(&text);
            return;
        }
        if let Some(entry) = &entry
            && matches!(row.action, PaletteAction::SubmitEntry)
            && entry.kind == PaletteEntryKind::Text
            && entry.command.starts_with("process:rename:")
        {
            let command = entry.command.clone();
            self.usage_telemetry_record_command(&command);
            let previous = entry.value.clone();
            self.palette_rename_process(&command, &text, Some(&previous));
            return;
        }
        let command_id = match &row.action {
            PaletteAction::TimerPreset(_) => None,
            PaletteAction::SubmitEntry | PaletteAction::SubmitEntryRestart
                if entry.as_ref().is_some_and(|entry| entry.kind == PaletteEntryKind::Timer) =>
            {
                None
            }
            PaletteAction::SubmitEntry | PaletteAction::SubmitEntryRestart => {
                entry.as_ref().map(|entry| entry.command.clone())
            }
            PaletteAction::LaunchAgent => {
                Some(format!("spawn:agent:{}", self.shell.launch_harness.as_str()))
            }
            PaletteAction::Server { id, .. } => Some(id.clone()),
            PaletteAction::ResumeConversation(id) => Some(format!("history:resume:{id}")),
            _ => Some(row.id.clone()),
        };
        if let Some(id) = command_id {
            self.usage_telemetry_record_command(&id);
        }
        if self.palette_try_paired_command(&row, entry.as_ref(), &text) {
            return;
        }
        if let PaletteAction::ResumeConversation(id) = &row.action {
            let id = id.clone();
            if self.resume_from_palette(&row_id, &id) {
                self.close_palette();
            }
            return;
        }
        self.close_palette();
        match row.action {
            PaletteAction::Configure { selector, value } => {
                self.configure_selector(&selector, &value)
            }
            // Handled above so a failed live rename stays on the page with its error.
            PaletteAction::RenameAgent => {}
            PaletteAction::Copy(text) => self.nav.palette.pending_copy = Some(text),
            PaletteAction::CloseAgent(id) => self.ask_close_session(&id),
            PaletteAction::NewConversation => self.open_new_conversation(),
            PaletteAction::NewProject => self.open_new_project(),
            PaletteAction::StopResponse => self.interrupt_agent(),
            PaletteAction::ReviewChanges => self.open_tab(Tab::Diff),
            PaletteAction::ToggleSessionContext => {
                self.context.sidebar_open = true;
                self.ensure_session_context_loaded();
                self.ensure_context_loaded();
            }
            PaletteAction::ProjectPage(kind) => {
                self.context.page = kind;
                self.open_tab(Tab::ProjectPages);
            }
            PaletteAction::GotoSession(id) => self.select_session(&id),
            PaletteAction::GotoNativeAgent {
                session_id,
                task_id,
            } => {
                self.open_native_agent(&session_id, &task_id);
            }
            PaletteAction::GotoProject(id) => {
                if self.conversation.native_agent.is_some() {
                    self.close_task();
                }
                self.select_project(&id);
            }
            PaletteAction::OpenHistory {
                project,
                conversation,
                message,
            } => self.palette_open_history(project.as_deref(), &conversation, message.as_deref()),
            PaletteAction::GotoTerminal(pty) => self.select_pty(&pty),
            PaletteAction::Server { id, confirmation } => {
                if id == RESTART_AGENTS_COMMAND {
                    self.shell.feedback =
                        Some((Feedback::Notice("Restarting agents…".into()), None));
                }
                self.palette_send_run(&id, confirmation.is_some());
            }
            PaletteAction::OpenSettings => {
                self.open_settings(super::settings::SettingsSection::LookAndFeel);
            }
            PaletteAction::OpenFeed => self.open_tab(Tab::Feed),
            PaletteAction::OpenUsage => self.open_tab(Tab::Usage),
            PaletteAction::OpenSandboxes => self.open_tab(Tab::Sandboxes),
            PaletteAction::OpenRoutines => self.open_routines_list(),
            PaletteAction::LaunchAgent => self.palette_launch_agent(&text),
            PaletteAction::ResumeConversation(_) => {}
            PaletteAction::RestartAgent => self.restart_agent(row.confirmation.is_some()),
            PaletteAction::HandoffAgent => self.open_handoff_active(),
            PaletteAction::SubmitEntry => self.palette_submit_entry(entry.as_ref(), &text, false),
            PaletteAction::SubmitEntryRestart => {
                self.palette_submit_entry(entry.as_ref(), &text, true);
            }
            PaletteAction::TimerPreset(duration) => {
                self.palette_set_timer(entry.as_ref(), &duration, "");
            }
            PaletteAction::OpenSelector { .. }
            | PaletteAction::OpenRename
            | PaletteAction::OpenSubagents
            | PaletteAction::OpenTimers
            | PaletteAction::OpenLaunch
            | PaletteAction::OpenLaunchField(_)
            | PaletteAction::ChooseTarget(_)
            | PaletteAction::ChooseHarness(_)
            | PaletteAction::ChoosePreset(_)
            | PaletteAction::ChooseWorktree(_)
            | PaletteAction::ChoosePlacement(_)
            | PaletteAction::OpenConversations
            | PaletteAction::ChooseConversationHost(_)
            | PaletteAction::OpenConversationHosts
            | PaletteAction::RetryConversations(_)
            | PaletteAction::LoadMoreConversations
            | PaletteAction::OpenActions { .. }
            | PaletteAction::OpenEntry(_) => {}
        }
    }

    /// Opens the page a row drills into. Returns true when the row was a page.
    fn palette_drill(&mut self, action: &PaletteAction) -> bool {
        match action {
            PaletteAction::OpenSelector { id, label } => self.palette_push(PalettePage::Selector {
                id: id.clone(),
                label: label.clone(),
            }),
            PaletteAction::OpenRename => {
                let draft = self
                    .palette_current_session()
                    .cloned()
                    .map(|session| self.rename_draft_for_session(&session));
                self.nav.palette.rename_draft = draft;
                self.palette_push(PalettePage::Rename)
            }
            PaletteAction::OpenSubagents => self.palette_push(PalettePage::Subagents),
            PaletteAction::OpenTimers => self.palette_push(PalettePage::Timers),
            PaletteAction::OpenLaunch => {
                self.sandboxes.reset_launch_choice();
                self.ensure_launch_sandbox_data();
                self.palette_push(PalettePage::Launch);
            }
            PaletteAction::OpenLaunchField(field) => {
                self.palette_push(PalettePage::LaunchField(*field))
            }
            PaletteAction::OpenConversations => {
                self.palette_push(PalettePage::Conversations);
                self.resume_palette_open();
            }
            PaletteAction::OpenConversationHosts => {
                self.palette_push(PalettePage::ConversationHosts);
            }
            PaletteAction::OpenActions { command, title } => {
                self.palette_push(PalettePage::Actions {
                    command: command.clone(),
                    title: title.clone(),
                })
            }
            PaletteAction::OpenEntry(entry) => self.palette_push(PalettePage::Entry(entry.clone())),
            _ => return false,
        }
        true
    }

    /// `POST /api/commands/run` for a row's command, with `confirmed` when it asked.
    fn palette_send_run(&mut self, id: &str, confirmed: bool) {
        let mut input = Map::new();
        if confirmed {
            input.insert("confirmed".into(), Value::Bool(true));
        }
        self.palette_send_run_input(id, input);
    }

    fn palette_send_run_input(&mut self, id: &str, input: Map<String, Value>) {
        if !self.can_change() {
            return;
        }
        let Some(net) = self.net.clone().filter(|_| self.conn == ConnState::Live) else {
            return;
        };
        let reply = if id == QUIT_COMMAND {
            self.quit = Quit::Stopping;
            PALETTE_QUIT_ID
        } else {
            PALETTE_RUN_ID
        };
        net.send(NetCommand::HttpPost {
            id: reply.into(),
            path: "/api/commands/run".into(),
            body: Some(json!({
                "id": id,
                "context": self.palette_context(),
                "input": input,
            })),
        });
    }

    /// Runs an entry page's command with its text (`entryCommands` and `execute`).
    fn palette_submit_entry(&mut self, entry: Option<&PaletteEntry>, text: &str, restart: bool) {
        let Some(entry) = entry else { return };
        match entry.kind {
            PaletteEntryKind::Todo => {
                self.context.todo_draft = TextEdit::new(text);
                self.create_todo(false);
                self.context.page = ProjectPageKind::Todos;
                self.open_tab(Tab::ProjectPages);
            }
            PaletteEntryKind::Scratchpad => {
                self.context.scratchpad_draft = TextEdit::new(text);
                self.create_scratchpad(false);
                self.context.page = ProjectPageKind::Scratchpads;
                self.open_tab(Tab::ProjectPages);
            }
            PaletteEntryKind::Timer => {
                let (duration, message) = text
                    .split_once(char::is_whitespace)
                    .map(|(duration, message)| (duration, message.trim()))
                    .unwrap_or((text, ""));
                self.palette_set_timer(Some(entry), duration, message);
            }
            PaletteEntryKind::Process => {
                let mut input = Map::new();
                input.insert("command".into(), Value::String(text.to_owned()));
                if restart {
                    input.insert("auto_restart".into(), Value::Bool(true));
                }
                let command = entry.command.clone();
                self.palette_send_run_input(&command, input);
            }
            PaletteEntryKind::Text => {
                if entry.command.starts_with("process:rename:") {
                    let command = entry.command.clone();
                    let previous = entry.value.clone();
                    self.palette_rename_process(&command, text, Some(&previous));
                    return;
                }
                let key = match entry.command.as_str() {
                    "worktree:link" => "worktree_path",
                    "worktree:create" => "name",
                    _ => "path",
                };
                let mut input = Map::new();
                input.insert(key.into(), Value::String(text.to_owned()));
                let command = entry.command.clone();
                self.palette_send_run_input(&command, input);
            }
        }
    }

    /// `POST /api/timers`: a delay timer that calls the agent back. The first word is its
    /// duration; the rest is what it sends when it fires.
    fn palette_set_timer(&mut self, entry: Option<&PaletteEntry>, duration: &str, message: &str) {
        let Some(owner) = entry
            .and_then(|entry| entry.command.strip_prefix("timer:set:"))
            .filter(|owner| !owner.is_empty())
        else {
            return;
        };
        let Some(seconds) = parse_duration_seconds(duration).filter(|seconds| *seconds > 0.0)
        else {
            return;
        };
        if let Some(entry) = entry {
            self.usage_telemetry_record_command(&entry.command);
        }
        let mut body = json!({ "seconds": seconds, "owner_process_id": owner });
        if !message.is_empty() {
            body["label"] = Value::String(message.to_owned());
            body["body"] = Value::String(message.to_owned());
        }
        if !self.can_change() {
            return;
        }
        let Some(net) = self.net.clone().filter(|_| self.conn == ConnState::Live) else {
            return;
        };
        net.send(NetCommand::HttpPost {
            id: PALETTE_RUN_ID.into(),
            path: "/api/timers".into(),
            body: Some(body),
        });
    }

    /// Launch with the page's choices and the text as its first message.
    fn palette_launch_agent(&mut self, prompt: &str) {
        self.launch_with_prompt(Some(prompt));
    }

    fn palette_connection_error(&self) -> Option<String> {
        match self.conn {
            ConnState::Demo => None,
            ConnState::Live if self.workbench_missing() => {
                Some("Workspace unavailable. Try again when it reconnects.".into())
            }
            ConnState::Live if self.net.is_none() => Some("No connection to the server.".into()),
            ConnState::Live => None,
            ConnState::Connecting | ConnState::Disconnected | ConnState::AuthRequired => {
                Some("No connection to the server.".into())
            }
        }
    }

    fn rename_name_error(name: &str) -> Option<String> {
        if name.is_empty() {
            Some("Type a name.".into())
        } else if name.chars().count() > 500 {
            Some("A name needs 1 to 500 characters".into())
        } else {
            None
        }
    }

    /// Apply an agent rename locally (Demo) or show it optimistically and build its
    /// allowlisted `PUT /api/processes/{process}/name` request. The target and its paired
    /// host identity are the ones pinned when the rename page opened.
    fn prepare_session_rename(
        &mut self,
        draft: &RenameDraft,
        name: &str,
    ) -> Result<Option<NetCommand>, String> {
        let name = name.trim();
        if let Some(error) = Self::rename_name_error(name) {
            return Err(error);
        }
        self.validate_rename_draft(draft)?;
        let RenameTarget::Session {
            session_id,
            process_id,
        } = &draft.target
        else {
            return Err("This agent is no longer available.".into());
        };
        let Some(session) = self.sessions.iter().find(|session| session.id == *session_id) else {
            return Err("This agent is no longer available.".into());
        };
        let previous_name = session.title.clone();
        let target = draft.target.clone();
        if self
            .nav
            .palette
            .pending_renames
            .iter()
            .any(|pending| !pending.acked && pending.target == target)
        {
            return Err("A rename is already in progress.".into());
        }
        if previous_name == name {
            return Ok(None);
        }
        self.nav
            .palette
            .pending_renames
            .retain(|pending| !(pending.acked && pending.target == target));
        if self.conn == ConnState::Demo {
            if let Some(session) =
                self.sessions.iter_mut().find(|session| session.id == *session_id)
            {
                session.title = name.to_owned();
            }
            return Ok(None);
        }
        self.nav.palette.rename_seq = self.nav.palette.rename_seq.wrapping_add(1).max(1);
        let token = self.nav.palette.rename_seq;
        self.nav.palette.pending_renames.push(PendingRename {
            token,
            target,
            previous_name,
            requested_name: name.to_owned(),
            host: draft.host.clone(),
            host_id: draft.host_id.clone(),
            acked: false,
            acked_generation: None,
        });
        self.nav.palette.rename_attempt = Some(token);
        if let Some(session) = self.sessions.iter_mut().find(|session| session.id == *session_id) {
            session.title = name.to_owned();
        }
        self.nav.palette.error = None;
        Ok(Some(rename_process_command(token, process_id, name)))
    }

    /// Process rows use the same owner route; its process id may be host-qualified too.
    fn prepare_process_rename(
        &mut self,
        draft: &RenameDraft,
        name: &str,
        previous_hint: Option<&str>,
    ) -> Result<Option<NetCommand>, String> {
        let name = name.trim();
        if let Some(error) = Self::rename_name_error(name) {
            return Err(error);
        }
        self.validate_rename_draft(draft)?;
        let RenameTarget::Process { process_id } = &draft.target else {
            return Err("This process is no longer available.".into());
        };
        let previous_name = match self.processes.iter().find(|p| p.id == *process_id) {
            Some(process) => process.name.clone(),
            None => previous_hint.unwrap_or_default().to_owned(),
        };
        let target = draft.target.clone();
        if self
            .nav
            .palette
            .pending_renames
            .iter()
            .any(|pending| !pending.acked && pending.target == target)
        {
            return Err("A rename is already in progress.".into());
        }
        if previous_name == name {
            return Ok(None);
        }
        self.nav
            .palette
            .pending_renames
            .retain(|pending| !(pending.acked && pending.target == target));
        if self.conn == ConnState::Demo {
            if let Some(process) =
                self.processes.iter_mut().find(|process| process.id == *process_id)
            {
                process.name = name.to_owned();
            }
            return Ok(None);
        }
        self.nav.palette.rename_seq = self.nav.palette.rename_seq.wrapping_add(1).max(1);
        let token = self.nav.palette.rename_seq;
        self.nav.palette.pending_renames.push(PendingRename {
            token,
            target,
            previous_name,
            requested_name: name.to_owned(),
            host: draft.host.clone(),
            host_id: draft.host_id.clone(),
            acked: false,
            acked_generation: None,
        });
        self.nav.palette.rename_attempt = Some(token);
        if let Some(process) = self.processes.iter_mut().find(|process| process.id == *process_id) {
            process.name = name.to_owned();
        }
        self.nav.palette.error = None;
        Ok(Some(rename_process_command(token, process_id, name)))
    }

    fn finish_rename_result(&mut self, result: Result<Option<NetCommand>, String>) {
        match result {
            Ok(Some(command)) => {
                let Some(net) = self.net.clone().filter(|_| self.conn == ConnState::Live) else {
                    self.nav.palette.rename_attempt = None;
                    self.nav.palette.error = Some("No connection to the server.".into());
                    return;
                };
                net.send(command);
            }
            Ok(None) => self.close_palette(),
            Err(message) => self.nav.palette.error = Some(message),
        }
    }

    /// Rename the pinned agent target through the same allowlisted route Vue uses, keeping
    /// its title until a snapshot confirms or a refusal rolls it back.
    fn palette_rename_agent(&mut self, name: &str) {
        let Some(draft) = self.nav.palette.rename_draft.clone() else {
            self.nav.palette.error = Some("This agent is no longer available.".into());
            return;
        };
        let result = self.prepare_session_rename(&draft, name);
        self.finish_rename_result(result);
    }

    fn palette_rename_process(&mut self, command: &str, name: &str, previous_hint: Option<&str>) {
        let Some(process_id) = command.strip_prefix("process:rename:").filter(|id| !id.is_empty())
        else {
            self.nav.palette.error = Some("This process is no longer available.".into());
            return;
        };
        let Some(draft) = self.nav.palette.rename_draft.clone() else {
            self.nav.palette.error = Some("This process is no longer available.".into());
            return;
        };
        if draft.target
            != (RenameTarget::Process {
                process_id: process_id.to_owned(),
            })
        {
            self.nav.palette.error = Some("This process is no longer available.".into());
            return;
        }
        let result = self.prepare_process_rename(&draft, name, previous_hint);
        self.finish_rename_result(result);
    }

    /// Keyboard for the palette and its global shortcut. Returns true when consumed.
    ///
    /// `Cmd+K` / `Ctrl+K` toggles; while open, `Up`/`Down` move, `Enter` runs (twice for a
    /// confirmation) and `Escape` disarms, then leaves a page, then closes. `Tab` opens the
    /// highlighted row's page like Vue's prevented Tab, `Shift+Tab` leaves the page, and
    /// `Backspace` in an empty query leaves a page.
    pub fn palette_key(&mut self, ev: &KeyEvent) -> bool {
        let shortcut = ev.is_command('k')
            || ((ev.mods.cmd || ev.mods.ctrl || ev.mods.logo)
                && !ev.mods.alt
                && matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("k")));
        if shortcut {
            if !self.nav.palette.open && self.has_blocking_modal() {
                return false;
            }
            // `CommandPalette.vue`: a second Ctrl+K (not Meta) on the empty catalogue hands
            // ^K to the visible terminal instead of closing the palette over it. Meta is
            // reported as `logo` (Command also sets `logo` on macOS).
            let ctrl_only = ev.mods.ctrl && !ev.mods.logo;
            let terminal_visible = self.tab == Tab::Terminal
                || (self.shell.terminal_drawer_open && !self.tab.is_standalone());
            if ctrl_only
                && self.nav.palette.open
                && !self.nav.palette.on_page()
                && self.nav.palette.query.text.trim().is_empty()
                && terminal_visible
                && !self.has_blocking_modal()
            {
                self.close_palette();
                self.send_terminal_bytes("\u{b}");
                return true;
            }
            self.toggle_palette();
            return true;
        }
        let plain = !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.logo;
        if !self.nav.palette.open {
            // The sidebar's view options menu closes on Escape, like the kit's menus.
            if ev.key == Key::Escape && plain && self.nav.sidebar.view_options_open {
                self.close_sidebar_view_options();
                return true;
            }
            return false;
        }
        match ev.key {
            Key::Down if plain => {
                self.palette_move(1);
                true
            }
            Key::Up if plain => {
                self.palette_move(-1);
                true
            }
            Key::Enter if plain => {
                self.palette_run_highlighted();
                true
            }
            Key::Escape if plain => {
                let disarmed = self.nav.palette.armed.take().is_some();
                if disarmed {
                    // Out of the confirmation only.
                } else if self.nav.palette.on_page() {
                    self.palette_pop();
                } else {
                    self.close_palette();
                }
                true
            }
            Key::Tab if !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd && !ev.mods.logo => {
                // Vue's palette prevents Tab, so focus never leaves the query.
                if ev.mods.shift {
                    if self.nav.palette.on_page() {
                        self.palette_pop();
                    }
                } else {
                    self.palette_tab_open();
                }
                true
            }
            Key::Backspace
                if plain
                    && self.nav.palette.on_page()
                    && self.nav.palette.query.text.is_empty() =>
            {
                self.palette_pop();
                true
            }
            _ => false,
        }
    }

    /// `handleTab`: opens the highlighted row's page or its further actions. Vue prevents Tab,
    /// so ordinary rows leave nothing to focus.
    fn palette_tab_open(&mut self) -> bool {
        let Some(row) = self.palette_visible().get(self.nav.palette.highlighted).cloned() else {
            return false;
        };
        if self.palette_drill(&row.action) {
            return true;
        }
        if row.actions {
            self.palette_push(PalettePage::Actions {
                command: row.id,
                title: row.label.trim_end_matches('…').trim().to_owned(),
            });
            return true;
        }
        false
    }

    // ── Hero launcher ──────────────────────────────────────────────────────

    /// The `NewConversation` hero: a project with nothing open starts its next agent here.
    pub fn open_new_conversation(&mut self) {
        self.invalidate_attachment_picker();
        self.tab = Tab::NewConversation;
        self.shell.notification_tray_open = false;
        self.shell.launch_error = None;
        self.shell.launch_target = None;
        self.shell.launch_target_combo.close();
        self.sandboxes.reset_launch_choice();
        self.shell.launch_preset = 0;
        self.shell.launch_worktree = self
            .selected_worktree_id
            .clone()
            .filter(|id| self.launch_worktrees().iter().any(|w| &w.id == id));
        self.nav.launcher = LauncherState::default();
        self.reroute_launch_attachments(false);
        if self.mobile_screen == MobileScreen::Home {
            self.mobile_screen = MobileScreen::Detail;
            crate::history::push_detail();
        }
        self.shell.mobile_section = MobileSection::Threads;
        self.ensure_mention_host_data();
        self.normalise_launch_harness();
        self.ensure_launch_sandbox_data();
    }

    /// The agent CLIs the HarnessFan offers, in `claude, codex, opencode, agy` order: a
    /// paired project's own installations once read, else this host's snapshot, else every
    /// harness (demo).
    pub fn launch_harnesses(&self) -> Vec<HarnessId> {
        if let Some(host) = self.launch_target_host() {
            return self.launch_host_harnesses(&host).unwrap_or_default();
        }
        let installed: Vec<HarnessId> = self
            .held_workbench
            .as_ref()
            .map(|held| {
                HarnessId::ALL
                    .into_iter()
                    .filter(|id| {
                        held.snapshot.harnesses.iter().any(|h| {
                            h.harness == *id
                                && h.status == patterm_protocol::harnesses::HarnessStatus::Available
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if installed.is_empty() && self.live_hydrated && self.held_workbench.is_some() {
            return Vec::new();
        }
        if installed.is_empty() {
            HarnessId::ALL.to_vec()
        } else {
            installed
        }
    }

    pub fn choose_launch_harness(&mut self, harness: HarnessId) {
        if self.shell.launch_harness != harness {
            self.nav.launcher = LauncherState::default();
            self.shell.launch_harness = harness;
            self.shell.launch_preset = 0;
            self.shell.launch_error = None;
        }
    }

    /// Hero send: launches through the same flow as the New agent dialog.
    pub fn launch_from_hero(&mut self) {
        self.launch_agent();
    }

    /// `POST /api/agents` answered (`LaunchedAgent`): leave the hero for the new agent.
    pub(crate) fn launcher_on_launch_reply(&mut self, ok: bool, result: Option<&Value>) {
        let Some((project, sent, files)) = self.shell.launch_origin.take() else {
            return;
        };
        if !ok {
            return;
        }
        let owner = super::conversation::UploadOwner::Launch(project.clone());
        if let Some(items) = self.supplemental_files.get_mut(&owner) {
            items.retain(|file| !files.contains(&file.id));
        }
        if self.selected_project_id.as_ref() != Some(&project) {
            if self.shell.launch_drafts.get(&project).is_some_and(|draft| draft.text == sent) {
                self.shell.launch_drafts.remove(&project);
            }
            return;
        }
        if self.shell.launch_prompt.text != sent || self.shell.launch_prompt.is_composing() {
            return;
        }
        self.shell.launch_prompt = TextEdit::new("");
        if self.tab != Tab::NewConversation {
            return;
        }
        if let Some(sid) = result
            .and_then(|v| v.get("session_id").or_else(|| v.get("sessionId")))
            .and_then(Value::as_str)
        {
            self.switch_session(Some(sid.to_owned()));
            self.tab = Tab::Conversation;
        }
    }

    // ── Sidebar view ───────────────────────────────────────────────────────

    /// The sessions the sidebar lists: the selected project's, or every shown project's in
    /// Threads.
    pub fn sidebar_scope(&self) -> Vec<&SessionEntry> {
        if self.nav.sidebar.all_agents {
            return self.threads_scope();
        }
        let pid = self.selected_project_id.as_deref();
        let hidden = self.unlisted_sessions();
        self.sessions
            .iter()
            .filter(|s| !hidden.contains(&s.id) && pid.is_none_or(|p| s.project_id == p))
            .collect()
    }

    /// The family roots in `scope`: agents whose parent isn't listed beside them.
    pub fn family_roots<'a>(scope: &[&'a SessionEntry]) -> Vec<&'a SessionEntry> {
        scope
            .iter()
            .copied()
            .filter(|sess| {
                sess.parent_id.as_deref().is_none_or(|pid| !scope.iter().any(|x| x.id == pid))
            })
            .collect()
    }

    /// Whether anyone in the family rooted at `root` waits on the user (`familyAttention`),
    /// counting a stopped member that is kept for its subagents and native children that
    /// failed. Native children contribute once per child.
    pub fn family_waiting(scope: &[&SessionEntry], root: &SessionEntry) -> bool {
        fn needs(x: &SessionEntry) -> bool {
            session_attention(x) || x.native_tasks().any(native_task_attention)
        }
        fn any_below(scope: &[&SessionEntry], id: &str) -> bool {
            scope.iter().any(|x| {
                x.parent_id.as_deref() == Some(id) && (needs(x) || any_below(scope, &x.id))
            })
        }
        needs(root) || any_below(scope, &root.id)
    }

    /// Families in the sidebar's scope that need the user, leaving out snoozed families
    /// (`waitingCount` in `SidebarList.vue`).
    pub fn sidebar_waiting_count(&self) -> usize {
        let scope = self.sidebar_scope();
        Self::family_roots(&scope)
            .into_iter()
            .filter(|root| !root.is_snoozed() && Self::family_waiting(&scope, root))
            .count()
    }

    /// The most urgent unread notification on a process (`unreadUrgency`).
    pub fn unread_urgency(&self, process_id: &str) -> Option<NotificationUrgency> {
        self.shell.unread_urgency(process_id)
    }

    pub fn toggle_only_waiting(&mut self) {
        self.nav.sidebar.only_waiting = !self.nav.sidebar.only_waiting;
    }

    pub fn toggle_sidebar_view_options(&mut self) {
        self.nav.sidebar.view_options_open = !self.nav.sidebar.view_options_open;
    }

    pub fn close_sidebar_view_options(&mut self) {
        self.nav.sidebar.view_options_open = false;
    }

    pub fn sidebar_view_option(&self, option: SidebarViewOption) -> bool {
        let v = &self.nav.sidebar;
        match option {
            SidebarViewOption::GroupByStatus => v.group_by_status,
            SidebarViewOption::GroupByDay => v.group_by_day,
            SidebarViewOption::GroupByProject => v.group_by_project,
            SidebarViewOption::SortByActivity => v.sort_by_activity,
            SidebarViewOption::HideWorking => v.hide_working,
            SidebarViewOption::ShowSnoozed => v.show_snoozed,
            SidebarViewOption::ShowBotAgents => v.show_bot_agents,
        }
    }

    /// Flips one view option; the menu stays open, as Vue's `@select.prevent` keeps it.
    pub fn toggle_sidebar_view_option(&mut self, option: SidebarViewOption) {
        let on = !self.sidebar_view_option(option);
        let v = &mut self.nav.sidebar;
        let slot = match option {
            // One grouping at a time.
            SidebarViewOption::GroupByStatus => {
                v.group_by_day &= !on;
                &mut v.group_by_status
            }
            SidebarViewOption::GroupByDay => {
                v.group_by_status &= !on;
                &mut v.group_by_day
            }
            SidebarViewOption::GroupByProject => &mut v.group_by_project,
            SidebarViewOption::SortByActivity => &mut v.sort_by_activity,
            SidebarViewOption::HideWorking => &mut v.hide_working,
            SidebarViewOption::ShowSnoozed => &mut v.show_snoozed,
            SidebarViewOption::ShowBotAgents => &mut v.show_bot_agents,
        };
        *slot = on;
        self.save_sidebar_view();
    }

    /// Whether anyone in the family rooted at `root` is working (`familyStatus` ==
    /// `working`): a family waiting on the user never counts.
    pub fn family_working(scope: &[&SessionEntry], root: &SessionEntry) -> bool {
        fn busy(x: &SessionEntry) -> bool {
            x.activity.is_working() || x.native_tasks().any(native_task_working)
        }
        fn any_below(scope: &[&SessionEntry], id: &str) -> bool {
            scope
                .iter()
                .any(|x| x.parent_id.as_deref() == Some(id) && (busy(x) || any_below(scope, &x.id)))
        }
        !Self::family_waiting(scope, root) && (busy(root) || any_below(scope, &root.id))
    }

    /// The newest activity anywhere in a family (`familyActivityAt`).
    pub fn family_activity_at<'a>(scope: &[&'a SessionEntry], root: &'a SessionEntry) -> &'a str {
        let mut latest = root.activity_at.as_deref().unwrap_or("");
        for x in scope.iter().filter(|x| x.parent_id.as_deref() == Some(root.id.as_str())) {
            let at = Self::family_activity_at(scope, x);
            if at > latest {
                latest = at;
            }
        }
        latest
    }

    /// The sidebar's families after "Needs you", Hide working and Sort by recent activity,
    /// under their headings: days in Threads (`all`) with Group by day, each split by project
    /// with Then by project, or statuses with Group by status. Snoozed families come last,
    /// when shown (`groups` in `SidebarList.vue`).
    pub fn sidebar_sections<'a>(
        &'a self,
        scope: &[&'a SessionEntry],
        all: bool,
    ) -> Vec<SidebarSection<'a>> {
        let view = &self.nav.sidebar;
        let mut roots = Self::family_roots(scope);
        if view.hide_working {
            roots.retain(|root| !Self::family_working(scope, root));
        }
        if view.sort_by_activity {
            // Stable: ties keep the order given.
            roots.sort_by(|a, b| {
                Self::family_activity_at(scope, b).cmp(Self::family_activity_at(scope, a))
            });
        }
        let (mut snoozed, mut roots): (Vec<_>, Vec<_>) =
            roots.into_iter().partition(|root| root.is_snoozed());
        if view.only_waiting {
            roots.retain(|root| Self::family_waiting(scope, root));
        }
        if view.only_waiting || !view.show_snoozed {
            snoozed.clear();
        }
        let section = |group, roots| SidebarSection {
            group,
            groups: vec![SidebarProjectGroup {
                project_id: None,
                roots,
            }],
        };
        let mut sections: Vec<SidebarSection> = if all && view.group_by_day {
            ListGroup::DAYS
                .into_iter()
                .map(|day| {
                    let in_day =
                        roots.iter().copied().filter(|s| self.session_day(s) == day).collect();
                    if view.group_by_project {
                        SidebarSection {
                            group: Some(day),
                            groups: self.by_project(in_day),
                        }
                    } else {
                        section(Some(day), in_day)
                    }
                })
                .collect()
        } else if view.group_by_status {
            ListGroup::STATUSES
                .into_iter()
                .map(|status| {
                    let of = |root: &&SessionEntry| self.family_group(scope, root) == status;
                    section(Some(status), roots.iter().copied().filter(of).collect())
                })
                .collect()
        } else {
            vec![section(None, roots)]
        };
        sections.push(section(Some(ListGroup::Snoozed), snoozed));
        sections.retain(|section| !section.is_empty());
        sections
    }

    /// Splits families by project, in the projects' order.
    fn by_project<'a>(&self, roots: Vec<&'a SessionEntry>) -> Vec<SidebarProjectGroup<'a>> {
        let mut ids: Vec<&str> = Vec::new();
        for p in &self.projects {
            if roots.iter().any(|x| x.project_id == p.id) {
                ids.push(&p.id);
            }
        }
        for x in &roots {
            if !ids.contains(&x.project_id.as_str()) {
                ids.push(&x.project_id);
            }
        }
        ids.into_iter()
            .map(|pid| SidebarProjectGroup {
                project_id: Some(pid.to_owned()),
                roots: roots.iter().copied().filter(|x| x.project_id == pid).collect(),
            })
            .collect()
    }

    pub fn toggle_all_agents(&mut self) {
        self.nav.sidebar.all_agents = !self.nav.sidebar.all_agents;
    }

    pub fn toggle_family(&mut self, root_id: &str) {
        let folded = &mut self.nav.sidebar.folded_families;
        if !folded.remove(root_id) {
            folded.insert(root_id.to_owned());
        }
    }

    pub fn toggle_list_group(&mut self, group: ListGroup) {
        let folded = &mut self.nav.sidebar.folded_groups;
        if !folded.remove(group.id()) {
            folded.insert(group.id().to_owned());
        }
    }

    /// Which day group a session falls in, from its last activity.
    pub fn session_day(&self, sess: &SessionEntry) -> ListGroup {
        let today = self.nav.today_override.as_deref().and_then(parse_day).or_else(today_days);
        match (today, sess.activity_at.as_deref().and_then(parse_day)) {
            (Some(t), Some(d)) if d >= t => ListGroup::Today,
            (Some(t), Some(d)) if d == t - 1 => ListGroup::Yesterday,
            (None, _) => ListGroup::Today,
            _ => ListGroup::Earlier,
        }
    }

    /// Owned running processes started by an agent (`processesByOwner`).
    pub fn owned_processes(&self, process_id: &str) -> Vec<&super::types::ProcessEntry> {
        self.processes
            .iter()
            .filter(|p| p.owner_process_id.as_deref() == Some(process_id))
            .collect()
    }

    // ── ContextHeader popovers ────────────────────────────────────────────

    pub fn toggle_context_popover(&mut self, which: ContextPopover) {
        self.nav.add_step = None;
        self.context.link_form_open = false;
        if self.nav.popover == Some(which) {
            self.nav.popover = None;
        } else {
            self.nav.popover = Some(which);
            self.ensure_session_context_loaded();
            self.ensure_context_loaded();
        }
    }

    pub fn close_context_popover(&mut self) {
        self.nav.popover = None;
        self.nav.add_step = None;
        self.context.link_form_open = false;
    }

    /// Step the `+` list into one of its pickers, or back out with `None`.
    pub fn choose_add_step(&mut self, step: Option<AddStep>) {
        self.nav.add_step = step;
        self.context.link_form_open = step == Some(AddStep::Link);
        if step == Some(AddStep::Link) {
            self.context.link_draft = TextEdit::new("");
        }
        self.ensure_context_loaded();
    }

    /// The root of the agent's family, following parents while they're listed.
    pub fn family_root_id(&self, session_id: &str) -> String {
        let mut id = session_id.to_owned();
        let mut guard = 0;
        while let Some(parent) = self
            .sessions
            .iter()
            .find(|s| s.id == id)
            .and_then(|s| s.parent_id.clone())
            .filter(|p| self.sessions.iter().any(|s| &s.id == p))
        {
            id = parent;
            guard += 1;
            if guard > 64 {
                break;
            }
        }
        id
    }

    /// Every session in the family rooted at `root_id`, root first.
    pub fn family_sessions(&self, root_id: &str) -> Vec<&SessionEntry> {
        let mut out: Vec<&SessionEntry> =
            self.sessions.iter().filter(|s| s.id == root_id).collect();
        let mut i = 0;
        while i < out.len() {
            let id = out[i].id.clone();
            out.extend(
                self.sessions.iter().filter(|s| s.parent_id.as_deref() == Some(id.as_str())),
            );
            i += 1;
        }
        out
    }

    /// The rest of the agent's family (`useAgentFamily` `agents`).
    pub fn family_agents(&self, session_id: &str) -> Vec<&SessionEntry> {
        let root = self.family_root_id(session_id);
        self.family_sessions(&root).into_iter().filter(|s| s.id != session_id).collect()
    }

    /// Servers the agent's family started, then preview links (`familyServers`).
    pub fn family_servers(&self, session_id: &str) -> Vec<FamilyServer> {
        let root = self.family_root_id(session_id);
        let mut out: Vec<FamilyServer> = self
            .family_sessions(&root)
            .into_iter()
            .flat_map(|member| self.owned_processes(&member.process_id))
            .map(|p| FamilyServer {
                key: p.id.clone(),
                label: p.name.clone(),
                port: command_port(&p.command).map(str::to_owned),
                pty_process_id: Some(p.pty_process_id.clone()),
                activity: Some(p.activity),
                url: None,
            })
            .collect();
        out.extend(
            self.context
                .session_references
                .iter()
                .filter(|r| r.resource_type == "preview")
                .map(|r| FamilyServer {
                    key: r.id.clone(),
                    label: r
                        .title
                        .clone()
                        .or_else(|| r.identifier.clone())
                        .unwrap_or_else(|| r.url.clone()),
                    port: None,
                    pty_process_id: None,
                    activity: None,
                    url: Some(r.url.clone()),
                }),
        );
        out
    }

    /// Post a session context write through the project's context API. Replies on the
    /// `ctx:…:mutate` channel, which refreshes the lists.
    fn session_context_mutate(&mut self, op: &str, body: Value) {
        if self.conn != ConnState::Live {
            return;
        }
        let Some(net) = self.net.clone() else { return };
        let project_id = self.context_project_id().unwrap_or_default();
        net.send(NetCommand::HttpPost {
            id: format!("ctx:{}:mutate", self.context.seq),
            path: format!("/api/projects/{}/context/{op}", url_encode_component(&project_id)),
            body: Some(body),
        });
    }

    /// Link a project worktree to the agent (`worktree_attach`).
    pub fn link_session_worktree(&mut self, worktree_id: &str) {
        if !self.can_change() {
            return;
        }
        let Some(session_id) = self.context_session_id() else {
            return;
        };
        if !self.context.session_worktrees.iter().any(|w| w.id == worktree_id)
            && let Some(w) = self.context.worktrees.iter().find(|w| w.id == worktree_id)
        {
            self.context.session_worktrees.push(SessionWorktree {
                id: w.id.clone(),
                branch: w.branch.clone(),
                worktree_path: w.worktree_path.clone(),
                repo_path: w.repo_path.clone(),
                linked_at: None,
                own: false,
            });
        }
        self.session_context_mutate(
            "worktree_attach",
            json!({ "worktree_id": worktree_id, "session_id": session_id }),
        );
        self.close_context_popover();
        self.context_bump();
    }

    /// `ContextWorktreeRow` Unlink (`worktree_detach`). The agent's own worktree stays.
    pub fn unlink_session_worktree(&mut self, worktree_id: &str) {
        if !self.can_change() {
            return;
        }
        let Some(session_id) = self.context_session_id() else {
            return;
        };
        self.context.session_worktrees.retain(|w| w.own || w.id != worktree_id);
        self.session_context_mutate(
            "worktree_detach",
            json!({ "worktree_id": worktree_id, "session_id": session_id }),
        );
        self.context_bump();
    }

    /// Assign a project todo to the agent (`todo_assign`).
    pub fn assign_session_todo(&mut self, todo_id: &str) {
        if !self.can_change() {
            return;
        }
        let Some(session_id) = self.context_session_id() else {
            return;
        };
        if !self.context.session_todos.iter().any(|t| t.id == todo_id)
            && let Some(t) = self.context.todos.iter().find(|t| t.id == todo_id)
        {
            let mut t = t.clone();
            t.assignments.push(session_id.clone());
            self.context.session_todos.push(t);
        }
        self.session_context_mutate(
            "todo_assign",
            json!({ "todo_id": todo_id, "assignee_id": session_id }),
        );
        self.close_context_popover();
        self.context_bump();
    }

    /// `ContextTodoRow` Unassign (`todo_unassign`).
    pub fn unassign_session_todo(&mut self, todo_id: &str) {
        if !self.can_change() {
            return;
        }
        let Some(session_id) = self.context_session_id() else {
            return;
        };
        self.context.session_todos.retain(|t| t.id != todo_id);
        if let Some(t) = self.context.todos.iter_mut().find(|t| t.id == todo_id) {
            t.assignments.retain(|a| a != &session_id);
        }
        self.session_context_mutate(
            "todo_unassign",
            json!({ "todo_id": todo_id, "assignee_id": session_id }),
        );
        self.context_bump();
    }

    /// Attach a project scratchpad to the agent (`scratchpad_attach`).
    pub fn attach_session_scratchpad(&mut self, scratchpad_id: &str) {
        if !self.can_change() {
            return;
        }
        let Some(session_id) = self.context_session_id() else {
            return;
        };
        if !self.context.session_scratchpads.iter().any(|p| p.id == scratchpad_id)
            && let Some(p) = self.context.scratchpads.iter().find(|p| p.id == scratchpad_id)
        {
            self.context.session_scratchpads.push(p.clone());
        }
        self.session_context_mutate(
            "scratchpad_attach",
            json!({ "scratchpad_id": scratchpad_id, "session_id": session_id }),
        );
        self.close_context_popover();
        self.context_bump();
    }

    /// `ContextScratchpadRow` Detach (`scratchpad_detach`).
    pub fn detach_session_scratchpad(&mut self, scratchpad_id: &str) {
        if !self.can_change() {
            return;
        }
        let Some(session_id) = self.context_session_id() else {
            return;
        };
        self.context.session_scratchpads.retain(|p| p.id != scratchpad_id);
        self.session_context_mutate(
            "scratchpad_detach",
            json!({ "scratchpad_id": scratchpad_id, "session_id": session_id }),
        );
        self.context_bump();
    }

    /// `ContextPinBar` Pin: keep the list beside the conversation, in a tile where there is
    /// room for one, else in the Session context panel.
    pub fn pin_context_popover(&mut self, which: ContextPopover) {
        self.close_context_popover();
        if self.pins_available()
            && let Some(kind) = PinKind::of_popover(which)
        {
            self.pin(kind);
        } else {
            self.context.sidebar_open = true;
        }
        self.ensure_session_context_loaded();
        self.ensure_context_loaded();
    }

    /// `ContextPinBar` Tab: add the list to the tile last used, as a tab.
    pub fn tab_context_popover(&mut self, which: ContextPopover) {
        self.close_context_popover();
        if let Some(kind) = PinKind::of_popover(which) {
            self.pin_as_tab(kind);
        }
    }

    /// Open the list as its project page.
    pub fn page_context_popover(&mut self, which: ContextPopover) {
        let Some(page) = which.page() else {
            return;
        };
        self.close_context_popover();
        self.context.page = page;
        self.open_tab(Tab::ProjectPages);
    }

    /// Record a worktree's `+additions -deletions` from a `diff:` reply.
    pub(crate) fn note_worktree_stats(&mut self, request: &str, additions: u64, deletions: u64) {
        let wt = request.rsplit_once(':').map(|(w, _)| w).unwrap_or(request);
        self.nav.worktree_stats.insert(wt.to_owned(), (additions, deletions));
    }
}

#[cfg(test)]
mod sidebar_view_tests {
    use super::*;
    use patterm_protocol::projects::ProjectKind;

    use crate::state::ProjectEntry;

    fn session(
        id: &str,
        project: &str,
        activity: &str,
        at: &str,
        parent: Option<&str>,
    ) -> SessionEntry {
        SessionEntry {
            native_agents: Vec::new(),
            id: id.into(),
            project_id: project.into(),
            title: id.into(),
            process_id: format!("process_{id}"),
            status: "running".into(),
            activity: activity.into(),
            harness: "claude".into(),
            model: None,
            host: None,
            status_label: None,
            asking: None,
            close_request: None,
            snooze: None,
            parent_id: parent.map(str::to_owned),
            activity_at: Some(at.into()),
            goal: None,
            placement: patterm_protocol::sandboxes::SessionPlacement::Local,
            sandbox: None,
        }
    }

    fn project(id: &str) -> ProjectEntry {
        ProjectEntry {
            id: id.into(),
            name: id.to_uppercase(),
            path: format!("/srv/{id}"),
            kind: ProjectKind::Workspace,
            host: None,
            host_id: None,
            remotes: Vec::new(),
            logo: None,
        }
    }

    #[test]
    fn timers_list_soonest_first_and_a_paired_hosts_only_lead_to_their_agent() {
        let mut s = threads();
        let timer = |id: &str, owner: &str, status: &str, at: Value| {
            json!({
                "id": id, "kind": "delay", "status": status, "ownerProcessId": owner,
                "watched": [], "body": "", "label": id, "firesAtUnixMs": at,
                "pausedRemainingMs": null, "createdAtUnixMs": 1
            })
        };
        let owner = s.sessions[0].process_id.clone();
        s.sessions[1].process_id = "desk:process_9".into();
        let project = json!({
            "project": {
                "id": "alpha", "name": "Alpha", "path": "/srv/alpha", "kind": "workspace",
                "createdAt": "", "updatedAt": "", "contextRevision": 1
            },
            "projectSessions": [], "processes": [], "worktrees": [],
            "timers": [
                timer("paused", &owner, "paused", Value::Null),
                timer("late", &owner, "pending", json!(now_ms() + 7_200_000)),
                timer("desk:soon", "desk:process_9", "pending", json!(now_ms() + 90_000)),
            ]
        });
        s.held_workbench = Some(crate::state::workbench::HeldWorkbench {
            epoch: "e".into(),
            version: 1,
            snapshot: patterm_protocol::workbench::WorkbenchSnapshot {
                projects: vec![serde_json::from_value(project).unwrap()],
                harnesses: vec![],
                sidebar_state: Default::default(),
                terminal_available: false,
            },
        });
        let timers = s.palette_timer_commands();
        let actions = |i: usize| -> Vec<&str> {
            timers[i].actions.iter().map(|action| action.id.as_str()).collect()
        };
        assert_eq!(timers[0].id, "timer:desk:soon");
        assert_eq!(actions(0), ["goto:b1"]);
        assert_eq!(actions(1), ["timer:pause:late", "goto:a1", "timer:cancel:late"]);
        assert_eq!(actions(2), ["timer:resume:paused", "goto:a1", "timer:cancel:paused"]);
        assert!(timers[0].hint.as_deref().unwrap().starts_with("1m "));
        assert!(timers[2].hint.as_deref().unwrap().starts_with("Paused · "));

        s.open_palette();
        s.palette_push(PalettePage::Actions {
            command: timers[1].id.clone(),
            title: "late".into(),
        });
        let rows = s.palette_visible();
        assert_eq!(rows[1].action, PaletteAction::GotoSession("a1".into()));
        assert_eq!(rows[2].cluster(), PaletteCluster::Danger);
    }

    /// Threads over two projects: three agents today across both, one yesterday.
    fn threads() -> AppState {
        let mut s = AppState::demo();
        s.nav.today_override = Some("2026-12-10".into());
        s.projects = vec![project("alpha"), project("beta")];
        s.sessions = vec![
            session("a1", "alpha", "idle", "2026-12-10T09:00:00Z", None),
            session("b1", "beta", "idle", "2026-12-10T11:00:00Z", None),
            session("a2", "alpha", "idle", "2026-12-10T10:00:00Z", None),
            session("b2", "beta", "idle", "2026-12-09T12:00:00Z", None),
        ];
        s.nav.sidebar = SidebarViewState {
            all_agents: true,
            ..SidebarViewState::default()
        };
        s
    }

    fn ids(section: &SidebarSection<'_>) -> Vec<String> {
        section.roots().map(|x| x.id.clone()).collect()
    }

    #[test]
    fn defaults_match_the_vue_view_options() {
        let v = SidebarViewState::default();
        assert!(v.group_by_day && v.sort_by_activity);
        assert!(!v.group_by_project && !v.hide_working && !v.view_options_open);
    }

    fn listed(s: &AppState) -> Vec<(Option<ListGroup>, Vec<String>)> {
        let scope = s.sidebar_scope();
        s.sidebar_sections(&scope, s.nav.sidebar.all_agents)
            .iter()
            .map(|section| (section.group, ids(section)))
            .collect()
    }

    #[test]
    fn grouping_by_status_takes_turns_with_grouping_by_day() {
        let mut s = threads();
        s.sessions[0].activity = "permission".into();
        s.sessions[1].activity = "working".into();
        s.toggle_sidebar_view_option(SidebarViewOption::GroupByStatus);
        assert!(!s.nav.sidebar.group_by_day);
        assert_eq!(
            listed(&s),
            [
                (Some(ListGroup::NeedsYou), vec!["a1".to_owned()]),
                (Some(ListGroup::Working), vec!["b1".to_owned()]),
                (Some(ListGroup::Idle), vec!["a2".to_owned(), "b2".to_owned()]),
            ]
        );
        // A project's own list has no days, but can be grouped by status.
        s.nav.sidebar.all_agents = false;
        s.selected_project_id = Some("beta".into());
        assert_eq!(listed(&s).len(), 2);
        s.toggle_sidebar_view_option(SidebarViewOption::GroupByDay);
        assert!(!s.nav.sidebar.group_by_status);
        assert_eq!(listed(&s)[0].0, None);
    }

    #[test]
    fn snoozed_agents_are_hidden_until_shown_under_their_own_heading() {
        let mut s = threads();
        s.sessions[1].snooze = Some(patterm_protocol::snooze::AgentSnooze {
            snoozed_at: Some("2026-12-10T11:30:00Z".into()),
            reminder: None,
        });
        let all = |s: &AppState| listed(s).into_iter().flat_map(|(_, ids)| ids).collect::<Vec<_>>();
        assert_eq!(all(&s), ["a2", "a1", "b2"]);
        s.toggle_sidebar_view_option(SidebarViewOption::ShowSnoozed);
        assert_eq!(
            listed(&s).last(),
            Some(&(Some(ListGroup::Snoozed), vec!["b1".to_owned()]))
        );
        s.nav.sidebar.only_waiting = true;
        assert!(all(&s).is_empty(), "a sleeping agent doesn't need the user");
        // An agent that has ended no longer sleeps.
        s.nav.sidebar.only_waiting = false;
        s.sessions[1].status = "exited".into();
        assert!(listed(&s).iter().all(|(group, _)| *group != Some(ListGroup::Snoozed)));
    }

    #[test]
    fn agents_bots_started_can_be_hidden_with_those_they_started() {
        use patterm_protocol::workbench::WorkbenchRead;
        let project = |id: &str, kind: &str, sessions: serde_json::Value| {
            serde_json::json!({
                "project": {
                    "id": id, "name": id, "path": "/srv", "kind": kind,
                    "snoozedUntil": null, "contextRevision": 0
                },
                "projectSessions": sessions, "processes": [], "worktrees": [], "timers": []
            })
        };
        let agent = |id: &str, parent: Option<&str>| {
            serde_json::json!({
                "id": id, "parentId": null, "processId": format!("process_{id}"),
                "parentProcessId": parent, "processStatus": "running", "sessionRole": "agent",
                "resumeStatus": "resumable", "activity": "idle", "backgroundTasks": 0,
                "startedAt": "2026-12-15T09:00:00Z", "exitedAt": null, "title": id,
                "harness": "claude"
            })
        };
        let projects = [
            project("bots", "bots", serde_json::json!([agent("bot", None)])),
            project(
                "alpha",
                "workspace",
                serde_json::json!([
                    agent("grandchild", Some("process_child")),
                    agent("child", Some("process_bot")),
                    agent("mine", None),
                ]),
            ),
        ];
        let snapshot = serde_json::from_value(serde_json::json!({
            "projects": projects, "harnesses": [], "sidebarState": {}, "terminalAvailable": false
        }))
        .unwrap();
        let mut app = AppState::live();
        let mut held = None;
        crate::state::workbench::apply_read(
            &mut held,
            WorkbenchRead::Snapshot {
                epoch: "e".into(),
                version: 1,
                snapshot,
            },
        );
        app.held_workbench = held;
        app.sync_from_held_workbench();
        let shown = |app: &AppState| {
            let mut ids: Vec<String> = app.threads_scope().iter().map(|s| s.id.clone()).collect();
            ids.sort();
            ids
        };
        assert_eq!(shown(&app), ["child", "grandchild", "mine"]);
        app.toggle_sidebar_view_option(SidebarViewOption::ShowBotAgents);
        assert_eq!(shown(&app), ["mine"]);
    }

    #[test]
    fn correctness_day_groups_use_the_viewers_midnight() {
        let stamp = "2026-12-08T23:30:00Z";
        let local = jiff::tz::TimeZone::system().to_datetime(stamp.parse().unwrap());
        assert_eq!(parse_day(stamp), parse_day(&local.date().to_string()));
        assert_eq!(
            super::super::context::day_label(stamp, parse_day(&local.date().to_string()).unwrap()),
            "Today"
        );
    }

    #[test]
    fn days_mix_projects_newest_first_until_then_by_project_splits_them() {
        let mut s = threads();
        let scope = s.sidebar_scope();
        let sections = s.sidebar_sections(&scope, true);
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].group, Some(ListGroup::Today));
        assert_eq!(sections[0].groups.len(), 1);
        assert_eq!(sections[0].groups[0].project_id, None);
        assert_eq!(ids(&sections[0]), ["b1", "a2", "a1"]);
        assert_eq!(sections[1].group, Some(ListGroup::Yesterday));
        drop(sections);
        drop(scope);

        s.toggle_sidebar_view_option(SidebarViewOption::GroupByProject);
        let scope = s.sidebar_scope();
        let sections = s.sidebar_sections(&scope, true);
        let today = &sections[0];
        let split: Vec<(Option<&str>, Vec<&str>)> = today
            .groups
            .iter()
            .map(|g| {
                (
                    g.project_id.as_deref(),
                    g.roots.iter().map(|x| x.id.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            split,
            [
                (Some("alpha"), vec!["a2", "a1"]),
                (Some("beta"), vec!["b1"])
            ],
            "a day splits by project in the projects' order, newest first within each"
        );
        assert_eq!(sections[1].groups.len(), 1);
        assert_eq!(sections[1].groups[0].project_id.as_deref(), Some("beta"));
    }

    #[test]
    fn group_by_day_off_flattens_and_sort_off_keeps_the_given_order() {
        let mut s = threads();
        s.toggle_sidebar_view_option(SidebarViewOption::GroupByDay);
        let scope = s.sidebar_scope();
        let sections = s.sidebar_sections(&scope, true);
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].group, None);
        assert_eq!(ids(&sections[0]), ["b1", "a2", "a1", "b2"]);
        drop(sections);
        drop(scope);

        s.toggle_sidebar_view_option(SidebarViewOption::SortByActivity);
        let scope = s.sidebar_scope();
        let sections = s.sidebar_sections(&scope, true);
        assert_eq!(ids(&sections[0]), ["a1", "b1", "a2", "b2"]);
        // A project's list never groups by day, even with the option on.
        let s2 = threads();
        let scope2 = s2.sidebar_scope();
        let sections2 = s2.sidebar_sections(&scope2, false);
        assert_eq!(sections2.len(), 1);
        assert_eq!(sections2[0].group, None);
    }

    #[test]
    fn hide_working_drops_busy_families_unless_they_need_you() {
        let mut s = threads();
        s.sessions[0].activity = "working".into(); // a1 works
        // b1 is idle, but its subagent thinks.
        s.sessions
            .push(session("b1s", "beta", "thinking", "2026-12-10T11:30:00Z", Some("b1")));
        // a2 works and asks a question: it still needs you.
        s.sessions[2].activity = "working".into();
        s.sessions[2].asking = Some("Ship it?".into());
        s.toggle_sidebar_view_option(SidebarViewOption::HideWorking);
        let scope = s.sidebar_scope();
        let sections = s.sidebar_sections(&scope, true);
        let listed: Vec<String> = sections.iter().flat_map(ids).collect();
        assert_eq!(listed, ["a2", "b2"]);
    }

    #[test]
    fn ready_to_close_is_not_needs_you_in_palette_or_filter() {
        let mut s = threads();
        let close = patterm_protocol::workbench::CloseRequestDto {
            summary: "Done".into(),
            requested_at: "2026-12-15T09:00:00Z".into(),
        };
        let mut ready = session("ready", "alpha", "idle", "2026-12-10T12:00:00Z", None);
        ready.close_request = Some(close.clone());
        let mut ready_alone = session("ready2", "alpha", "idle", "2026-12-10T12:01:00Z", None);
        ready_alone.close_request = Some(close);
        let ask = session("ask", "alpha", "question", "2026-12-10T12:02:00Z", None);
        assert_eq!(
            session_subject(&ready),
            "Claude Code · Idle",
            "ready-to-close is not Needs you in palette"
        );
        assert_eq!(
            session_subject(&ask),
            "Claude Code · Needs you",
            "real input stays Needs you"
        );
        s.sessions.push(ready);
        s.sessions.push(ready_alone);
        s.sessions.push(session(
            "readyask",
            "alpha",
            "question",
            "2026-12-10T12:03:00Z",
            Some("ready"),
        ));
        s.toggle_only_waiting();
        let scope = s.sidebar_scope();
        let sections = s.sidebar_sections(&scope, true);
        let listed: Vec<String> = sections.iter().flat_map(ids).collect();
        assert_eq!(
            listed,
            ["ready"],
            "ready parent stays only for its genuinely waiting child"
        );
    }

    #[test]
    fn view_options_menu_opens_and_closes() {
        let mut s = threads();
        s.toggle_sidebar_view_options();
        assert!(s.nav.sidebar.view_options_open);
        s.toggle_sidebar_view_option(SidebarViewOption::HideWorking);
        assert!(
            s.nav.sidebar.view_options_open,
            "toggling an option keeps the menu open"
        );
        assert!(s.sidebar_view_option(SidebarViewOption::HideWorking));
        s.close_sidebar_view_options();
        assert!(!s.nav.sidebar.view_options_open);
    }

    #[test]
    fn remote_palette_rename_uses_allowlisted_route_and_holds_through_stale_snapshots() {
        use patterm_protocol::workbench::{WorkbenchRead, WorkbenchSnapshot};
        let snapshot = |title: &str, host_id: &str, version: u64| {
            let project = serde_json::json!({
                "project": {
                    "id": "workstation:proj_remote", "name": "Remote", "path": "/srv/remote",
                    "kind": "workspace", "snoozedUntil": null, "contextRevision": 0,
                    "host": "workstation", "hostId": host_id
                },
                "projectSessions": [{
                    "id": "workstation:session_1",
                    "parentId": null,
                    "processId": "workstation:process_7",
                    "processStatus": "running",
                    "sessionRole": "agent",
                    "resumeStatus": "resumable",
                    "activity": "idle",
                    "backgroundTasks": 0,
                    "startedAt": "2026-12-15T09:00:00Z",
                    "exitedAt": null,
                    "title": title,
                    "harness": "claude",
                    "host": "workstation"
                }],
                "processes": [], "worktrees": [], "timers": []
            });
            WorkbenchRead::Snapshot {
                epoch: "e1".into(),
                version,
                snapshot: WorkbenchSnapshot {
                    projects: vec![serde_json::from_value(project).unwrap()],
                    harnesses: Vec::new(),
                    sidebar_state: Default::default(),
                    terminal_available: false,
                },
            }
        };
        let mut app = AppState::live();
        app.conn = ConnState::Live;
        let mut held = None;
        assert_eq!(
            crate::state::workbench::apply_read(
                &mut held,
                snapshot("Old name", "host_original", 1)
            ),
            (true, false)
        );
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert_eq!(app.sessions[0].title, "Old name");
        assert!(app.open_agent_rename("workstation:session_1"));
        assert_eq!(app.nav.palette.page(), &PalettePage::Rename);
        assert_eq!(app.nav.palette.query.text, "Old name");
        app.nav.palette.query = TextEdit::new("New name");
        let draft = app.nav.palette.rename_draft.clone().expect("pinned rename draft");

        // The request targets the owner route Vue uses, with the qualified id in one
        // encoded path segment so the relay unqualifies it for the owning host.
        let command = app
            .prepare_session_rename(&draft, "New name")
            .unwrap()
            .expect("live rename request");
        let (id, path, body) = match command {
            NetCommand::HttpPut { id, path, body } => (id, path, body),
            other => panic!("expected PUT, got {other:?}"),
        };
        assert_eq!(id, "palette_rename:1");
        assert_eq!(path, "/api/processes/workstation%3Aprocess_7/name");
        assert_eq!(body, Some(serde_json::json!({ "name": "New name" })));
        match rename_process_command(2, "process_7", "Local") {
            NetCommand::HttpPut { path, .. } => {
                assert_eq!(path, "/api/processes/process_7/name")
            }
            other => panic!("expected local PUT, got {other:?}"),
        }
        assert_eq!(app.sessions[0].title, "New name");

        // A stale snapshot with the old title must not flip the optimistic row back.
        let mut held = app.held_workbench.take();
        assert_eq!(
            crate::state::workbench::apply_read(
                &mut held,
                snapshot("Old name", "host_original", 2)
            ),
            (true, false)
        );
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert_eq!(app.sessions[0].title, "New name");
        assert_eq!(app.nav.palette.pending_renames.len(), 1);

        // A refusal rolls back and leaves the reason on the still-open rename page.
        app.palette_on_reply(&id, false, None, Some("The request failed on workstation.".into()));
        assert_eq!(app.sessions[0].title, "Old name");
        assert_eq!(
            app.nav.palette.error.as_deref(),
            Some("The request failed on workstation.")
        );
        assert!(app.nav.palette.open);
        assert!(app.nav.palette.pending_renames.is_empty());

        // Success keeps the overlay until a fresh snapshot confirms the name; a later stale
        // snapshot cannot revert it, and confirming clears the pending rename.
        let draft = app.nav.palette.rename_draft.clone().expect("pinned rename draft");
        let command = app
            .prepare_session_rename(&draft, "New name")
            .unwrap()
            .expect("retry rename request");
        let id = match command {
            NetCommand::HttpPut { id, .. } => id,
            other => panic!("expected PUT, got {other:?}"),
        };
        app.palette_on_reply(&id, true, Some(serde_json::json!({ "name": "New name" })), None);
        assert!(!app.nav.palette.open);
        assert_eq!(app.nav.palette.pending_renames.len(), 1);
        assert!(app.nav.palette.pending_renames[0].acked);
        let mut held = app.held_workbench.take();
        crate::state::workbench::apply_read(&mut held, snapshot("Old name", "host_original", 3));
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert_eq!(app.sessions[0].title, "New name");
        let mut held = app.held_workbench.take();
        assert_eq!(
            crate::state::workbench::apply_read(
                &mut held,
                snapshot("New name", "host_original", 4)
            ),
            (true, false)
        );
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert!(app.nav.palette.pending_renames.is_empty());
        assert_eq!(app.sessions[0].title, "New name");

        // Rehydrating a fresh client from the authoritative snapshot keeps the new title.
        let mut rehydrated = AppState::live();
        let mut held = None;
        crate::state::workbench::apply_read(&mut held, snapshot("New name", "host_original", 4));
        rehydrated.held_workbench = held;
        rehydrated.sync_from_held_workbench();
        assert_eq!(rehydrated.sessions[0].title, "New name");
        assert_eq!(rehydrated.sessions[0].process_id, "workstation:process_7");

        // An acknowledged overlay must not hide a later authoritative rename from another
        // client or host indefinitely.
        assert!(app.open_agent_rename("workstation:session_1"));
        let draft = app.nav.palette.rename_draft.clone().expect("pinned rename draft");
        let command = app
            .prepare_session_rename(&draft, "Second name")
            .unwrap()
            .expect("second rename request");
        let id = match command {
            NetCommand::HttpPut { id, .. } => id,
            other => panic!("expected PUT, got {other:?}"),
        };
        app.palette_on_reply(&id, true, Some(serde_json::json!({ "name": "Second name" })), None);
        assert_eq!(app.nav.palette.pending_renames.len(), 1);
        let mut held = app.held_workbench.take();
        crate::state::workbench::apply_read(
            &mut held,
            snapshot("Authoritative other", "host_original", 5),
        );
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert_eq!(app.sessions[0].title, "Authoritative other");
        assert!(app.nav.palette.pending_renames.is_empty());
    }

    #[test]
    fn a_page_submitted_offline_stays_open_with_its_text() {
        let mut app = AppState::demo();
        app.open_palette();
        app.palette_drill(&PaletteAction::OpenEntry(PaletteEntry {
            command: "timer:set:process_1".into(),
            title: "Set timer".into(),
            placeholder: String::new(),
            kind: PaletteEntryKind::Timer,
            value: String::new(),
        }));
        app.nav.palette.query = TextEdit::new("10m check the build");
        app.conn = ConnState::Disconnected;
        app.palette_run_highlighted();
        let palette = &app.nav.palette;
        assert!(palette.open && palette.entry().is_some());
        assert_eq!(palette.query.text, "10m check the build");
        assert_eq!(palette.error.as_deref(), Some("No connection to the server."));
    }

    #[test]
    fn remote_rename_offline_refusal_disconnect_and_replacement_host_are_safe() {
        use patterm_protocol::workbench::{WorkbenchRead, WorkbenchSnapshot};
        let snapshot = |host_id: &str, title: &str, version: u64| {
            let project = serde_json::json!({
                "project": {
                    "id": "workstation:proj_remote", "name": "Remote", "path": "/srv/remote",
                    "kind": "workspace", "snoozedUntil": null, "contextRevision": 0,
                    "host": "workstation", "hostId": host_id
                },
                "projectSessions": [{
                    "id": "workstation:session_1",
                    "parentId": null,
                    "processId": "workstation:process_7",
                    "processStatus": "running",
                    "sessionRole": "agent",
                    "resumeStatus": "resumable",
                    "activity": "idle",
                    "backgroundTasks": 0,
                    "startedAt": "2026-12-15T09:00:00Z",
                    "exitedAt": null,
                    "title": title,
                    "harness": "claude",
                    "host": "workstation"
                }],
                "processes": [], "worktrees": [], "timers": []
            });
            WorkbenchRead::Snapshot {
                epoch: "e1".into(),
                version,
                snapshot: WorkbenchSnapshot {
                    projects: vec![serde_json::from_value(project).unwrap()],
                    harnesses: Vec::new(),
                    sidebar_state: Default::default(),
                    terminal_available: false,
                },
            }
        };
        let mut app = AppState::live();
        app.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        let mut held = None;
        crate::state::workbench::apply_read(
            &mut held,
            snapshot("host_original", "Original title", 1),
        );
        app.held_workbench = held;
        app.sync_from_held_workbench();

        // Offline refuses before any optimistic edit or request.
        app.conn = ConnState::Disconnected;
        assert!(app.open_agent_rename("workstation:session_1"));
        app.nav.palette.query = TextEdit::new("Offline name");
        app.palette_run_highlighted();
        assert_eq!(app.nav.palette.error.as_deref(), Some("No connection to the server."));
        assert_eq!(app.sessions[0].title, "Original title");
        assert!(app.nav.palette.pending_renames.is_empty());

        // Disconnect abandons an in-flight rename, rolls back, and ignores its late reply.
        // The open rename page is voided, so reconnecting cannot dispatch to a reevaluated
        // target from the same page.
        app.conn = ConnState::Live;
        let draft = app.nav.palette.rename_draft.clone().expect("pinned rename draft");
        let command = app
            .prepare_session_rename(&draft, "Pending name")
            .unwrap()
            .expect("live rename request");
        let id = match command {
            NetCommand::HttpPut { id, .. } => id,
            other => panic!("expected PUT, got {other:?}"),
        };
        assert_eq!(app.sessions[0].title, "Pending name");
        app.palette_on_disconnect();
        assert_eq!(app.sessions[0].title, "Original title");
        assert!(app.nav.palette.pending_renames.is_empty());
        assert!(app.nav.palette.rename_draft.is_none());
        assert!(app.nav.palette.error.is_none());
        app.palette_on_reply(&id, false, None, Some("Connection lost".into()));
        assert!(app.nav.palette.error.is_none());
        assert_eq!(app.sessions[0].title, "Original title");
        let mut held = Some(app.held_workbench.take().unwrap());
        crate::state::workbench::apply_read(
            &mut held,
            snapshot("host_original", "Original title", 2),
        );
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert_eq!(app.sessions[0].title, "Original title");
        assert!(app.nav.palette.pending_renames.is_empty());
        app.nav.palette.query = TextEdit::new("Stale page name");
        app.palette_run_highlighted();
        assert_eq!(
            app.nav.palette.error.as_deref(),
            Some("This agent is no longer available.")
        );
        assert_eq!(app.sessions[0].title, "Original title");
        assert!(app.nav.palette.pending_renames.is_empty());

        // Re-pairing replacement host under the same name must not inherit the overlay or
        // the old host's late reply.
        app.conn = ConnState::Live;
        assert!(app.open_agent_rename("workstation:session_1"));
        let draft = app.nav.palette.rename_draft.clone().expect("pinned rename draft");
        let command = app
            .prepare_session_rename(&draft, "Ghost name")
            .unwrap()
            .expect("live rename request");
        let id = match command {
            NetCommand::HttpPut { id, .. } => id,
            other => panic!("expected PUT, got {other:?}"),
        };
        assert_eq!(app.sessions[0].title, "Ghost name");
        let mut held = Some(app.held_workbench.take().unwrap());
        crate::state::workbench::apply_read(
            &mut held,
            snapshot("host_replacement", "Replacement title", 3),
        );
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert_eq!(app.sessions[0].title, "Replacement title");
        assert!(app.nav.palette.pending_renames.is_empty());
        app.palette_on_reply(&id, true, Some(serde_json::json!({ "name": "Ghost name" })), None);
        assert_eq!(app.sessions[0].title, "Replacement title");
        app.nav.palette.query = TextEdit::new("Should not send");
        app.palette_run_highlighted();
        assert_eq!(
            app.nav.palette.error.as_deref(),
            Some("This host changed while Rename was open. Reopen Rename to try again.")
        );
        assert_eq!(app.sessions[0].title, "Replacement title");
        assert!(app.nav.palette.pending_renames.is_empty());

        // A session row whose process changed while the page was open is rejected before
        // dispatch, with no optimistic edit.
        app.nav.palette.error = None;
        assert!(app.open_agent_rename("workstation:session_1"));
        app.sessions[0].process_id = "workstation:process_77".into();
        app.nav.palette.query = TextEdit::new("Should not send either");
        app.palette_run_highlighted();
        assert_eq!(
            app.nav.palette.error.as_deref(),
            Some("This agent changed while Rename was open. Reopen Rename to try again.")
        );
        assert_eq!(app.sessions[0].title, "Replacement title");
        assert!(app.nav.palette.pending_renames.is_empty());
        app.sessions[0].process_id = "workstation:process_7".into();

        // Sidebar process rows use the same route and keep their qualified id encoded.
        app.processes.push(crate::state::ProcessEntry {
            id: "workstation:process_9".into(),
            owner_process_id: None,
            project_id: "workstation:proj_remote".into(),
            name: "Build".into(),
            command: "cargo build".into(),
            status: "running".into(),
            activity: "idle".into(),
            pty_process_id: "workstation:pty_9".into(),
            worktree_id: None,
            host: Some("workstation".into()),
        });
        assert!(!app.open_process_rename("missing"));
        assert!(app.open_process_rename("workstation:process_9"));
        assert_eq!(
            app.nav.palette.entry().map(|entry| entry.command.as_str()),
            Some("process:rename:workstation:process_9")
        );

        // A late error for an unrelated earlier rename cannot overwrite this process
        // dialog's own state, and a late success cannot close it.
        app.nav.palette.error = Some("Keep this line".into());
        assert!(app.open_agent_rename("workstation:session_1"));
        let draft = app.nav.palette.rename_draft.clone().expect("pinned rename draft");
        let command = app
            .prepare_session_rename(&draft, "Pending A")
            .unwrap()
            .expect("live rename request");
        let id_a = match command {
            NetCommand::HttpPut { id, .. } => id,
            other => panic!("expected PUT, got {other:?}"),
        };
        assert!(app.open_process_rename("workstation:process_9"));
        app.nav.palette.error = Some("Keep this line".into());
        app.palette_on_reply(&id_a, false, None, Some("Late A error".into()));
        assert_eq!(app.nav.palette.error.as_deref(), Some("Keep this line"));
        assert!(app.nav.palette.open);
        assert_eq!(
            app.nav.palette.entry().map(|entry| entry.command.as_str()),
            Some("process:rename:workstation:process_9")
        );
        assert_eq!(app.sessions[0].title, "Replacement title");
        assert!(app.nav.palette.pending_renames.is_empty());

        assert!(app.open_agent_rename("workstation:session_1"));
        let draft = app.nav.palette.rename_draft.clone().expect("pinned rename draft");
        let command = app
            .prepare_session_rename(&draft, "Pending A2")
            .unwrap()
            .expect("live rename request");
        let id_a2 = match command {
            NetCommand::HttpPut { id, .. } => id,
            other => panic!("expected PUT, got {other:?}"),
        };
        assert!(app.open_process_rename("workstation:process_9"));
        app.palette_on_reply(&id_a2, true, Some(serde_json::json!({ "name": "Pending A2" })), None);
        assert!(app.nav.palette.open);
        assert_eq!(
            app.nav.palette.entry().map(|entry| entry.command.as_str()),
            Some("process:rename:workstation:process_9")
        );
        assert_eq!(app.sessions[0].title, "Pending A2");
        assert_eq!(app.nav.palette.pending_renames.len(), 1);
        assert!(app.nav.palette.pending_renames[0].acked);

        let draft = app.nav.palette.rename_draft.clone().expect("pinned process draft");
        let command = app
            .prepare_process_rename(&draft, "New build", Some("Build"))
            .unwrap()
            .expect("live process rename request");
        match command {
            NetCommand::HttpPut { path, body, .. } => {
                assert_eq!(path, "/api/processes/workstation%3Aprocess_9/name");
                assert_eq!(body, Some(serde_json::json!({ "name": "New build" })));
            }
            other => panic!("expected PUT, got {other:?}"),
        }
        assert_eq!(app.processes[0].name, "New build");
    }

    #[test]
    fn acked_rename_accepts_an_authoritative_revert_after_a_post_ack_sync() {
        use patterm_protocol::workbench::{WorkbenchRead, WorkbenchSnapshot};
        let snapshot = |title: &str, process_name: &str, version: u64| {
            let project = serde_json::json!({
                "project": {
                    "id": "workstation:proj_remote", "name": "Remote", "path": "/srv/remote",
                    "kind": "workspace", "snoozedUntil": null, "contextRevision": 0,
                    "host": "workstation", "hostId": "host_original"
                },
                "projectSessions": [{
                    "id": "workstation:session_1",
                    "parentId": null,
                    "processId": "workstation:process_7",
                    "processStatus": "running",
                    "sessionRole": "agent",
                    "resumeStatus": "resumable",
                    "activity": "idle",
                    "backgroundTasks": 0,
                    "startedAt": "2026-12-15T09:00:00Z",
                    "exitedAt": null,
                    "title": title,
                    "harness": "claude",
                    "host": "workstation"
                }],
                "processes": [{
                    "id": "workstation:process_9",
                    "parentProcessId": null,
                    "kind": "command",
                    "name": process_name,
                    "command": "cargo build",
                    "cwd": null,
                    "argv": [],
                    "status": "running",
                    "activity": "idle",
                    "ptyProcessId": "workstation:pty_9",
                    "worktreeId": null,
                    "autoRestart": false,
                    "exitedAt": null,
                    "exitCode": null,
                    "host": "workstation"
                }],
                "worktrees": [], "timers": []
            });
            WorkbenchRead::Snapshot {
                epoch: "e1".into(),
                version,
                snapshot: WorkbenchSnapshot {
                    projects: vec![serde_json::from_value(project).unwrap()],
                    harnesses: Vec::new(),
                    sidebar_state: Default::default(),
                    terminal_available: false,
                },
            }
        };
        let mut app = AppState::live();
        app.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        app.conn = ConnState::Live;
        let mut held = None;
        crate::state::workbench::apply_read(&mut held, snapshot("Old", "Build", 1));
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert_eq!(app.sessions[0].title, "Old");
        assert_eq!(app.processes[0].name, "Build");

        // Session: A -> B acknowledged while the held snapshot is stale A; then an
        // authoritative post-ack snapshot reverts to A and must replace the overlay.
        assert!(app.open_agent_rename("workstation:session_1"));
        let draft = app.nav.palette.rename_draft.clone().expect("session draft");
        let command = app.prepare_session_rename(&draft, "New").unwrap().expect("session rename");
        let session_id = match command {
            NetCommand::HttpPut { id, .. } => id,
            other => panic!("expected PUT, got {other:?}"),
        };
        app.workbench_fetch_in_flight = false;
        let mut held = app.held_workbench.take();
        crate::state::workbench::apply_read(&mut held, snapshot("Old", "Build", 2));
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert_eq!(app.sessions[0].title, "New", "stale snapshot stays covered");
        app.palette_on_reply(&session_id, true, Some(serde_json::json!({ "name": "New" })), None);
        assert!(app.nav.palette.pending_renames[0].acked);
        app.workbench_fetch_in_flight = false;
        let mut held = app.held_workbench.take();
        crate::state::workbench::apply_read(&mut held, snapshot("Old", "Build", 3));
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert_eq!(app.sessions[0].title, "Old");
        assert!(
            app.nav.palette.pending_renames.is_empty(),
            "post-ack authoritative revert settles the overlay"
        );

        // Process: the same A -> B -> A revert.
        app.workbench_fetch_in_flight = false;
        app.workbench_fetch_dirty = false;
        assert!(app.open_process_rename("workstation:process_9"));
        let draft = app.nav.palette.rename_draft.clone().expect("process draft");
        let command = app
            .prepare_process_rename(&draft, "Renamed build", Some("Build"))
            .unwrap()
            .expect("process rename");
        let process_id = match command {
            NetCommand::HttpPut { id, .. } => id,
            other => panic!("expected PUT, got {other:?}"),
        };
        let mut held = app.held_workbench.take();
        crate::state::workbench::apply_read(&mut held, snapshot("Old", "Build", 4));
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert_eq!(app.processes[0].name, "Renamed build");
        app.palette_on_reply(
            &process_id,
            true,
            Some(serde_json::json!({ "name": "Renamed build" })),
            None,
        );
        app.workbench_fetch_in_flight = false;
        let mut held = app.held_workbench.take();
        crate::state::workbench::apply_read(&mut held, snapshot("Old", "Build", 5));
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert_eq!(app.processes[0].name, "Build");
        assert!(app.nav.palette.pending_renames.is_empty());
    }

    #[test]
    fn acked_rename_settles_on_dirty_current_reply_while_fetch_in_flight() {
        use patterm_protocol::workbench::{WorkbenchRead, WorkbenchSnapshot};
        let snapshot = |title: &str, version: u64| {
            let project = serde_json::json!({
                "project": {
                    "id": "workstation:proj_remote", "name": "Remote", "path": "/srv/remote",
                    "kind": "workspace", "snoozedUntil": null, "contextRevision": 0,
                    "host": "workstation", "hostId": "host_original"
                },
                "projectSessions": [{
                    "id": "workstation:session_1",
                    "parentId": null,
                    "processId": "workstation:process_7",
                    "processStatus": "running",
                    "sessionRole": "agent",
                    "resumeStatus": "resumable",
                    "activity": "idle",
                    "backgroundTasks": 0,
                    "startedAt": "2026-12-15T09:00:00Z",
                    "exitedAt": null,
                    "title": title,
                    "harness": "claude",
                    "host": "workstation"
                }],
                "processes": [], "worktrees": [], "timers": []
            });
            WorkbenchRead::Snapshot {
                epoch: "e1".into(),
                version,
                snapshot: WorkbenchSnapshot {
                    projects: vec![serde_json::from_value(project).unwrap()],
                    harnesses: Vec::new(),
                    sidebar_state: Default::default(),
                    terminal_available: false,
                },
            }
        };
        let mut app = AppState::live();
        app.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        app.conn = ConnState::Live;
        let mut held = None;
        crate::state::workbench::apply_read(&mut held, snapshot("Old", 1));
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert!(app.open_agent_rename("workstation:session_1"));
        let draft = app.nav.palette.rename_draft.clone().expect("draft");
        let command = app.prepare_session_rename(&draft, "New").unwrap().expect("request");
        let id = match command {
            NetCommand::HttpPut { id, .. } => id,
            other => panic!("expected PUT, got {other:?}"),
        };
        let mut held = app.held_workbench.take();
        crate::state::workbench::apply_read(&mut held, snapshot("Old", 2));
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert_eq!(app.sessions[0].title, "New");

        // A workbench fetch is already in flight when the acknowledgement arrives: the
        // post-ack sync only marks dirty and keeps generation N.
        app.workbench_generation = 5;
        app.workbench_fetch_in_flight = true;
        app.workbench_fetch_dirty = false;
        app.palette_on_reply(&id, true, Some(serde_json::json!({ "name": "New" })), None);
        assert_eq!(app.workbench_generation, 5);
        assert!(app.workbench_fetch_in_flight);
        assert!(app.workbench_fetch_dirty);
        assert!(app.nav.palette.pending_renames[0].acked);

        // Another client reverts B -> A in an authoritative snapshot before fetch N lands.
        let mut held = app.held_workbench.take();
        crate::state::workbench::apply_read(&mut held, snapshot("Old", 3));
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert_eq!(app.sessions[0].title, "New");
        assert_eq!(app.nav.palette.pending_renames.len(), 1);

        let mut rt =
            rune::Runtime::new(app, crate::views::view, (1280.0, 800.0), rune::Env::new(true, 1.0));
        let current = serde_json::json!({ "epoch": "e1", "version": 3, "current": true });
        rt.update(|state, tx| {
            state.on_net_event(
                crate::net::NetEvent::RpcReply {
                    id: "workbench:5".into(),
                    ok: true,
                    result: Some(current.clone()),
                    error: None,
                },
                tx,
            );
        });
        // Fetch N's Current advances nothing yet; it queues dirty fetch N+1.
        assert_eq!(rt.state.sessions[0].title, "New");
        assert_eq!(rt.state.nav.palette.pending_renames.len(), 1);
        assert_eq!(rt.state.workbench_generation, 6);
        assert!(rt.state.workbench_fetch_in_flight);
        rt.update(|state, tx| {
            state.on_net_event(
                crate::net::NetEvent::RpcReply {
                    id: "workbench:6".into(),
                    ok: true,
                    result: Some(current.clone()),
                    error: None,
                },
                tx,
            );
        });
        // Dirty fetch N+1 is Current too (no changed sync), but its later generation
        // settles the acknowledged overlay and restores the authoritative title.
        assert_eq!(rt.state.sessions[0].title, "Old");
        assert!(rt.state.nav.palette.pending_renames.is_empty());
    }

    #[test]
    fn auth_required_rolls_back_to_the_last_authoritative_name() {
        use patterm_protocol::workbench::{WorkbenchRead, WorkbenchSnapshot};
        let snapshot = |title: &str, version: u64| {
            let project = serde_json::json!({
                "project": {
                    "id": "workstation:proj_remote", "name": "Remote", "path": "/srv/remote",
                    "kind": "workspace", "snoozedUntil": null, "contextRevision": 0,
                    "host": "workstation", "hostId": "host_original"
                },
                "projectSessions": [{
                    "id": "workstation:session_1",
                    "parentId": null,
                    "processId": "workstation:process_7",
                    "processStatus": "running",
                    "sessionRole": "agent",
                    "resumeStatus": "resumable",
                    "activity": "idle",
                    "backgroundTasks": 0,
                    "startedAt": "2026-12-15T09:00:00Z",
                    "exitedAt": null,
                    "title": title,
                    "harness": "claude",
                    "host": "workstation"
                }],
                "processes": [], "worktrees": [], "timers": []
            });
            WorkbenchRead::Snapshot {
                epoch: "e1".into(),
                version,
                snapshot: WorkbenchSnapshot {
                    projects: vec![serde_json::from_value(project).unwrap()],
                    harnesses: Vec::new(),
                    sidebar_state: Default::default(),
                    terminal_available: false,
                },
            }
        };
        let mut app = AppState::live();
        app.conn = ConnState::Live;
        let mut held = None;
        crate::state::workbench::apply_read(&mut held, snapshot("A", 1));
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert!(app.open_agent_rename("workstation:session_1"));
        let draft = app.nav.palette.rename_draft.clone().expect("draft");
        app.prepare_session_rename(&draft, "B").unwrap().expect("request");
        assert_eq!(app.sessions[0].title, "B");
        // Another client already renamed it to C in the authoritative snapshot.
        let mut held = app.held_workbench.take();
        crate::state::workbench::apply_read(&mut held, snapshot("C", 2));
        app.held_workbench = held;
        app.sync_from_held_workbench();
        assert_eq!(app.sessions[0].title, "B", "in-flight overlay still shows B");
        let mut rt =
            rune::Runtime::new(app, crate::views::view, (1280.0, 800.0), rune::Env::new(true, 1.0));
        rt.update(|state, tx| {
            state.on_net_event(
                crate::net::NetEvent::AuthRequired {
                    detail: "Signed out".into(),
                },
                tx,
            );
        });
        assert_eq!(rt.state.sessions[0].title, "C");
        assert!(rt.state.nav.palette.pending_renames.is_empty());
    }

    #[test]
    fn palette_command_execution_counts_safe_kinds_only_after_confirmation() {
        let mut s = AppState::demo();
        s.usage_telemetry_apply_local(&patterm_protocol::telemetry::TelemetrySettings {
            enabled: true,
            api_key: "phc_demo".into(),
            host: patterm_protocol::telemetry::TelemetryHost::Us,
            epoch: Some("55555555-5555-4555-8555-555555555555".into()),
        });
        let server = |id: &str, confirmation: Option<&str>| PaletteRow {
            id: id.into(),
            label: "Switch to agent".into(),
            hint: None,
            hint_below: false,
            section: PaletteSection::Navigation,
            glyph: PaletteGlyph::None,
            drills: false,
            actions: false,
            current: false,
            primary: None,
            confirmation: confirmation.map(str::to_owned),
            action: PaletteAction::Server {
                id: id.into(),
                confirmation: confirmation.map(str::to_owned),
            },
        };
        // A destructive row counts only once confirmed.
        s.palette_run(server("navigate:agent:proj_secret:sess_secret", Some("Close?")));
        assert!(s.usage_telemetry.commands.is_empty());
        s.palette_run(server("navigate:agent:proj_secret:sess_secret", Some("Close?")));
        assert_eq!(s.usage_telemetry.commands.get("navigate:agent"), Some(&1));
        assert!(!s.usage_telemetry.commands.keys().any(|kind| kind.contains("secret")));

        // Launch counts spawn:agent:<harness>, never the session or prompt.
        s.palette_run(PaletteRow {
            id: "launch:go".into(),
            label: "Launch".into(),
            hint: None,
            hint_below: false,
            section: PaletteSection::Create,
            glyph: PaletteGlyph::Rocket,
            drills: false,
            actions: false,
            current: false,
            primary: None,
            confirmation: None,
            action: PaletteAction::LaunchAgent,
        });
        assert_eq!(s.usage_telemetry.commands.get("spawn:agent:claude"), Some(&1));

        // Quit is found only by its name, and asks even with nothing running.
        s.open_palette();
        s.nav.palette.server_commands = serde_json::from_value(serde_json::json!([
            { "id": "app:restart-agents", "label": "Restart all agents", "group": "app",
              "confirmation": "This restarts 1 idle agent.", "confirmVerb": "restart them" },
            { "id": "renderer:quit", "label": "Quit Patterm", "group": "app",
              "hint": "Stop agents, commands, and timers on this machine" },
        ]))
        .unwrap();
        let offers_quit = |s: &mut AppState, query: &str| {
            s.nav.palette.query = TextEdit::new(query);
            s.palette_visible().iter().any(|row| row.id == "renderer:quit")
        };
        assert!(!offers_quit(&mut s, "stop") && !offers_quit(&mut s, "patterm"));
        for (query, id) in [
            ("restart all", "app:restart-agents"),
            ("quit", "renderer:quit"),
        ] {
            s.open_palette();
            s.nav.palette.query = TextEdit::new(query);
            assert!(s.palette_visible()[0].confirmation.is_some(), "{id} asks");
            s.palette_run_highlighted();
            assert_eq!(s.nav.palette.armed.as_deref(), Some(id));
            let kind = id.to_owned();
            assert!(!s.usage_telemetry.commands.contains_key(&kind));
            s.palette_run_highlighted();
            assert_eq!(s.usage_telemetry.commands.get(&kind), Some(&1));
        }
    }

    #[test]
    fn restarting_a_responding_agent_is_forced_only_once_confirmed() {
        use crate::state::record_actions::tests::{live, next};

        for (activity, asks) in [("idle", false), ("working", true)] {
            let (mut s, received) = live();
            s.tab = Tab::Conversation;
            s.sessions.retain(|session| session.id == "sess_rune_spike");
            s.sessions[0].asking = None;
            s.sessions[0].activity = activity.into();
            s.open_palette();
            s.nav.palette.query = TextEdit::new("restart agent");
            s.palette_run_highlighted();
            assert_eq!(s.nav.palette.armed.is_some(), asks, "{activity}");
            if asks {
                assert!(!s.conversation.restarting, "nothing is sent before the answer");
                s.palette_run_highlighted();
            }
            assert_eq!(next(&received, "patterm:agent:restart")["force"], asks, "{activity}");
        }
    }

    #[test]
    fn a_confirmed_restart_reaches_a_responding_sandboxed_agent() {
        use crate::state::record_actions::tests::{live, next};

        for loaded in [true, false] {
            let (mut s, received) = live();
            s.tab = Tab::Conversation;
            s.sessions.retain(|session| session.id == "sess_rune_spike");
            let mut ws = crate::state::sandboxes::demo_sandbox_workspace();
            ws.session_id = "sess_rune_spike".into();
            ws.process_id = s.sessions[0].process_id.clone();
            ws.can_resume = false;
            s.sessions[0].asking = None;
            s.sessions[0].activity = "working".into();
            s.sessions[0].sandbox =
                Some(crate::state::sandboxes::sandbox_summary_from_workspace(&ws));
            s.sandboxes.workspaces.clear();
            if loaded {
                s.conversation.sandbox = Some(Box::new(ws));
            }
            assert!(s.active_conversation_sandbox().is_some());
            s.open_palette();
            s.nav.palette.query = TextEdit::new("restart agent");
            s.palette_run_highlighted();
            assert!(!s.conversation.restarting, "nothing is sent before the answer");
            s.palette_run_highlighted();
            assert_eq!(next(&received, "patterm:agent:restart")["force"], true, "{loaded}");
        }
    }

    #[test]
    fn palette_lists_and_opens_native_children_with_keyboard() {
        use patterm_protocol::conversation::{NativeAgent, Task, TaskStatus};
        use rune::{Key, KeyEvent, Mods};

        let mut s = AppState::demo();
        s.tab = Tab::Conversation;
        s.sessions.retain(|x| x.id == "sess_rune_spike");
        s.sessions[0].asking = None;
        s.sessions[0].activity = "idle".into();
        s.sessions[0].native_agents = vec![Task {
            native_agent: Some(NativeAgent {
                parent_native_id: None,
                tool_ids: Vec::new(),
                readable: true,
            }),
            id: "palette_child".into(),
            label: "Palette child".into(),
            kind: Some("subagent".into()),
            status: TaskStatus::Running,
            detail: None,
            stoppable: false,
            stops_all: false,
        }];
        assert!(AppState::family_working(&[&s.sessions[0]], &s.sessions[0]));
        assert!(!AppState::family_waiting(&[&s.sessions[0]], &s.sessions[0]));
        s.sessions[0].native_agents.push(Task {
            native_agent: Some(NativeAgent {
                parent_native_id: Some("palette_child".into()),
                tool_ids: Vec::new(),
                readable: true,
            }),
            id: "palette_grandchild".into(),
            label: "Palette grandchild".into(),
            kind: Some("subagent".into()),
            status: TaskStatus::Failed,
            detail: None,
            stoppable: false,
            stops_all: false,
        });
        assert!(AppState::family_waiting(&[&s.sessions[0]], &s.sessions[0]));
        s.open_palette();
        let rows = s.palette_visible();
        let subagents = rows
            .iter()
            .find(|row| row.id == "page:subagents:sess_rune_spike")
            .expect("native children fold into the subagent page");
        assert_eq!(subagents.label, "Go to subagent…");
        assert_eq!(subagents.hint.as_deref(), Some("2 subagents"));

        s.palette_push(PalettePage::Subagents);
        let rows = s.palette_visible();
        let nested = rows
            .iter()
            .find(|row| row.label == "Palette grandchild")
            .expect("nested native child listed on the subagent page");
        assert_eq!(nested.hint.as_deref(), Some("Codex · Failed · Read only"));
        assert!(matches!(
            &nested.action,
            PaletteAction::GotoNativeAgent { session_id, task_id }
                if session_id == "sess_rune_spike" && task_id == "palette_grandchild"
        ));

        s.nav.palette.query = rune::TextEdit::new("Palette grandchild");
        s.nav.palette.highlighted = 0;
        assert!(s.palette_key(&KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        }));
        assert!(!s.nav.palette.open);
        assert_eq!(s.selected_native_agent(), Some("palette_grandchild"));
        assert_eq!(s.selected_session_id.as_deref(), Some("sess_rune_spike"));

        s.open_palette();
        let rows = s.palette_visible();
        assert!(rows.iter().any(|row| row.label == "Go to parent agent"));
        assert!(
            !rows.iter().any(|row| matches!(
                row.action,
                PaletteAction::CloseAgent(_)
                    | PaletteAction::OpenRename
                    | PaletteAction::StopResponse
            )),
            "a selected native child offers no managed actions"
        );
        s.nav.palette.query = rune::TextEdit::new("Go to parent agent");
        s.nav.palette.highlighted = 0;
        assert!(s.palette_key(&KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        }));
        assert_eq!(s.selected_native_agent(), None);
        assert_eq!(s.selected_session_id.as_deref(), Some("sess_rune_spike"));

        let mut single = AppState::demo();
        single.tab = Tab::Conversation;
        single.sessions.retain(|x| x.id == "sess_rune_spike");
        single.sessions[0].native_agents = vec![Task {
            native_agent: Some(NativeAgent {
                parent_native_id: None,
                tool_ids: Vec::new(),
                readable: true,
            }),
            id: "only_child".into(),
            label: "Only native child".into(),
            kind: Some("subagent".into()),
            status: TaskStatus::Running,
            detail: None,
            stoppable: false,
            stops_all: false,
        }];
        single.open_palette();
        let goto = single
            .palette_visible()
            .into_iter()
            .find(|row| row.label == "Go to subagent")
            .expect("one native child is the direct subagent jump");
        assert!(matches!(
            goto.action,
            PaletteAction::GotoNativeAgent { ref task_id, .. } if task_id == "only_child"
        ));
    }

    #[test]
    fn paired_palette_commands_use_owner_routes_and_refuse_stale_hosts() {
        use patterm_protocol::workbench::{WorkbenchRead, WorkbenchSnapshot};

        let projects = serde_json::json!([
                {
                    "project": {
                        "id": "proj_local", "name": "Local", "path": "/srv/local",
                        "kind": "workspace", "snoozedUntil": null, "contextRevision": 0,
                        "host": null,
                        "remotes": [{
                            "host": "workstation", "hostId": "host_a",
                            "projectId": "workstation:proj_remote", "contextRevision": 0
                        }]
                    },
                    "projectSessions": [{
                        "id": "workstation:session_1",
                        "parentId": null,
                        "processId": "workstation:process_7",
                        "processStatus": "running",
                        "sessionRole": "agent",
                        "resumeStatus": "resumable",
                        "activity": "idle",
                        "backgroundTasks": 0,
                        "startedAt": "2026-12-15T09:00:00Z",
                        "exitedAt": null,
                        "title": "Remote",
                        "harness": "claude",
                        "host": "workstation"
                    }],
                    "processes": [{
                        "id": "workstation:process_9",
                        "parentProcessId": null,
                        "kind": "command",
                        "name": "Build",
                        "command": "cargo build",
                        "cwd": null,
                        "argv": [],
                        "status": "running",
                        "activity": "idle",
                        "ptyProcessId": "workstation:pty_9",
                        "worktreeId": null,
                        "autoRestart": false,
                        "exitedAt": null,
                        "exitCode": null,
                        "host": "workstation"
                    }],
                    "worktrees": [{
                        "id": "workstation:worktree_1",
                        "repoPath": "/srv/repo",
                        "worktreePath": "/srv/wt",
                        "branch": "patterm/x",
                        "host": "workstation"
                    }],
                    "timers": []
                },
                {
                    "project": {
                        "id": "desk:proj_desk", "name": "Desk", "path": "/srv/desk",
                        "kind": "workspace", "snoozedUntil": null, "contextRevision": 0,
                        "host": "desk", "hostId": "host_desk"
                    },
                    "projectSessions": [], "processes": [], "worktrees": [], "timers": []
                }
        ]);
        let snapshot = WorkbenchSnapshot {
            projects: serde_json::from_value(projects).unwrap(),
            harnesses: Vec::new(),
            sidebar_state: Default::default(),
            terminal_available: false,
        };
        let mut app = AppState::live();
        let mut held = None;
        assert_eq!(
            crate::state::workbench::apply_read(
                &mut held,
                WorkbenchRead::Snapshot {
                    epoch: "e1".into(),
                    version: 1,
                    snapshot,
                }
            ),
            (true, false)
        );
        app.held_workbench = held;
        app.sync_from_held_workbench();
        app.conn = ConnState::Live;
        app.palette_paired_capture_peers();
        assert_eq!(app.peers.get("workstation").map(String::as_str), Some("host_a"));
        assert_eq!(app.peers.get("desk").map(String::as_str), Some("host_desk"));

        app.nav.palette.server_commands = [
            "process:stop:workstation:process_9",
            "process:close:workstation:process_9",
            "process:restart:workstation:process_9",
            "process:stop:process_1",
            "worktree:shell:workstation:worktree_1",
            "worktree:abandon:workstation:worktree_1",
            "spawn:terminal",
        ]
        .into_iter()
        .map(|id| ServerCommand {
            id: id.into(),
            label: id.into(),
            ..Default::default()
        })
        .collect();
        let rows: std::collections::HashMap<_, _> =
            app.palette_rows().into_iter().map(|row| (row.id.clone(), row)).collect();
        let confirmed = PaletteRow {
            confirmation: Some("Close?".into()),
            ..rows["process:close:workstation:process_9"].clone()
        };
        let submit = PaletteRow {
            action: PaletteAction::SubmitEntry,
            ..rows["spawn:terminal"].clone()
        };
        let restart_entry = PaletteRow {
            action: PaletteAction::SubmitEntryRestart,
            ..submit.clone()
        };

        // Process actions use the owner's process routes, with the qualified id encoded as
        // one path segment and close still requiring its confirmation.
        let stop = app
            .paired_action(&rows["process:stop:workstation:process_9"], None, "")
            .unwrap()
            .unwrap();
        assert_eq!(stop.host, "workstation");
        assert_eq!(stop.host_id, "host_a");
        match stop.command {
            NetCommand::HttpPost { path, body, .. } => {
                assert_eq!(path, "/api/processes/workstation%3Aprocess_9/stop");
                assert!(body.is_none());
            }
            other => panic!("expected POST, got {other:?}"),
        }
        assert!(matches!(
            super::paired_commands::paired_candidate(
                &app,
                &rows["process:close:workstation:process_9"],
                None,
                ""
            ),
            Err(message) if message == "Confirm closing it first."
        ));
        let close = app.paired_action(&confirmed, None, "").unwrap().unwrap();
        match close.command {
            NetCommand::HttpPost { path, body, .. } => {
                assert_eq!(path, "/api/processes/workstation%3Aprocess_9/close");
                assert!(body.is_none());
            }
            other => panic!("expected POST, got {other:?}"),
        }
        let restart = app
            .paired_action(&rows["process:restart:workstation:process_9"], None, "")
            .unwrap()
            .unwrap();
        match restart.command {
            NetCommand::HttpPost { path, .. } => {
                assert_eq!(path, "/api/processes/workstation%3Aprocess_9/restart")
            }
            other => panic!("expected POST, got {other:?}"),
        }

        // Worktree rows route shell launches through POST /api/processes with the
        // displayed project (the relay maps a linked local project to the owner) and
        // unlink through DELETE /api/worktrees/{id}.
        let shell = app
            .paired_action(&rows["worktree:shell:workstation:worktree_1"], None, "")
            .unwrap()
            .unwrap();
        assert!(matches!(
            &shell.outcome,
            super::paired_commands::PairedOutcome::Spawned { project_id }
                if project_id.as_str() == "proj_local"
        ));
        match shell.command {
            NetCommand::HttpPost { path, body, .. } => {
                assert_eq!(path, "/api/processes");
                assert_eq!(
                    body,
                    Some(serde_json::json!({
                        "project_id": "proj_local",
                        "worktree_id": "workstation:worktree_1"
                    }))
                );
            }
            other => panic!("expected POST, got {other:?}"),
        }
        let abandon = app
            .paired_action(&rows["worktree:abandon:workstation:worktree_1"], None, "")
            .unwrap()
            .unwrap();
        match abandon.command {
            NetCommand::HttpDelete { path, .. } => {
                assert_eq!(path, "/api/worktrees/workstation%3Aworktree_1")
            }
            other => panic!("expected DELETE, got {other:?}"),
        }

        // Create rows for a standalone paired project use that project's owner routes.
        app.selected_project_id = Some("desk:proj_desk".into());
        let terminal = app.paired_action(&rows["spawn:terminal"], None, "").unwrap().unwrap();
        match terminal.command {
            NetCommand::HttpPost { path, body, .. } => {
                assert_eq!(path, "/api/processes");
                assert_eq!(body, Some(serde_json::json!({ "project_id": "desk:proj_desk" })));
            }
            other => panic!("expected POST, got {other:?}"),
        }
        let process_entry = PaletteEntry {
            command: "spawn:process".into(),
            title: "New process".into(),
            placeholder: String::new(),
            kind: PaletteEntryKind::Process,
            value: String::new(),
        };
        let process = app
            .paired_action(&restart_entry, Some(&process_entry), "pnpm dev")
            .unwrap()
            .unwrap();
        match process.command {
            NetCommand::HttpPost { path, body, .. } => {
                assert_eq!(path, "/api/processes");
                assert_eq!(
                    body,
                    Some(serde_json::json!({
                        "project_id": "desk:proj_desk",
                        "command": "pnpm dev",
                        "auto_restart": true
                    }))
                );
            }
            other => panic!("expected POST, got {other:?}"),
        }
        let create_entry = PaletteEntry {
            command: "worktree:create".into(),
            title: "Create worktree".into(),
            placeholder: String::new(),
            kind: PaletteEntryKind::Text,
            value: String::new(),
        };
        let created = app.paired_action(&submit, Some(&create_entry), "feature").unwrap().unwrap();
        match created.command {
            NetCommand::HttpPost { path, body, .. } => {
                assert_eq!(path, "/api/projects/desk%3Aproj_desk/worktrees");
                assert_eq!(body, Some(serde_json::json!({ "name": "feature" })));
            }
            other => panic!("expected POST, got {other:?}"),
        }
        let link_entry = PaletteEntry {
            command: "worktree:link".into(),
            title: "Link worktree".into(),
            placeholder: String::new(),
            kind: PaletteEntryKind::Text,
            value: String::new(),
        };
        let linked = app.paired_action(&submit, Some(&link_entry), "/srv/wt").unwrap().unwrap();
        match linked.command {
            NetCommand::HttpPost { path, body, .. } => {
                assert_eq!(path, "/api/projects/desk%3Aproj_desk/worktrees/link");
                assert_eq!(body, Some(serde_json::json!({ "worktree_path": "/srv/wt" })));
            }
            other => panic!("expected POST, got {other:?}"),
        }

        // Timers for a paired agent's qualified owner route to its host; local owners
        // keep the existing path and are not intercepted.
        let timer_entry = PaletteEntry {
            command: "timer:set:workstation:process_7".into(),
            title: "Set timer".into(),
            placeholder: String::new(),
            kind: PaletteEntryKind::Timer,
            value: String::new(),
        };
        let timer = app
            .paired_action(&submit, Some(&timer_entry), "5m check build")
            .unwrap()
            .unwrap();
        match timer.command {
            NetCommand::HttpPost { path, body, .. } => {
                assert_eq!(path, "/api/timers");
                assert_eq!(
                    body,
                    Some(serde_json::json!({
                        "seconds": 300.0,
                        "owner_process_id": "workstation:process_7",
                        "label": "check build",
                        "body": "check build"
                    }))
                );
            }
            other => panic!("expected POST, got {other:?}"),
        }
        let local_timer = PaletteEntry {
            command: "timer:set:process_1".into(),
            ..timer_entry.clone()
        };
        assert!(matches!(
            super::paired_commands::paired_candidate(&app, &submit, Some(&local_timer), "5m"),
            Ok(None)
        ));
        assert!(matches!(
            super::paired_commands::paired_candidate(
                &app,
                &rows["process:stop:process_1"],
                None,
                ""
            ),
            Ok(None)
        ));

        // A re-paired host reusing the name refuses the old row before sending.
        app.peers.insert("workstation".into(), "host_replacement".into());
        let stale = super::paired_commands::paired_candidate(
            &app,
            &rows["process:stop:workstation:process_9"],
            None,
            "",
        )
        .unwrap()
        .unwrap();
        let error = app.prepare_paired_command(stale).err().unwrap();
        assert_eq!(
            error,
            "The paired host workstation changed while the palette was open. Reopen the palette to try again."
        );

        // A delayed reply from the old identity never navigates after replacement.
        app.peers.insert("workstation".into(), "host_a".into());
        app.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        app.conn = ConnState::Live;
        app.tab = Tab::Conversation;
        let original_pty = app.selected_pty_id.clone();
        assert!(app.palette_try_paired_command(
            &rows["worktree:shell:workstation:worktree_1"],
            None,
            ""
        ));
        app.peers.insert("workstation".into(), "host_replacement".into());
        assert!(app.paired_command_reply(
            "paired_command:1",
            true,
            Some(serde_json::json!({ "pty_process_id": "workstation:pty_new" })),
            None
        ));
        assert!(matches!(
            &app.shell.feedback,
            Some((crate::state::shell::Feedback::ActionFailed(message), _))
                if message.contains("host changed")
        ));
        assert_eq!(app.tab, Tab::Conversation);
        assert_eq!(app.selected_pty_id, original_pty);
    }
}
