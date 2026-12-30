//! Shell state shared by the desktop sidebar and the mobile F5 shell.
//!
//! Holds the notification tray records, the New Agent / New Project flows,
//! the mobile section tab, and the last selected bot. Keeping it in one
//! `ShellUiState` on `AppState` leaves `state/mod.rs` changes to the field
//! itself and a couple of event hooks.

use patterm_protocol::agents::LaunchAgent;
use patterm_protocol::harnesses::HarnessId;
use patterm_protocol::notifications::{
    NotificationAudience, NotificationChange, NotificationKind, NotificationRecord,
    NotificationState, NotificationUnread, NotificationUrgency,
};
use patterm_protocol::projects::{LogoCandidate, Project, ProjectKind};
use patterm_protocol::snooze::{
    AgentSnooze, AgentSnoozed, ProjectSnoozed, ProjectWoke, SnoozeAgent, SnoozeProject,
};
use patterm_protocol::status_labels::{PinnedStatusLabel, StatusLabel, StatusLabelSettings};
use patterm_protocol::timers::Timer;
use rune::{PointerPress, TextEdit};
use rune_kit::ComboboxState;
use serde_json::{Value, json};

use std::collections::{HashMap, HashSet};

use patterm_protocol::automations::AutomationRunRecord;

use super::hosts::{self, HostScope};
use super::project_folders::ProjectFolders;
use super::record_actions::RecordKind;
use super::settings::SettingsSection;
use super::tiling::PinKind;
use super::types::{
    BotEntry, MobileScreen, ProcessEntry, ProjectEntry, SessionEntry, SidebarMode, StatusLabelEntry,
};
use super::{AppState, ConnState, Tab};
use crate::activity::AgentActivity;
use crate::net::NetCommand;
use crate::state::context::ProjectPageKind;

/// Request IDs for sidebar row actions (snooze, timer, wake, status) handled by
/// [`AppState::sidebar_action_on_reply`].
pub const SIDEBAR_ACTION_ID: &str = "sidebar_action:";

/// The mobile bottom navigation's sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MobileSection {
    Threads,
    Bots,
    /// The phone's Projects home (`PhoneHome.vue`): every project with its status summary.
    Projects,
    Terminals,
    Diff,
    Context,
}

impl MobileSection {
    pub const ALL: [Self; 6] = [
        Self::Threads,
        Self::Bots,
        Self::Projects,
        Self::Terminals,
        Self::Diff,
        Self::Context,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Threads => "Threads",
            Self::Bots => "Bots",
            Self::Projects => "Projects",
            Self::Terminals => "Terminals",
            Self::Diff => "Diff",
            Self::Context => "Context",
        }
    }
}

/// One notification as the tray and unread dots show it.
#[derive(Clone, Debug)]
pub struct NotificationItem {
    pub id: String,
    pub title: String,
    pub body: String,
    pub process_id: Option<String>,
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    pub kind: NotificationKind,
    pub urgency: NotificationUrgency,
    pub audience: NotificationAudience,
    pub read: bool,
    /// Handled elsewhere (`resolved_at`): never unread, shown as `Handled`.
    pub resolved: bool,
    pub occurrences: i64,
    pub created_at: String,
    /// The row's time (`relativeTime(updated_at)`): a repeat moves it.
    pub updated_at: String,
    /// The client page it opens, parsed by [`notification_target`]; never opened as a link.
    pub url: String,
    pub project_name: Option<String>,
    pub process_name: Option<String>,
    pub host: Option<String>,
}

impl NotificationItem {
    fn from_record(record: &NotificationRecord) -> Self {
        Self {
            id: record.id.clone(),
            title: record.title.clone(),
            body: record.body.clone(),
            process_id: record.process_id.clone(),
            project_id: record.project_id.clone(),
            session_id: record.session_id.clone(),
            kind: record.kind,
            urgency: record.urgency,
            audience: record.audience,
            read: record.read_at.is_some(),
            resolved: record.resolved_at.is_some(),
            occurrences: record.occurrences,
            created_at: record.created_at.clone(),
            updated_at: record.updated_at.clone(),
            url: record.url.clone(),
            project_name: record.project_name.clone(),
            process_name: record.process_name.clone(),
            host: record.host.clone(),
        }
    }

    /// `unreadItem`: neither read nor handled.
    pub fn unread(&self) -> bool {
        !self.read && !self.resolved
    }

    /// `meta` in `NotificationHistory.vue`: origin, project, host, audience and handled.
    pub fn meta(&self) -> String {
        let origin = self.process_name.as_deref().filter(|name| *name != self.title);
        [
            origin,
            self.project_name.as_deref(),
            self.host.as_deref(),
            (self.audience == NotificationAudience::Parent).then_some("Sent to its parent agent"),
            self.resolved.then_some("Handled"),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
    }
}

/// One run by id, on the paired host that owns it (`getAutomationRun(runId, host)`).
fn notification_report_path(report: &str, host: Option<&str>) -> String {
    let mut path = format!("/api/automation-runs/{}", super::url_encode_component(report));
    if let Some(host) = host {
        path.push_str(&format!("?host={}", super::url_encode_component(host)));
    }
    path
}

/// The pages a notification's `url` may open (`notification_url` in the server, host-qualified
/// by the relay). Anything else opens nothing: a URL is never handed to the platform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotificationTarget {
    Routines {
        /// The paired host the relay names for a run it qualified.
        host: Option<String>,
        report: Option<String>,
        run: Option<String>,
        automation: Option<String>,
    },
    Settings(Option<String>),
    Bot(String),
    Agent {
        project: String,
        session: String,
    },
    Process {
        project: String,
        process: String,
    },
    Project(String),
    Projects,
    NewConversation(String),
    /// A project page, and the todo, scratchpad or imported conversation open on it.
    Page {
        project: String,
        page: ProjectPageKind,
        record: Option<String>,
        /// The message a history link points at.
        message: Option<String>,
    },
    Usage,
    Sandboxes,
    Feed,
}

fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = value.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// Parse a notification's or a link's app-relative `url` into a page Rune can open.
pub fn notification_target(url: &str) -> Option<NotificationTarget> {
    if !url.starts_with('/') || url.starts_with("//") || url.contains('\\') {
        return None;
    }
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let path = path.split('#').next().unwrap_or(path);
    let query = query.split('#').next().unwrap_or(query);
    let param = |name: &str| {
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(key, _)| *key == name)
            .and_then(|(_, value)| percent_decode(value))
            .filter(|value| !value.is_empty())
    };
    let segments: Option<Vec<String>> = path
        .trim_start_matches('/')
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(percent_decode)
        .collect();
    let segments = segments?;
    let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
    let page = |project: &str, page, record: Option<&str>| NotificationTarget::Page {
        project: project.to_owned(),
        page,
        record: record.map(str::to_owned),
        message: None,
    };
    Some(match segments.as_slice() {
        ["routines"] => NotificationTarget::Routines {
            host: param("host"),
            report: param("report"),
            run: param("run"),
            automation: param("automation"),
        },
        ["settings"] => NotificationTarget::Settings(param("tab")),
        ["bots", bot] => NotificationTarget::Bot((*bot).to_owned()),
        ["projects"] => NotificationTarget::Projects,
        ["usage"] => NotificationTarget::Usage,
        ["sandboxes"] => NotificationTarget::Sandboxes,
        ["feed"] => NotificationTarget::Feed,
        // Automations show the log that used to have its own page.
        ["routines", "log"] => NotificationTarget::Routines {
            host: param("host"),
            report: None,
            run: None,
            automation: None,
        },
        ["projects", project] | ["projects", project, "library"] => {
            NotificationTarget::Project((*project).to_owned())
        }
        ["projects", project, "new"] => NotificationTarget::NewConversation((*project).to_owned()),
        ["projects", project, "worktrees"] => page(project, ProjectPageKind::Worktrees, None),
        ["projects", project, "media"] => page(project, ProjectPageKind::Media, None),
        ["projects", project, "todos", record @ ..] if record.len() < 2 => {
            page(project, ProjectPageKind::Todos, record.first().copied())
        }
        ["projects", project, "scratchpads", record @ ..] if record.len() < 2 => {
            page(project, ProjectPageKind::Scratchpads, record.first().copied())
        }
        ["projects", project, "history"] => NotificationTarget::Page {
            project: (*project).to_owned(),
            page: ProjectPageKind::History,
            record: param("conversation"),
            message: param("message"),
        },
        // A bot opens the same way beside any project.
        ["projects", _, "bots", bot] => NotificationTarget::Bot((*bot).to_owned()),
        ["projects", project, "agents", session]
        | ["projects", project, "agents", session, "diffs"] => NotificationTarget::Agent {
            project: (*project).to_owned(),
            session: (*session).to_owned(),
        },
        ["projects", project, "processes", process] => NotificationTarget::Process {
            project: (*project).to_owned(),
            process: (*process).to_owned(),
        },
        _ => return None,
    })
}

/// What the focused window shows, for read-on-view (`markViewedRead`).
#[derive(Clone, Debug, PartialEq, Eq)]
enum ViewedTarget {
    Session(String),
    Process(String),
}

const NOTIFICATION_PAGE: u32 = 30;
const PRESENCE_HEARTBEAT_S: f64 = 30.0;
/// A focus loss shorter than this (a menu, a dialog, a window switch and back) sends
/// no presence; reads stop at once regardless.
const BLUR_SETTLE_S: f64 = 1.0;

/// A pending confirmation shown before anything is closed.
#[derive(Clone, Debug)]
pub struct ConfirmDialog {
    pub heading: String,
    pub body: String,
    pub confirm_label: String,
    pub action: ConfirmAction,
}

#[derive(Clone, Debug)]
pub enum ConfirmAction {
    CloseSession {
        session_id: String,
        process_id: String,
        /// The host the row belonged to when confirmed; never close another host's record.
        host: Option<String>,
        /// The paired host's permanent id when confirmed, so a same-name replacement is refused.
        host_id: Option<String>,
        label: String,
    },
    CloseProcess {
        process_id: String,
        /// The host the row belonged to when confirmed.
        host: Option<String>,
        /// The paired host's permanent id when confirmed.
        host_id: Option<String>,
        label: String,
    },
    DeleteRecord {
        kind: RecordKind,
        project_id: String,
        id: String,
        revision: i64,
    },
}

/// One confirmed session close whose write is still in flight. The authoritative
/// session list is never edited: the sidebar hides this target and its subtree until
/// a success reply and/or the workbench confirm it left.
#[derive(Clone, Debug)]
pub(super) struct PendingClose {
    pub(super) token: String,
    pub(super) session_id: String,
    /// Host-qualified when the session comes from a paired host.
    pub(super) process_id: String,
    /// The close HTTP reply reported success; keep hiding until workbench catches up.
    pub(super) acked: bool,
    restore_selection: Option<CloseSelection>,
}

/// The selection change made when optimistically closing the selected thread, so a
/// refusal can put it back only while no newer selection has happened.
#[derive(Clone, Debug)]
struct CloseSelection {
    original: String,
    auto: Option<String>,
    epoch: u64,
}

/// Whether a failed reply leaves delivery unknown rather than a definite refusal.
pub(super) fn delivery_unknown(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    error.contains("delivery unknown")
        || error.contains("connection lost")
        || error.contains("connection or session changed")
        || error.contains("failed to fetch")
        || error.contains("fetch failed")
        || error.contains("load failed")
        || error.contains("json decode error")
        || error.contains("network")
        || error.contains("error sending request")
        || error.contains("timed out")
        || error.contains("did not answer in time")
        || error.contains("timeout")
        || error.contains("aborted")
}

/// The one dialog a sidebar menu has open (`ProjectActionDialogs.vue`), including the
/// agent snooze and timer prompts reached from a row's context menu.
pub enum ProjectAction {
    Rename(ProjectRenameUi),
    Logo(ProjectLogoUi),
    Snooze(ProjectSnoozeUi),
    Remove(ProjectRemoveUi),
    AgentSnooze(AgentSnoozeUi),
    AgentTimer(Box<AgentTimerUi>),
}

impl ProjectAction {
    pub fn project_id(&self) -> &str {
        match self {
            Self::Rename(form) => &form.project_id,
            Self::Logo(form) => &form.project_id,
            Self::Snooze(form) => &form.project_id,
            Self::Remove(form) => &form.project_id,
            Self::AgentSnooze(_) | Self::AgentTimer(_) => "",
        }
    }
}

/// What a sidebar row context menu was opened on. The identity captured at open (including
/// the host it belongs to) is checked again before every action, so a stale, replaced or
/// re-labelled row can never act on a different record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidebarMenuTarget {
    Session {
        session_id: String,
        process_id: String,
        host: Option<String>,
        /// The paired host's permanent id when the row was captured, so a same-name
        /// replacement cannot receive the action later.
        host_id: Option<String>,
        label: String,
        snoozed: bool,
        ended: bool,
        members: usize,
        members_shown: bool,
    },
    Process {
        process_id: String,
        host: Option<String>,
        host_id: Option<String>,
        label: String,
    },
    Project {
        project_id: String,
        host: Option<String>,
        host_id: Option<String>,
        label: String,
        path: String,
        personal: bool,
        snoozed: bool,
    },
}

impl SidebarMenuTarget {
    pub fn label(&self) -> &str {
        match self {
            Self::Session { label, .. }
            | Self::Process { label, .. }
            | Self::Project { label, .. } => label,
        }
    }

    pub fn host(&self) -> Option<&str> {
        match self {
            Self::Session { host, .. }
            | Self::Process { host, .. }
            | Self::Project { host, .. } => host.as_deref(),
        }
    }
}

/// The open sidebar row context menu: a desktop right-click menu at `point`, or the phone
/// bottom drawer when `drawer` is set by a long press or secondary touch press.
#[derive(Clone, Debug)]
pub struct SidebarContextMenu {
    pub target: SidebarMenuTarget,
    pub point: PointerPress,
    pub drawer: bool,
    /// An agent menu's Status choices are showing.
    pub status_open: bool,
    /// The labels of the host the agent runs on.
    pub labels: StatusLabels,
}

/// The status labels a menu offers (`StatusLabelMenu.vue`).
#[derive(Clone, Debug)]
pub enum StatusLabels {
    Loading,
    Ready(Vec<StatusLabel>),
    Failed(String),
}

/// `Snooze <agent>` from a row's context menu. The optional reminder shows when it wakes.
pub struct AgentSnoozeUi {
    pub target: SidebarMenuTarget,
    pub session_label: String,
    pub reminder: TextEdit,
    pub busy: bool,
    /// The in-flight request token for this dialog; replies carry it so an older
    /// answer can never edit a dialog opened afterwards.
    pub attempt: Option<u64>,
    pub error: Option<String>,
}

/// `Set timer` from a row's context menu: a delay and an optional message for the agent.
pub struct AgentTimerUi {
    pub target: SidebarMenuTarget,
    pub session_label: String,
    pub duration: TextEdit,
    pub message: TextEdit,
    pub busy: bool,
    /// The in-flight request token for this dialog.
    pub attempt: Option<u64>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SidebarRequestKind {
    Snooze,
    Timer,
    Wake,
    Status,
}

impl SidebarRequestKind {
    fn tag(self) -> &'static str {
        match self {
            Self::Snooze => "snooze",
            Self::Timer => "timer",
            Self::Wake => "wake",
            Self::Status => "status",
        }
    }

    fn parse(tag: &str) -> Option<Self> {
        match tag {
            "snooze" => Some(Self::Snooze),
            "timer" => Some(Self::Timer),
            "wake" => Some(Self::Wake),
            "status" => Some(Self::Status),
            _ => None,
        }
    }
}

/// One dispatched sidebar action awaiting its single reply. Its target identity stays
/// pinned until the reply arrives; nothing is replayed after a disconnect.
#[derive(Clone, Debug)]
struct PendingSidebarAction {
    kind: SidebarRequestKind,
    target: SidebarMenuTarget,
    /// The trimmed reminder sent with a snooze, applied only once the server confirms.
    reminder: Option<String>,
}

/// `Rename project`: changes the name Patterm shows, never the folder.
pub struct ProjectRenameUi {
    pub project_id: String,
    pub name: TextEdit,
    pub busy: bool,
    pub error: Option<String>,
}

/// A rename shown locally while its server write is in flight. One runs at a time, and it
/// remembers the authoritative name so a failed write can roll back without guessing.
struct PendingProjectRename {
    project_id: String,
    dialog_id: String,
    previous_name: String,
    requested_name: String,
}

/// The host and permanent peer id a project creation was sent for, kept until its reply so
/// the response's peer identity does not depend on the picker or a workbench refresh.
struct PendingProjectCreate {
    host: Option<String>,
    host_id: Option<String>,
}

/// `Project logo`: pick a file already in the project, or go back to the monogram.
pub struct ProjectLogoUi {
    host: Option<String>,
    host_id: Option<String>,
    pub project_id: String,
    pub project_name: String,
    pub candidates: Vec<LogoCandidate>,
    pub has_logo: bool,
    pub loading: bool,
    pub busy: bool,
    pub error: Option<String>,
}

/// `Snooze <project>`: a preset or a custom local time.
pub struct ProjectSnoozeUi {
    pub project_id: String,
    pub project_name: String,
    pub custom: TextEdit,
    pub busy: bool,
    pub error: Option<String>,
}

/// `Remove <project>?`: Patterm's records go; files on disk stay.
pub struct ProjectRemoveUi {
    pub project_id: String,
    pub project_name: String,
    pub project_path: String,
    pub live_agents: usize,
    pub busy: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Feedback {
    Copied(String),
    LinkCopied,
    Saved,
    /// A short confirmation such as a completed MCP callback paste.
    Notice(String),
    /// A conversation history import that failed (`import_notices`).
    ImportFailed(String),
    /// A sidebar row action was refused or its delivery is unknown.
    ActionFailed(String),
    /// Get started was hidden, which can be undone.
    GetStartedHidden(&'static str),
}

impl Feedback {
    /// How long it stays: longer when there is a sentence to read.
    pub fn seconds(&self) -> f64 {
        match self {
            Self::ImportFailed(_) | Self::ActionFailed(_) => 8.0,
            Self::GetStartedHidden(_) => 6.0,
            Self::Notice(_) => 4.0,
            _ => 1.3,
        }
    }
}

impl ShellUiState {
    pub fn copied_key(&self) -> Option<&str> {
        match &self.feedback {
            Some((Feedback::Copied(key), _)) => Some(key),
            _ => None,
        }
    }
}

/// Shell-owned UI state.
pub struct ShellUiState {
    pub notification_tray_open: bool,
    pub notifications: Vec<NotificationItem>,
    /// Paging, unread counts, read writes and presence behind the tray.
    notif: NotificationFeed,
    /// Desktop sidebar project switcher combobox state.
    pub project_combo: ComboboxState,

    pub mobile_section: MobileSection,
    /// Short-lived UI acknowledgements. Never retain copied content here.
    pub feedback: Option<(Feedback, Option<f64>)>,
    pub back_progress: f32,
    pub keyboard_inset: std::cell::Cell<f32>,
    /// Last presented phone hierarchy level and tab, used only to direct page motion.
    pub mobile_position: std::cell::Cell<Option<(u8, u8)>>,
    pub bots: Vec<BotEntry>,
    pub last_bot_id: Option<String>,
    pub bot_picker_open: bool,

    pub new_agent_open: bool,
    pub launch_harness: HarnessId,
    pub launch_preset: usize,
    pub launch_worktree: Option<String>,
    pub launch_worktree_combo: ComboboxState,
    /// Explicit launch target choice (local or a linked paired host's project).
    pub launch_target: Option<super::types::LaunchTargetPin>,
    pub launch_target_combo: ComboboxState,
    pub launch_prompt: TextEdit,
    pub launch_error: Option<String>,
    pub launch_pending: bool,
    pub(super) launch_drafts: std::collections::HashMap<String, TextEdit>,
    pub(crate) launch_origin: Option<(String, String, Vec<String>)>,

    pub new_project_open: bool,
    /// The explicit host chosen for a new project; this host when none is selected.
    pub project_host: HostScope,
    /// The permanent id of the paired host captured when choosing it.
    project_host_id: Option<String>,
    /// The pinned target of the create request in flight.
    pending_project_create: Option<PendingProjectCreate>,
    pub project_path: TextEdit,
    pub project_folders: Box<ProjectFolders>,
    pub project_name: TextEdit,
    pub project_create_dir: bool,
    pub project_error: Option<String>,
    pub project_pending: bool,

    pub confirm: Option<ConfirmDialog>,
    /// Session closes confirmed in this connection but not yet confirmed by the workbench.
    pub(super) pending_closes: Vec<PendingClose>,
    /// Monotonic close-attempt token; never reset while the connection lives so a stale
    /// reply cannot settle a newer attempt.
    next_close_token: u64,
    /// Bumped by every selection change, to tell a refusal from a newer user choice.
    pub(super) selection_epoch: u64,

    /// The open project action dialog (`ProjectActionDialogs.vue`).
    pub project_action: Option<ProjectAction>,
    /// The open sidebar row context menu or phone bottom drawer.
    pub sidebar_menu: Option<SidebarContextMenu>,
    /// The read of an agent menu's labels that counts.
    sidebar_labels_read: u64,
    /// Projects switched off in Threads from a project menu or row context menu.
    /// Local to this UI, like Vue's `allAgents.hidden` preference.
    pub projects_hidden_in_threads: HashSet<String>,
    /// Dispatched sidebar actions awaiting one reply, by request token.
    sidebar_pending: HashMap<u64, PendingSidebarAction>,
    /// Monotonic token for sidebar action requests; never reset while the app lives, so
    /// a late reply cannot settle a newer attempt.
    sidebar_action_seq: u64,
    /// The optimistic rename awaiting its server reply, if any.
    pending_project_rename: Option<PendingProjectRename>,
    /// Projects snoozed until a time, keyed by project id. The server holds the canonical
    /// value; `ProjectEntry` stays free of presentation state.
    pub project_snoozes: HashMap<String, String>,
    /// Identifies one opening of a dialog, even if the same project is reopened.
    project_dialog_id: String,
    pub(super) waking: std::collections::HashMap<String, String>,
    pub wake_error: Option<String>,

    /// The desktop sidebar's rail mode. Threads and Projects follow `nav.sidebar.all_agents`
    /// (see [`AppState::sidebar_mode`]); Bots is held here.
    pub sidebar_mode: SidebarMode,
    /// The desktop sidebar is folded away to the rail.
    pub sidebar_collapsed: bool,
    /// The docked sidebar's preferred width (see `state::sidebar_width`).
    pub sidebar_width: f32,
    /// A pointer is dragging the sidebar's edge.
    pub sidebar_resizing: bool,
    /// The bottom terminal drawer inside the workspace card (`useTerminalDrawer`).
    pub terminal_drawer_open: bool,
    /// The drawer's preferred height (see `state::drawer_height`).
    pub drawer_height: f32,
    /// While the drawer's edge is dragged, when its terminal may next change size.
    pub drawer_refit_at: Option<f64>,
    /// The workbench tab a standalone page (Settings, Usage, Routines) returns to.
    pub last_workbench_tab: Tab,
    /// A shell the drawer just asked for, opened once the workbench lists it.
    pub pending_drawer_process: Option<String>,
    /// A link waiting for the workspace, or the bots, to load.
    pub pending_link: Option<String>,
    /// A clicked desktop notification to read once the list has loaded.
    pending_read: Option<String>,
}

impl ShellUiState {
    /// Clean empty shell state for live server connections (zero demo fixtures).
    pub fn live() -> Self {
        Self {
            notification_tray_open: false,
            notifications: Vec::new(),
            notif: NotificationFeed::default(),
            project_combo: ComboboxState::default(),
            mobile_section: MobileSection::Threads,
            mobile_position: Default::default(),
            feedback: None,
            back_progress: 0.0,
            keyboard_inset: Default::default(),
            bots: Vec::new(),
            last_bot_id: None,
            bot_picker_open: false,
            new_agent_open: false,
            launch_harness: HarnessId::Claude,
            launch_preset: 0,
            launch_worktree: None,
            launch_worktree_combo: ComboboxState::default(),
            launch_target: None,
            launch_target_combo: ComboboxState::default(),
            launch_prompt: TextEdit::new(""),
            launch_error: None,
            launch_pending: false,
            launch_drafts: Default::default(),
            launch_origin: None,
            new_project_open: false,
            project_host: HostScope::default(),
            project_host_id: None,
            pending_project_create: None,
            project_path: TextEdit::new(""),
            project_folders: Box::default(),
            project_name: TextEdit::new(""),
            project_create_dir: true,
            project_error: None,
            project_pending: false,
            confirm: None,
            pending_closes: Vec::new(),
            next_close_token: 0,
            selection_epoch: 0,
            project_action: None,
            sidebar_menu: None,
            sidebar_labels_read: 0,
            projects_hidden_in_threads: HashSet::new(),
            sidebar_pending: HashMap::new(),
            sidebar_action_seq: 0,
            pending_project_rename: None,
            project_snoozes: HashMap::new(),
            project_dialog_id: String::new(),
            waking: Default::default(),
            wake_error: None,
            sidebar_mode: SidebarMode::Projects,
            sidebar_collapsed: false,
            sidebar_width: super::sidebar_width::stored(),
            sidebar_resizing: false,
            terminal_drawer_open: false,
            drawer_height: super::drawer_height::stored(),
            drawer_refit_at: None,
            last_workbench_tab: Tab::Conversation,
            pending_drawer_process: None,
            pending_link: None,
            pending_read: None,
        }
    }

    pub fn demo() -> Self {
        Self {
            notification_tray_open: false,
            notifications: vec![
                NotificationItem {
                    id: "notif_perm".into(),
                    title: "Permission needed".into(),
                    body: "Allow running `pnpm build`?".into(),
                    process_id: Some("agent_1".into()),
                    project_id: Some("proj_patterm".into()),
                    session_id: None,
                    kind: NotificationKind::Permission,
                    urgency: NotificationUrgency::High,
                    audience: NotificationAudience::User,
                    read: false,
                    resolved: false,
                    occurrences: 1,
                    created_at: "just now".into(),
                    updated_at: "just now".into(),
                    url: "/projects/proj_patterm".into(),
                    project_name: Some("patterm-desktop".into()),
                    process_name: None,
                    host: None,
                },
                NotificationItem {
                    id: "notif_turn".into(),
                    title: "Turn finished".into(),
                    body: "Rune spike summary is ready.".into(),
                    process_id: Some("agent_1".into()),
                    project_id: Some("proj_patterm".into()),
                    session_id: None,
                    kind: NotificationKind::TurnFinished,
                    urgency: NotificationUrgency::Normal,
                    audience: NotificationAudience::User,
                    read: false,
                    resolved: false,
                    occurrences: 1,
                    created_at: "2m".into(),
                    updated_at: "2m".into(),
                    url: "/projects/proj_patterm".into(),
                    project_name: Some("patterm-desktop".into()),
                    process_name: None,
                    host: None,
                },
                NotificationItem {
                    id: "notif_fail".into(),
                    title: "Agent failed".into(),
                    body: "cargo check exited 1.".into(),
                    process_id: Some("agent_2".into()),
                    project_id: Some("proj_patterm".into()),
                    session_id: None,
                    kind: NotificationKind::Failure,
                    urgency: NotificationUrgency::Normal,
                    audience: NotificationAudience::User,
                    read: true,
                    resolved: false,
                    occurrences: 1,
                    created_at: "9m".into(),
                    updated_at: "9m".into(),
                    url: "/projects/proj_patterm".into(),
                    project_name: Some("patterm-desktop".into()),
                    process_name: None,
                    host: None,
                },
            ],
            notif: NotificationFeed::default(),
            project_combo: ComboboxState::default(),
            mobile_section: MobileSection::Threads,
            mobile_position: Default::default(),
            feedback: None,
            back_progress: 0.0,
            keyboard_inset: Default::default(),
            bots: vec![
                BotEntry {
                    id: "bot_assistant".into(),
                    name: "Patterm Assistant".into(),
                    project_id: "proj_bots".into(),
                    project_name: "Bots".into(),
                    session_id: None,
                    process_id: None,
                    harness: "claude".into(),
                    model: Some("claude-opus-4-6".into()),
                    host: None,
                },
                BotEntry {
                    id: "bot_index".into(),
                    name: "Index".into(),
                    project_id: "proj_bots".into(),
                    project_name: "Bots".into(),
                    session_id: None,
                    process_id: None,
                    harness: "codex".into(),
                    model: Some("gpt-5.4".into()),
                    host: Some("mac-studio".into()),
                },
            ],
            last_bot_id: Some("bot_assistant".into()),
            bot_picker_open: false,
            new_agent_open: false,
            launch_harness: HarnessId::Claude,
            launch_preset: 0,
            launch_worktree: None,
            launch_worktree_combo: ComboboxState::default(),
            launch_target: None,
            launch_target_combo: ComboboxState::default(),
            launch_prompt: TextEdit::new(""),
            launch_error: None,
            launch_pending: false,
            launch_drafts: Default::default(),
            launch_origin: None,
            new_project_open: false,
            project_host: HostScope::default(),
            project_host_id: None,
            pending_project_create: None,
            project_path: TextEdit::new(""),
            project_folders: Box::default(),
            project_name: TextEdit::new(""),
            project_create_dir: true,
            project_error: None,
            project_pending: false,
            confirm: None,
            pending_closes: Vec::new(),
            next_close_token: 0,
            selection_epoch: 0,
            project_action: None,
            sidebar_menu: None,
            sidebar_labels_read: 0,
            projects_hidden_in_threads: HashSet::new(),
            sidebar_pending: HashMap::new(),
            sidebar_action_seq: 0,
            pending_project_rename: None,
            project_snoozes: HashMap::new(),
            project_dialog_id: String::new(),
            waking: Default::default(),
            wake_error: None,
            sidebar_mode: SidebarMode::Projects,
            sidebar_collapsed: false,
            sidebar_width: crate::ds::sz::SIDEBAR_W,
            sidebar_resizing: false,
            terminal_drawer_open: false,
            drawer_height: super::drawer_height::DEFAULT,
            drawer_refit_at: None,
            last_workbench_tab: Tab::Conversation,
            pending_drawer_process: None,
            pending_link: None,
            pending_read: None,
        }
    }

    /// Clear all demo fixtures and transient overlay state when hydrating from a live server.
    pub fn reset_for_live(&mut self) {
        self.notification_tray_open = false;
        self.notifications.clear();
        self.notif = NotificationFeed::default();
        self.project_combo.close();
        self.bots.clear();
        self.last_bot_id = None;
        self.bot_picker_open = false;
        self.new_agent_open = false;
        self.launch_worktree_combo.close();
        self.launch_target_combo.close();
        self.launch_target = None;
        self.launch_prompt = TextEdit::new("");
        self.launch_error = None;
        self.launch_pending = false;
        self.new_project_open = false;
        self.project_host = HostScope::default();
        self.project_host_id = None;
        self.pending_project_create = None;
        self.project_path = TextEdit::new("");
        self.project_folders.reset();
        self.project_name = TextEdit::new("");
        self.project_error = None;
        self.project_pending = false;
        self.confirm = None;
        self.pending_closes.clear();
        self.project_action = None;
        self.sidebar_menu = None;
        self.projects_hidden_in_threads.clear();
        self.sidebar_pending.clear();
        self.pending_project_rename = None;
        self.project_snoozes.clear();
        self.project_dialog_id.clear();
        self.waking.clear();
        self.wake_error = None;
        self.sidebar_resizing = false;
        self.terminal_drawer_open = false;
        self.drawer_refit_at = None;
        self.last_workbench_tab = Tab::Conversation;
        self.pending_drawer_process = None;
        self.pending_link = None;
        self.pending_read = None;
    }

    /// Unread rows for a process (`unreadUrgency` keys): the server's counts once read,
    /// otherwise the loaded list.
    pub fn unread_for(&self, process_id: &str) -> u32 {
        match &self.notif.unread {
            Some(rows) => rows
                .iter()
                .filter(|row| row.process_id.as_deref() == Some(process_id))
                .map(|row| row.count.max(0) as u32)
                .sum(),
            None => self
                .notifications
                .iter()
                .filter(|n| n.unread() && n.process_id.as_deref() == Some(process_id))
                .count() as u32,
        }
    }

    /// The most urgent unread notification on a process, for its tab and row dots.
    pub fn unread_urgency(&self, process_id: &str) -> Option<NotificationUrgency> {
        match &self.notif.unread {
            Some(rows) => rows
                .iter()
                .filter(|row| row.count > 0 && row.process_id.as_deref() == Some(process_id))
                .map(|row| row.urgency)
                .max(),
            None => self
                .notifications
                .iter()
                .filter(|n| n.unread() && n.process_id.as_deref() == Some(process_id))
                .map(|n| n.urgency)
                .max(),
        }
    }

    /// `totalUnread`: every unread record on the server, snoozed projects' excepted. The
    /// tray's list holds only the pages loaded so far, so it never sets the badge once
    /// counts arrive.
    pub fn unread_total(&self) -> u32 {
        match &self.notif.unread {
            Some(rows) => {
                rows.iter().filter(|row| !row.snoozed).map(|row| row.count.max(0) as u32).sum()
            }
            None => self.notifications.iter().filter(|n| n.unread()).count() as u32,
        }
    }

    /// `anyUnread`: snoozed projects' records included, for Mark all read.
    pub fn any_unread(&self) -> bool {
        match &self.notif.unread {
            Some(rows) => rows.iter().any(|row| row.count > 0),
            None => self.notifications.iter().any(NotificationItem::unread),
        }
    }

    pub fn highest_urgency(&self) -> Option<NotificationUrgency> {
        match &self.notif.unread {
            Some(rows) => rows
                .iter()
                .filter(|row| !row.snoozed && row.count > 0)
                .map(|row| row.urgency)
                .max(),
            None => self.notifications.iter().filter(|n| n.unread()).map(|n| n.urgency).max(),
        }
    }

    /// Whether older pages remain to load, one is loading, or the list failed.
    pub fn notifications_more(&self) -> bool {
        self.notif.more
    }

    pub fn notifications_loading(&self) -> bool {
        self.notif.loading
    }

    pub fn notifications_error(&self) -> Option<&str> {
        self.notif.error.as_deref()
    }

    /// Take one read off the server's counts until they are read again.
    fn count_read(&mut self, item: &NotificationItem) {
        let Some(rows) = &mut self.notif.unread else {
            return;
        };
        let row = rows.iter_mut().find(|row| match &item.process_id {
            Some(pid) => row.process_id.as_deref() == Some(pid.as_str()),
            None => row.process_id.is_none() && row.project_id == item.project_id,
        });
        if let Some(row) = row {
            row.count -= 1;
        }
        rows.retain(|row| row.count > 0);
    }

    /// Reads and resolutions seen since the list started, applied to a page that may have
    /// been fetched before them (`settle`). The Unread view drops what is no longer unread.
    fn settle(&self, mut item: NotificationItem) -> Option<NotificationItem> {
        if let Some(&resolved) = self.notif.marks.get(&item.id) {
            item.read = true;
            item.resolved |= resolved;
        }
        if self.notif.read_locally.contains(&item.id) {
            item.read = true;
        }
        (!self.notif.unread_only || item.unread()).then_some(item)
    }

    pub fn active_bot(&self) -> Option<&BotEntry> {
        self.last_bot_id
            .as_deref()
            .and_then(|id| self.bots.iter().find(|b| b.id == id))
            .or_else(|| self.bots.first())
    }

    pub fn sync_bots(&mut self, bots: Vec<BotEntry>) {
        self.bots = bots;
        if self
            .last_bot_id
            .as_ref()
            .is_none_or(|id| !self.bots.iter().any(|b| &b.id == id))
        {
            self.last_bot_id = self.bots.first().map(|b| b.id.clone());
        }
    }

    pub fn select_bot(&mut self, id: &str) {
        self.last_bot_id = Some(id.to_owned());
    }

    /// Read a page's records one by one, so one record an older or newer host shapes
    /// differently cannot hide the rest.
    fn page_items(&self, value: &Value) -> (Vec<NotificationItem>, Option<String>) {
        let items = value
            .get("items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| serde_json::from_value::<NotificationRecord>(v.clone()).ok())
            .filter_map(|record| self.settle(NotificationItem::from_record(&record)))
            .collect();
        let cursor = value
            .get("next_cursor")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .map(str::to_owned);
        (items, cursor)
    }

    /// An older page: append what the list does not show yet.
    fn apply_notification_more(&mut self, value: &Value) {
        let (items, cursor) = self.page_items(value);
        for item in items {
            if !self.notifications.iter().any(|n| n.id == item.id) {
                self.notifications.push(item);
            }
        }
        self.notif.more = cursor.is_some();
        self.notif.cursor = cursor;
    }

    /// The newest page: new and repeated records move to the top, older pages stay.
    fn apply_notification_head(&mut self, value: &Value) {
        let (items, cursor) = self.page_items(value);
        let old = std::mem::take(&mut self.notifications);
        let fresh: HashSet<&str> = items.iter().map(|n| n.id.as_str()).collect();
        let rest: Vec<NotificationItem> =
            old.into_iter().filter(|n| !fresh.contains(n.id.as_str())).collect();
        self.notifications = items;
        self.notifications.extend(rest);
        if self.notif.cursor.is_none() && self.notif.more {
            self.notif.more = cursor.is_some();
            self.notif.cursor = cursor;
        }
    }

    fn resettle(&mut self) {
        let items = std::mem::take(&mut self.notifications);
        self.notifications = items.into_iter().filter_map(|n| self.settle(n)).collect();
    }

    /// Apply a `notifications-changed` change to the loaded list. Returns true when the list
    /// must start again; the caller reads the unread counts again after every change.
    pub fn apply_notification_change(&mut self, change: NotificationChange) -> bool {
        match change {
            NotificationChange::Raised { notification }
            | NotificationChange::Updated { notification } => {
                // A repeat can make a read record unread again; the server's copy is newer.
                self.notif.marks.remove(&notification.id);
                self.notif.read_locally.remove(&notification.id);
                self.notifications.retain(|n| n.id != notification.id);
                if let Some(item) = self.settle(NotificationItem::from_record(&notification)) {
                    self.notifications.insert(0, item);
                }
                false
            }
            NotificationChange::Read { ids } => {
                for id in ids {
                    self.notif.read_locally.remove(&id);
                    self.notif.marks.entry(id).or_insert(false);
                }
                self.resettle();
                false
            }
            NotificationChange::Resolved { ids } => {
                for id in ids {
                    self.notif.read_locally.remove(&id);
                    self.notif.marks.insert(id, true);
                }
                self.resettle();
                false
            }
            NotificationChange::Counts => false,
            NotificationChange::Reset => true,
        }
    }
}

/// The notification list's paging and writes (`NotificationHistory.vue`), unread counts
/// (`useNotifications.ts`), and this client's presence.
#[derive(Default)]
struct NotificationFeed {
    /// Starts again on a view switch, a reset and every reconnect; replies for an older
    /// list are dropped.
    generation: u64,
    cursor: Option<String>,
    /// Older pages remain. Starts true so the first page loads.
    more: bool,
    loading: bool,
    error: Option<String>,
    head_pending: bool,
    head_dirty: bool,
    /// The list's end is within reach of the viewport (`sentinelVisible`).
    near_end: bool,
    /// The Unread view's list, as last fetched.
    unread_only: bool,
    /// Ids read (false) or resolved (true) since the list started.
    marks: HashMap<String, bool>,
    /// Bumped on disconnect, so a write's late reply cannot revert a fresh list.
    epoch: u64,
    /// Ids this client marked read that the server has not confirmed yet.
    read_locally: HashSet<String>,
    /// Ids an in-flight mark-all read marked, for reverting it if the write fails.
    read_all: Option<Vec<String>>,
    /// `GET /api/notifications/state`, once read: badge, dots and Mark all read.
    unread: Option<Vec<NotificationUnread>>,
    state_fetch: u64,
    state_pending: bool,
    state_dirty: bool,
    /// The last presence sent on this socket, and when.
    presence: Option<(bool, bool)>,
    presence_at: f64,
    /// The window's focus as `App::on_focus` last reported it; `None` before the first
    /// report.
    window_focus: Option<bool>,
    /// When the current focus loss was first seen, while it settles.
    blur_at: Option<f64>,
    /// The report a notification opened by id, `(request, run id)`; a reply for any other
    /// request is dropped.
    report: Option<(u64, String)>,
    report_fetch: u64,
    /// Read-on-view writes sent, so a repeat is observable.
    viewed_reads: u32,
    /// What the focused window showed when it was last marked read.
    viewed: Option<ViewedTarget>,
    /// What the window shows while it is visible and focused, for raised notifications.
    in_view: Option<ViewedTarget>,
}

/// Before `App::on_focus` first reports: whether the page has the keyboard focus
/// (`document.hasFocus()`). A desktop window hears only that it has the focus, so until then it
/// opened behind another one, as after an update restarts it.
#[cfg(target_arch = "wasm32")]
fn window_focused() -> bool {
    use wasm_bindgen::JsCast;
    let Ok(document) = js_sys::Reflect::get(&js_sys::global(), &"document".into()) else {
        return true;
    };
    let Ok(has_focus) = js_sys::Reflect::get(&document, &"hasFocus".into()) else {
        return true;
    };
    let Ok(has_focus) = has_focus.dyn_into::<js_sys::Function>() else {
        return true;
    };
    has_focus
        .call0(&document)
        .ok()
        .and_then(|focused| focused.as_bool())
        .unwrap_or(true)
}

#[cfg(not(target_arch = "wasm32"))]
fn window_focused() -> bool {
    cfg!(target_os = "android")
}

/// Whether an agent asks for real input: a permission or a question.
pub fn session_awaiting_input(sess: &SessionEntry) -> bool {
    sess.asking.is_some() || sess.activity.awaits_input()
}

/// Whether an agent needs the user in the sidebar: real input or a close request.
pub fn session_waiting(sess: &SessionEntry) -> bool {
    sess.close_request.is_some() || session_awaiting_input(sess)
}

/// Whether an agent genuinely needs the user: real input, error or stopped.
/// A ready-to-close request alone is a tick, not Needs you, for counts, filters
/// and project summaries.
pub fn session_attention(sess: &SessionEntry) -> bool {
    session_awaiting_input(sess)
        || sess.activity == AgentActivity::Error
        || crate::state::conversation::session_ended(&sess.status)
}

/// A row's own activity as the sidebar shows it (`sidebar.activity` / `sessionPulse`): an
/// agent asking to close is `closing` even at a prompt; real input stays permission/question.
pub fn row_activity(sess: &SessionEntry) -> AgentActivity {
    if super::conversation::session_ended(&sess.status) {
        // `sessionPulse`: a stopped member, kept for its subagents, shows `DEAD_MARK`.
        AgentActivity::Dead
    } else if sess.close_request.is_some() {
        AgentActivity::Closing
    } else if session_waiting(sess) {
        if sess.activity == AgentActivity::Permission {
            AgentActivity::Permission
        } else {
            AgentActivity::Question
        }
    } else {
        sess.activity
    }
}

/// The `/api/agents` body a launch sends: the target host's selected harness, real preset
/// (if any), and explicit model/reasoning overrides.
pub(crate) fn launch_agent_payload(
    harness: HarnessId,
    selection: super::settings::LaunchSelection,
    project_id: String,
    worktree_id: Option<String>,
    prompt: String,
    hero: bool,
    files: Vec<patterm_protocol::agents::AgentAttachment>,
) -> LaunchAgent {
    LaunchAgent {
        harness: Some(harness),
        preset: selection.preset_id,
        model: selection.model,
        reasoning: selection.reasoning,
        service_tier: selection.service_tier,
        project_id,
        worktree_id,
        name: None,
        initial_prompt: (!prompt.is_empty()).then_some(prompt),
        initial_attachments: if hero { files } else { Vec::new() },
        placement: None,
    }
}

impl AppState {
    pub(super) fn normalise_launch_harness(&mut self) {
        let available = self.launch_harnesses();
        if !available.contains(&self.shell.launch_harness)
            && let Some(&first) = available.first()
        {
            self.choose_launch_harness(first);
        }
    }

    pub fn open_new_agent(&mut self) {
        self.shell.new_agent_open = true;
        self.shell.launch_error = None;
        self.shell.launch_target = None;
        self.shell.launch_target_combo.close();
        self.sandboxes.reset_launch_choice();
        self.ensure_launch_host_data();
        self.normalise_launch_harness();
        self.ensure_launch_sandbox_data();
        self.shell.launch_preset = 0;
        self.shell.launch_worktree = self
            .selected_worktree_id
            .clone()
            .filter(|id| self.launch_worktrees().iter().any(|worktree| &worktree.id == id));
        self.shell.launch_prompt = TextEdit::new("");
        self.reroute_launch_attachments(false);
    }

    pub fn close_new_agent(&mut self) {
        self.shell.new_agent_open = false;
        self.shell.launch_worktree_combo.close();
        self.shell.launch_target_combo.close();
        self.shell.launch_error = None;
    }

    pub fn launch_agent(&mut self) {
        self.launch_with_prompt(None);
    }

    /// The palette owns its own message. Only the composer can submit its draft and files.
    pub(super) fn launch_with_prompt(&mut self, palette_prompt: Option<&str>) {
        if !matches!(self.conn, ConnState::Live | ConnState::Demo) {
            return;
        }
        let hero = palette_prompt.is_none()
            && self.tab == Tab::NewConversation
            && !self.shell.new_agent_open;
        if palette_prompt.is_none() {
            self.shell.launch_prompt.finish_composition();
        }
        if hero {
            if self.shell.launch_prompt.text.trim().is_empty() {
                return;
            }
            if let Some(blocked) = self.attachments_block_send() {
                self.shell.launch_error = Some(blocked);
                return;
            }
        }
        if self.shell.launch_pending {
            return;
        }
        if self.active_project().is_none() {
            self.shell.launch_error = Some("Choose a project first.".into());
            return;
        }
        if let Some(error) = self.launch_target_error() {
            self.shell.launch_error = Some(error);
            return;
        }
        let Some(target) = self.current_launch_target() else {
            self.shell.launch_error =
                Some("The launch target is no longer available. Choose another.".into());
            return;
        };
        let worktree_id = self.shell.launch_worktree.clone();
        if let Some(id) = worktree_id.as_deref()
            && !self.launch_worktrees().iter().any(|worktree| worktree.id == id)
        {
            self.shell.launch_error = Some(
                "The chosen worktree is no longer available on this machine. Choose another or launch in the project directory."
                    .into(),
            );
            return;
        }
        if !self.launch_harnesses().contains(&self.shell.launch_harness) {
            self.shell.launch_error = Some("Select an available harness before launching.".into());
            return;
        }
        let placement = self.resolved_launch_placement();
        if placement == patterm_protocol::sandboxes::SessionPlacement::Sandbox
            && let Some(reason) = self.launch_sandbox_block_reason()
        {
            self.shell.launch_error = Some(reason);
            return;
        }
        let harness = self.shell.launch_harness;
        let selection = self.launch_selection();
        let model = selection.model.clone();
        // The hero's mention pills go out as their tokens (`outgoingText`).
        let prompt = match palette_prompt {
            Some(text) => text.trim().to_owned(),
            None => super::conversation::outgoing_text(&self.shell.launch_prompt),
        };

        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else {
                self.shell.launch_error = Some("No connection to the server.".into());
                return;
            };
            self.shell.launch_origin = hero.then(|| {
                (
                    target.project_id.clone(),
                    self.shell.launch_prompt.text.clone(),
                    self.composer_files().iter().map(|file| file.id.clone()).collect(),
                )
            });
            let files = if hero { self.ready_files() } else { Vec::new() };
            if placement == patterm_protocol::sandboxes::SessionPlacement::Sandbox {
                let payload = super::sandboxes::launch_sandbox_payload(
                    harness,
                    selection,
                    target.target_project_id.clone(),
                    worktree_id.clone(),
                    prompt,
                    hero,
                    files,
                );
                let body = serde_json::to_value(&payload).unwrap_or(Value::Null);
                let path = super::hosts::on_host("/api/sandboxes/launch", target.host.as_deref());
                net.send(NetCommand::HttpPost {
                    id: "launch_sandbox_agent".into(),
                    path,
                    body: Some(body),
                });
            } else {
                let payload = launch_agent_payload(
                    harness,
                    selection,
                    target.target_project_id.clone(),
                    worktree_id.clone(),
                    prompt,
                    hero,
                    files,
                );
                let body = serde_json::to_value(&payload).unwrap_or(Value::Null);
                let path = self.launch_agents_path(target.host.as_deref());
                net.send(NetCommand::HttpPost {
                    id: "launch_agent".into(),
                    path,
                    body: Some(body),
                });
            }
            self.shell.launch_error = None;
            self.shell.launch_pending = true;
            return;
        }

        // Demo mode never touches the network: append a local or demo sandbox session.
        let short = super::uuid::new_v4();
        let short = &short[..8];
        let id = format!("sess_{short}");
        let process_id = match &target.host {
            Some(host) => format!("{host}:agent_{short}"),
            None => format!("agent_{short}"),
        };
        let title = prompt
            .lines()
            .next()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| truncate_label(line, 52))
            .unwrap_or_else(|| format!("New {} agent", harness.short_label()));
        let project_id = target.project_id.clone();
        let (demo_sandbox, demo_summary) =
            if placement == patterm_protocol::sandboxes::SessionPlacement::Sandbox {
                use patterm_protocol::sandboxes::*;
                let ws = SandboxWorkspace {
                    id: format!("sandbox_{short}"),
                    project_id: project_id.clone(),
                    session_id: id.clone(),
                    process_id: process_id.clone(),
                    worktree_id: worktree_id.clone(),
                    harness,
                    provider: SandboxProvider::Sprites,
                    provider_label: PROVIDER_LABEL.into(),
                    sprite_name: format!("patterm-demo-{short}"),
                    sprite_id: None,
                    state: SandboxState::Provisioning,
                    phase: SandboxPhase::CreatingSprite,
                    status_message: Some("Creating Sprites sandbox…".into()),
                    error: None,
                    source_kind: self
                        .sandboxes
                        .eligibility
                        .as_ref()
                        .and_then(|e| e.source_kind)
                        .unwrap_or(SandboxSourceKind::GitBundle),
                    source_path: self.active_project().map(|p| p.path.clone()).unwrap_or_default(),
                    base_commit: self
                        .sandboxes
                        .eligibility
                        .as_ref()
                        .and_then(|e| e.base_commit.clone()),
                    remote_dir: "/workspace".into(),
                    can_resume: false,
                    can_retrieve: false,
                    can_cancel: true,
                    can_destroy: true,
                    cleanup_verified: false,
                    cleanup_verified_at: None,
                    last_retrieval: None,
                    created_at: "2026-12-23T20:00:00Z".into(),
                    ready_at: None,
                    destroyed_at: None,
                    updated_at: "2026-12-23T20:00:00Z".into(),
                    host: target.host.clone(),
                    assigned_branch: Some(format!("patterm/sb-{short}")),
                    imported_commit: None,
                    pushed_commit: None,
                    pr_url: None,
                    has_publish_request: None,
                    unsent_prompts: Vec::new(),
                    unconfirmed_prompts: Vec::new(),
                };
                let summary = super::sandboxes::sandbox_summary_from_workspace(&ws);
                (Some(ws), Some(summary))
            } else {
                (None, None)
            };
        self.sessions.insert(
            0,
            SessionEntry {
                native_agents: Vec::new(),
                id: id.clone(),
                project_id: project_id.clone(),
                title,
                process_id,
                status: "running".into(),
                activity: "working".into(),
                harness: harness.as_str().to_owned(),
                model,
                host: target.host,
                status_label: None,
                asking: None,
                close_request: None,
                snooze: None,
                parent_id: None,
                activity_at: None,
                goal: None,
                placement,
                sandbox: demo_summary,
            },
        );
        self.messages.clear();
        self.expanded_rows.clear();
        self.conversation_loading = false;
        self.conversation_error = None;
        self.select_session(&id);
        if let Some(ws) = demo_sandbox {
            self.adopt_sandbox_workspace(ws);
        }
        self.shell.mobile_section = MobileSection::Threads;
        self.close_new_agent();
    }

    pub fn open_new_project(&mut self) {
        if self.conn == ConnState::Live {
            self.ensure_hosts_loaded();
        }
        self.shell.new_project_open = true;
        self.shell.project_error = None;
        self.shell.project_pending = false;
        self.shell.project_host = HostScope::default();
        self.shell.project_host_id = None;
        self.shell.project_path = TextEdit::new("");
        self.shell.project_name = TextEdit::new("");
        self.restart_project_folders();
    }

    pub fn close_new_project(&mut self) {
        self.shell.new_project_open = false;
        self.shell.project_pending = false;
        self.shell.project_error = None;
    }

    /// The paired host's permanent id from the host list or the held workbench's peer mapping.
    fn project_peer_host_id(&self, host: &str) -> Option<String> {
        self.settings
            .hosts
            .as_ref()
            .and_then(|overview| overview.peers.iter().find(|peer| peer.name == host))
            .map(|peer| peer.host_id.clone())
            .or_else(|| self.peers.get(host).cloned())
    }

    /// Choose which host a new project belongs to (`null` is this host). The permanent id
    /// is captured with the choice so a same-name replacement host is refused on submit.
    pub fn choose_project_host(&mut self, host: Option<String>) {
        if self.shell.project_pending {
            return;
        }
        let host = host.filter(|host| !host.is_empty());
        self.shell.project_host.select(host.clone());
        self.shell.project_host_id =
            host.as_deref().and_then(|name| self.project_peer_host_id(name));
        self.shell.project_path = TextEdit::new("");
        self.shell.project_error = None;
        self.restart_project_folders();
    }

    fn project_create_target(&self) -> Result<PendingProjectCreate, String> {
        let Some(name) = self.shell.project_host.selected() else {
            return Ok(PendingProjectCreate {
                host: None,
                host_id: None,
            });
        };
        let Some(overview) = self.settings.hosts.as_ref() else {
            return Err("Still checking paired hosts. Try again in a moment.".into());
        };
        let Some(peer) = overview.peers.iter().find(|peer| peer.name == name) else {
            return Err(format!(
                "The paired host {name} is no longer paired. Choose another host."
            ));
        };
        if let Some(expected) = self.shell.project_host_id.as_deref()
            && peer.host_id != expected
        {
            return Err(format!("The paired host {name} was replaced. Choose the host again."));
        }
        if peer.link.state != patterm_protocol::hosts::PeerLinkState::Connected {
            return Err(format!(
                "The paired host {name} is offline. Reconnect it or choose {}.",
                self.this_host_label()
            ));
        }
        Ok(PendingProjectCreate {
            host: Some(name.to_owned()),
            host_id: Some(peer.host_id.clone()),
        })
    }

    pub fn create_project(&mut self) {
        if !self.can_change() {
            return;
        }
        if self.shell.project_pending {
            return;
        }
        let path = self.shell.project_path.text.trim().to_owned();
        if path.is_empty() {
            self.shell.project_error = Some("Enter a folder path.".into());
            return;
        }
        let name = self.shell.project_name.text.trim().to_owned();
        let create_directory = self.shell.project_create_dir;

        if self.conn == ConnState::Live {
            let target = match self.project_create_target() {
                Ok(target) => target,
                Err(error) => {
                    self.shell.project_error = Some(error);
                    return;
                }
            };
            let Some(net) = self.net.clone() else {
                self.shell.project_error = Some("No connection to the server.".into());
                return;
            };
            let payload = json!({
                "path": path,
                "name": name,
                "createDirectory": create_directory,
            });
            let path = hosts::on_host("/api/projects", target.host.as_deref());
            self.shell.pending_project_create = Some(target);
            net.send(NetCommand::HttpPost {
                id: "create_project".into(),
                path,
                body: Some(payload),
            });
            self.shell.project_error = None;
            self.shell.project_pending = true;
            return;
        }

        let folder_name = path
            .trim_end_matches('/')
            .rsplit('/')
            .find(|part| !part.is_empty())
            .unwrap_or("project")
            .to_owned();
        let name = if name.is_empty() { folder_name } else { name };
        let id = format!("proj_{}", &super::uuid::new_v4()[..8]);
        self.projects.push(ProjectEntry {
            id: id.clone(),
            name,
            path,
            kind: patterm_protocol::projects::ProjectKind::Workspace,
            host: None,
            host_id: None,
            remotes: Vec::new(),
            logo: None,
        });
        self.select_project(&id);
        self.shell.mobile_section = MobileSection::Threads;
        self.close_new_project();
    }

    /// `openProjectRename`: the project menu closes, then the rename dialog opens.
    pub fn open_project_rename(&mut self, project_id: &str) {
        self.discard_pending_project_rename();
        let Some(project) = self.projects.iter().find(|p| p.id == project_id) else {
            return;
        };
        let mut name = TextEdit::new(project.name.clone());
        let len = name.text.len();
        name.set_selection(0, len);
        self.project_menu_open = false;
        self.shell.project_dialog_id = super::uuid::new_v4();
        self.shell.project_action = Some(ProjectAction::Rename(ProjectRenameUi {
            project_id: project_id.to_owned(),
            name,
            busy: false,
            error: None,
        }));
    }

    /// `openProjectLogo`: fetch the files in the project that look like its logo.
    pub fn open_project_logo(&mut self, project_id: &str) {
        self.discard_pending_project_rename();
        let Some(project) = self.projects.iter().find(|p| p.id == project_id) else {
            return;
        };
        let form = ProjectLogoUi {
            host: project.host.clone(),
            host_id: self.host_id_for(project.host.as_deref()),
            project_id: project_id.to_owned(),
            project_name: project.name.clone(),
            candidates: Vec::new(),
            has_logo: project.logo.is_some(),
            loading: self.conn == ConnState::Live && self.net.is_some(),
            busy: false,
            error: None,
        };
        self.project_menu_open = false;
        self.shell.project_dialog_id = super::uuid::new_v4();
        self.shell.project_action = Some(ProjectAction::Logo(form));
        if self.conn == ConnState::Live
            && let Some(net) = &self.net
        {
            net.send(NetCommand::HttpGet {
                id: format!("project_logo_candidates:{}", self.shell.project_dialog_id),
                path: format!(
                    "/api/projects/{}/logo-candidates",
                    super::url_encode_component(project_id)
                ),
            });
        }
    }

    /// `openProjectSnooze`.
    pub fn open_project_snooze(&mut self, project_id: &str) {
        self.discard_pending_project_rename();
        let Some(project) = self.projects.iter().find(|p| p.id == project_id) else {
            return;
        };
        self.project_menu_open = false;
        self.shell.project_dialog_id = super::uuid::new_v4();
        self.shell.project_action = Some(ProjectAction::Snooze(ProjectSnoozeUi {
            project_id: project_id.to_owned(),
            project_name: project.name.clone(),
            custom: TextEdit::new(""),
            busy: false,
            error: None,
        }));
    }

    /// `openProjectRemove(project, liveAgents)`: names the agents the removal stops.
    pub fn open_project_remove(&mut self, project_id: &str) {
        self.discard_pending_project_rename();
        let Some(project) = self.projects.iter().find(|p| p.id == project_id) else {
            return;
        };
        let live_agents = self
            .sessions
            .iter()
            .filter(|s| {
                s.project_id == project_id
                    && !s.process_id.is_empty()
                    && !super::conversation::session_ended(&s.status)
            })
            .count();
        self.project_menu_open = false;
        self.shell.project_dialog_id = super::uuid::new_v4();
        self.shell.project_action = Some(ProjectAction::Remove(ProjectRemoveUi {
            project_id: project_id.to_owned(),
            project_name: project.name.clone(),
            project_path: project.path.clone(),
            live_agents,
            busy: false,
            error: None,
        }));
    }

    /// Dismiss whichever project dialog is open. A rename still in flight is abandoned and
    /// rolled back locally: the server may have committed it, and the next workbench snapshot
    /// or reconnect is authoritative. Nothing is replayed.
    pub fn close_project_action(&mut self) {
        self.discard_pending_project_rename();
        self.shell.project_action = None;
    }

    /// Undo an optimistic rename that no reply will settle, without guessing whether the
    /// server committed it. The authoritative workbench reconciles the name afterwards.
    fn discard_pending_project_rename(&mut self) {
        let Some(pending) = self.shell.pending_project_rename.take() else {
            return;
        };
        self.restore_project_name(
            pending.project_id,
            &pending.requested_name,
            pending.previous_name,
        );
    }

    /// The held workbench's name for a project, or none before the first snapshot.
    fn authoritative_project_name<'a>(&'a self, project_id: &str) -> Option<&'a str> {
        self.held_workbench
            .as_ref()?
            .snapshot
            .projects
            .iter()
            .find(|pw| pw.project.project.id == project_id)
            .map(|pw| pw.project.project.name.as_str())
    }

    /// Put the previous name back only while the optimistic one still shows and the
    /// authoritative workbench has not already accepted it.
    fn restore_project_name(&mut self, project_id: String, requested: &str, previous: String) {
        if self.authoritative_project_name(&project_id) == Some(requested) {
            return;
        }
        if let Some(project) = self.projects.iter_mut().find(|project| project.id == project_id)
            && project.name == requested
        {
            project.name = previous;
        }
    }

    /// The name a project row shows: an in-flight rename reads as applied until the server
    /// replies, and the authoritative name takes over once it does.
    pub fn display_project_name<'a>(&'a self, project: &'a ProjectEntry) -> &'a str {
        self.shell
            .pending_project_rename
            .as_ref()
            .filter(|pending| pending.project_id == project.id)
            .map_or(project.name.as_str(), |pending| pending.requested_name.as_str())
    }

    /// `submitRename`: trims the name, and leaves the folder's name alone. The new name shows
    /// at once and rolls back if the server refuses it.
    pub fn submit_project_rename(&mut self) {
        if !self.can_change() || self.shell.pending_project_rename.is_some() {
            return;
        }
        let live = self.conn == ConnState::Live;
        let net = self.net.clone();
        let (project_id, name, previous_name) = {
            let Some(ProjectAction::Rename(form)) = self.shell.project_action.as_mut() else {
                return;
            };
            if form.busy {
                return;
            }
            let project_id = form.project_id.clone();
            let name = form.name.text.trim().to_owned();
            if name.is_empty() {
                form.error = Some("Name the project.".into());
                return;
            }
            if name.encode_utf16().count() > 200 {
                form.error = Some("A project name has at most 200 characters.".into());
                return;
            }
            form.error = None;
            let Some(project) = self.projects.iter().find(|project| project.id == project_id)
            else {
                form.error = Some("This project is no longer available.".into());
                return;
            };
            (project_id, name, project.name.clone())
        };
        if name == previous_name {
            self.close_project_action();
            return;
        }
        if live {
            if net.is_none() {
                if let Some(ProjectAction::Rename(form)) = self.shell.project_action.as_mut() {
                    form.error = Some("No connection to the server.".into());
                }
                return;
            }
            if let Some(ProjectAction::Rename(form)) = self.shell.project_action.as_mut() {
                form.busy = true;
            }
            // A fresh token per attempt settles this write only: after a failed attempt is
            // retried, a late reply from the first can no longer close the same dialog.
            let dialog_id = super::uuid::new_v4();
            self.shell.project_dialog_id = dialog_id.clone();
            self.shell.pending_project_rename = Some(PendingProjectRename {
                project_id: project_id.clone(),
                dialog_id: dialog_id.clone(),
                previous_name,
                requested_name: name.clone(),
            });
            if let Some(project) = self.projects.iter_mut().find(|p| p.id == project_id) {
                project.name = name.clone();
            }
            if let Some(net) = net {
                net.send(NetCommand::HttpPut {
                    id: format!("project_rename:{dialog_id}"),
                    path: format!(
                        "/api/projects/{}/name",
                        super::url_encode_component(&project_id)
                    ),
                    body: Some(json!({ "name": name })),
                });
            }
            return;
        }
        if let Some(project) = self.projects.iter_mut().find(|p| p.id == project_id) {
            project.name = name;
        }
        self.shell.project_action = None;
    }

    /// Undo the optimistic name for one reply, if it is still the one on screen.
    fn rollback_project_rename(&mut self, dialog_id: &str) {
        let matches = self
            .shell
            .pending_project_rename
            .as_ref()
            .is_some_and(|pending| pending.dialog_id == dialog_id);
        if !matches {
            return;
        }
        if let Some(pending) = self.shell.pending_project_rename.take() {
            self.restore_project_name(
                pending.project_id,
                &pending.requested_name,
                pending.previous_name,
            );
        }
    }

    /// `ProjectLogoDialog.save`: a candidate or uploaded data URL, or `None` for the monogram.
    pub fn select_project_logo(&mut self, data: String) {
        #[cfg(target_arch = "wasm32")]
        self.prepare_logo(crate::net::LogoSource::Candidate(data));
        #[cfg(not(target_arch = "wasm32"))]
        self.submit_project_logo(Some(data));
    }

    pub fn pick_project_logo(&mut self, tx: &mut rune::Tx) {
        let dialog = self.shell.project_dialog_id.clone();
        let options = rune::FileDialogOptions {
            title: "Project logo".into(),
            ..Default::default()
        };
        tx.pick_files(options, move |st: &mut AppState, files, _| {
            if st.shell.project_dialog_id != dialog || !st.can_change() {
                return;
            }
            let file = match files {
                Ok(Some(files)) => files.into_iter().next(),
                Ok(None) => return,
                Err(_) => {
                    if let Some(ProjectAction::Logo(form)) = st.shell.project_action.as_mut() {
                        form.error = Some("Could not open the file picker.".into());
                    }
                    return;
                }
            };
            let Some(file) = file else { return };
            #[cfg(target_arch = "wasm32")]
            st.prepare_logo(crate::net::LogoSource::Upload(file));
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(ProjectAction::Logo(form)) = st.shell.project_action.as_mut()
                && !form.busy
                && !form.loading
                && let Some(net) = &st.net
            {
                form.error = None;
                form.busy = true;
                net.prepare_logo(format!("project_raster:{dialog}"), file);
            }
        });
    }

    #[cfg(target_arch = "wasm32")]
    fn prepare_logo(&mut self, source: crate::net::LogoSource) {
        if !self.can_change() {
            return;
        }
        let Some(ProjectAction::Logo(form)) = self.shell.project_action.as_mut() else {
            return;
        };
        if form.loading || form.busy {
            return;
        }
        if let Some(net) = &self.net {
            form.busy = true;
            form.error = None;
            net.prepare_logo(format!("project_raster:{}", self.shell.project_dialog_id), source);
        }
    }

    pub fn submit_project_logo(&mut self, logo: Option<String>) {
        if !self.can_change() {
            return;
        }
        let Some(ProjectAction::Logo(target)) = self.shell.project_action.as_ref() else {
            return;
        };
        if !self.host_identity_matches(target.host.as_deref(), target.host_id.as_deref())
            || !self.projects.iter().any(|p| p.id == target.project_id && p.host == target.host)
        {
            if let Some(ProjectAction::Logo(form)) = self.shell.project_action.as_mut() {
                form.error =
                    Some("The project or its host changed. Reopen the logo picker.".into());
            }
            return;
        }
        let Some(ProjectAction::Logo(form)) = self.shell.project_action.as_mut() else {
            return;
        };
        if form.busy || form.loading {
            return;
        }
        form.error = None;
        let project_id = form.project_id.clone();
        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else {
                form.error = Some("No connection to the server.".into());
                return;
            };
            form.busy = true;
            net.send(NetCommand::HttpPut {
                id: format!("project_logo:{}", self.shell.project_dialog_id),
                path: format!("/api/projects/{}/logo", super::url_encode_component(&project_id)),
                body: Some(json!({ "logo": logo })),
            });
            return;
        }
        self.shell.project_action = None;
        if let Some(project) = self.projects.iter_mut().find(|p| p.id == project_id) {
            project.logo = logo;
        }
    }

    /// `snoozeProjectUntil`.
    pub fn snooze_project_until(&mut self, until: jiff::Timestamp) {
        if !self.can_change() {
            return;
        }
        let Some(ProjectAction::Snooze(form)) = self.shell.project_action.as_mut() else {
            return;
        };
        if form.busy {
            return;
        }
        let until = until.to_string();
        form.error = None;
        let project_id = form.project_id.clone();
        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else {
                form.error = Some("No connection to the server.".into());
                return;
            };
            let body = serde_json::to_value(SnoozeProject {
                until: until.clone(),
            })
            .unwrap_or(Value::Null);
            form.busy = true;
            net.send(NetCommand::HttpPut {
                id: format!("project_snooze:{}", self.shell.project_dialog_id),
                path: format!("/api/projects/{}/snooze", super::url_encode_component(&project_id)),
                body: Some(body),
            });
            return;
        }
        self.shell.project_snoozes.insert(project_id, until);
        self.shell.project_action = None;
    }

    pub fn snooze_project_for(&mut self, hours: i64) {
        let seconds = project_now().as_second().saturating_add(hours * 3600);
        if let Ok(until) = jiff::Timestamp::from_second(seconds) {
            self.snooze_project_until(until);
        }
    }

    pub fn snooze_project_next_workday(&mut self) {
        self.snooze_project_until(next_workday_start(
            &self.settings.local_notifications().workday_start,
        ));
    }

    /// The custom `datetime-local` field: a local date-time such as `2026-12-14T09:00`.
    pub fn submit_project_snooze_custom(&mut self) {
        let Some(ProjectAction::Snooze(form)) = self.shell.project_action.as_mut() else {
            return;
        };
        if form.busy {
            return;
        }
        let ts = match Self::custom_wake_time(&form.custom.text) {
            Ok(ts) => ts,
            Err(error) => {
                form.error = Some(error.into());
                return;
            }
        };
        form.error = None;
        self.snooze_project_until(ts);
    }

    pub fn custom_wake_time(raw: &str) -> Result<jiff::Timestamp, &'static str> {
        let mut text = raw.trim().replace(' ', "T");
        if text.is_empty() {
            return Err("Choose a time.");
        }
        if text.len() == 16 {
            text.push_str(":00");
        }
        let local = text
            .parse::<jiff::civil::DateTime>()
            .map_err(|_| "Use a time such as 2026-12-14 09:00.")?;
        let ts = project_zone()
            .to_ambiguous_timestamp(local)
            .unambiguous()
            .map_err(|_| "This time is skipped or occurs twice. Choose another.")?;
        if ts <= project_now() {
            return Err("Choose a time in the future.");
        }
        Ok(ts)
    }

    /// `wakeProject`: the project's held notifications return to the tray.
    pub fn wake_project(&mut self, project_id: &str) {
        if !self.can_change() {
            return;
        }
        if self.conn == ConnState::Live {
            if let Some(net) = &self.net {
                if self.shell.waking.contains_key(project_id) {
                    return;
                }
                let attempt = super::uuid::new_v4();
                self.shell.waking.insert(project_id.to_owned(), attempt.clone());
                self.shell.wake_error = None;
                net.send(NetCommand::HttpDelete {
                    id: format!("project_wake:{attempt}:{project_id}"),
                    path: format!(
                        "/api/projects/{}/snooze",
                        super::url_encode_component(project_id)
                    ),
                });
            }
            return;
        }
        self.shell.project_snoozes.remove(project_id);
    }

    /// `submitRemove`: removes Patterm's records, stopping live agents first on the server.
    pub fn submit_project_remove(&mut self) {
        if !self.can_change() {
            return;
        }
        let Some(ProjectAction::Remove(form)) = self.shell.project_action.as_mut() else {
            return;
        };
        if form.busy {
            return;
        }
        form.error = None;
        let project_id = form.project_id.clone();
        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else {
                form.error = Some("No connection to the server.".into());
                return;
            };
            form.busy = true;
            net.send(NetCommand::HttpDelete {
                id: format!("project_remove:{}", self.shell.project_dialog_id),
                path: format!("/api/projects/{}", super::url_encode_component(&project_id)),
            });
            return;
        }
        self.remove_project_local(&project_id);
    }

    fn remove_project_local(&mut self, project_id: &str) {
        self.shell.project_action = None;
        self.projects.retain(|p| p.id != project_id);
        self.sessions.retain(|s| s.project_id != project_id);
        self.processes.retain(|p| p.project_id != project_id);
        self.worktrees.retain(|w| w.project_id != project_id);
        self.shell.project_snoozes.remove(project_id);
        if self.selected_project_id.as_deref() == Some(project_id) {
            match self.projects.first().map(|p| p.id.clone()) {
                Some(next) => self.select_project(&next),
                None => {
                    self.selected_project_id = None;
                    self.selected_session_id = None;
                    self.messages.clear();
                    self.tab = Tab::Conversation;
                }
            }
        }
    }

    /// Mirror a typed `Project` from a rename or logo response. A paired host's reply omits
    /// `host`, so keep the project's peer identity unless the response names one.
    fn apply_project_update(&mut self, project: &Project) {
        let next_host_id = project.host.as_deref().and_then(|host| self.project_peer_host_id(host));
        if let Some(entry) = self.projects.iter_mut().find(|p| p.id == project.id) {
            entry.name = project.name.clone();
            entry.path = project.path.clone();
            entry.logo = project.logo.clone();
            entry.kind = project.kind;
            if let Some(host) = &project.host {
                if entry.host.as_deref() != Some(host.as_str()) {
                    entry.host = Some(host.clone());
                    entry.host_id = next_host_id;
                }
            } else if entry.host.is_none() {
                entry.host_id = None;
            }
        }
    }

    fn project_action_error(&mut self, message: String) {
        match self.shell.project_action.as_mut() {
            Some(ProjectAction::Rename(form)) => {
                form.busy = false;
                form.error = Some(message);
            }
            Some(ProjectAction::Logo(form)) => {
                form.busy = false;
                form.loading = false;
                form.error = Some(message);
            }
            Some(ProjectAction::Snooze(form)) => {
                form.busy = false;
                form.error = Some(message);
            }
            Some(ProjectAction::Remove(form)) => {
                form.busy = false;
                form.error = Some(message);
            }
            Some(ProjectAction::AgentSnooze(form)) => {
                form.busy = false;
                form.error = Some(message);
            }
            Some(ProjectAction::AgentTimer(form)) => {
                form.busy = false;
                form.error = Some(message);
            }
            None => {}
        }
    }

    // ── Sidebar row context menu and mobile drawer ─────────────────────────

    /// Open the row context menu for a session (family root or subagent).
    pub fn open_sidebar_session_menu(
        &mut self,
        session_id: &str,
        point: PointerPress,
        drawer: bool,
    ) -> bool {
        let Some(sess) = self.sessions.iter().find(|s| s.id == session_id) else {
            return false;
        };
        let members = self.session_descendant_count(&sess.id);
        let host = sess.host.clone();
        let host_id = self.host_id_for(host.as_deref());
        let target = SidebarMenuTarget::Session {
            session_id: sess.id.clone(),
            process_id: sess.process_id.clone(),
            host,
            host_id,
            label: sess.title.clone(),
            snoozed: sess.is_snoozed(),
            ended: super::conversation::session_ended(&sess.status),
            members,
            members_shown: self.nav.sidebar.folded_families.contains(&sess.id),
        };
        self.shell.sidebar_menu = Some(SidebarContextMenu {
            target,
            point,
            drawer,
            status_open: false,
            labels: StatusLabels::Loading,
        });
        self.load_sidebar_labels();
        true
    }

    /// Open the row context menu for a process row.
    pub fn open_sidebar_process_menu(
        &mut self,
        process_id: &str,
        point: PointerPress,
        drawer: bool,
    ) -> bool {
        let Some(process) = self.processes.iter().find(|p| p.id == process_id) else {
            return false;
        };
        let host = process.host.clone();
        let host_id = self.host_id_for(host.as_deref());
        let target = SidebarMenuTarget::Process {
            process_id: process.id.clone(),
            host,
            host_id,
            label: process.name.clone(),
        };
        self.shell.sidebar_menu = Some(SidebarContextMenu {
            target,
            point,
            drawer,
            status_open: false,
            labels: StatusLabels::Loading,
        });
        true
    }

    /// Open the row context menu for a project row.
    pub fn open_sidebar_project_menu(
        &mut self,
        project_id: &str,
        point: PointerPress,
        drawer: bool,
    ) -> bool {
        let Some(project) = self.projects.iter().find(|p| p.id == project_id) else {
            return false;
        };
        let host = project.host.clone();
        let host_id = self.host_id_for(host.as_deref());
        let target = SidebarMenuTarget::Project {
            project_id: project.id.clone(),
            host,
            host_id,
            label: self.display_project_name(project).to_owned(),
            path: project.path.clone(),
            personal: project.kind == ProjectKind::Personal,
            snoozed: self.project_snoozed(&project.id),
        };
        self.shell.sidebar_menu = Some(SidebarContextMenu {
            target,
            point,
            drawer,
            status_open: false,
            labels: StatusLabels::Loading,
        });
        true
    }

    pub fn close_sidebar_menu(&mut self) {
        self.shell.sidebar_menu = None;
    }

    fn session_descendant_count(&self, parent: &str) -> usize {
        let mut count = 0;
        let mut stack = vec![parent.to_owned()];
        let mut seen = HashSet::new();
        while let Some(id) = stack.pop() {
            for child in
                self.sessions.iter().filter(|s| s.parent_id.as_deref() == Some(id.as_str()))
            {
                if seen.insert(child.id.clone()) {
                    count += 1;
                    stack.push(child.id.clone());
                }
            }
        }
        count
    }

    /// The paired host's permanent id under its current display name, if known.
    fn host_id_for(&self, host: Option<&str>) -> Option<String> {
        host.and_then(|name| self.peers.get(name).cloned())
    }

    /// Whether the permanent host behind `host` is still the same one captured with the
    /// target. A renamed or re-paired host that reuses a display name does not match.
    fn host_identity_matches(&self, host: Option<&str>, host_id: Option<&str>) -> bool {
        match host {
            // A remote action or confirmation needs a known permanent host id; an absent
            // mapping never matches, just as a rename target cannot pin an unknown host.
            Some(name) => {
                let Some(expected) = host_id else {
                    return false;
                };
                self.peers.get(name).map(String::as_str) == Some(expected)
            }
            None => host_id.is_none(),
        }
    }

    fn sidebar_host_changed(&self, target: &SidebarMenuTarget) -> bool {
        let (host, host_id) = match target {
            SidebarMenuTarget::Session { host, host_id, .. }
            | SidebarMenuTarget::Process { host, host_id, .. }
            | SidebarMenuTarget::Project { host, host_id, .. } => (host, host_id),
        };
        !self.host_identity_matches(host.as_deref(), host_id.as_deref())
    }

    /// Whether the record a context menu captured still exists with the same identity,
    /// including its host and permanent host id, so a stale menu never touches another record.
    pub(crate) fn sidebar_target_valid(&self, target: &SidebarMenuTarget) -> bool {
        match target {
            SidebarMenuTarget::Session {
                session_id,
                process_id,
                host,
                host_id,
                ..
            } => {
                self.host_identity_matches(host.as_deref(), host_id.as_deref())
                    && self.sessions.iter().any(|s| {
                        &s.id == session_id && &s.process_id == process_id && &s.host == host
                    })
            }
            SidebarMenuTarget::Process {
                process_id,
                host,
                host_id,
                ..
            } => {
                self.host_identity_matches(host.as_deref(), host_id.as_deref())
                    && self.processes.iter().any(|p| &p.id == process_id && &p.host == host)
            }
            SidebarMenuTarget::Project {
                project_id,
                host,
                host_id,
                ..
            } => {
                self.host_identity_matches(host.as_deref(), host_id.as_deref())
                    && self.projects.iter().any(|p| &p.id == project_id && &p.host == host)
            }
        }
    }

    pub(crate) fn sidebar_target_session(
        &self,
        target: &SidebarMenuTarget,
    ) -> Option<&SessionEntry> {
        let SidebarMenuTarget::Session {
            session_id,
            process_id,
            host,
            host_id,
            ..
        } = target
        else {
            return None;
        };
        if !self.host_identity_matches(host.as_deref(), host_id.as_deref()) {
            return None;
        }
        self.sessions
            .iter()
            .find(|s| &s.id == session_id && &s.process_id == process_id && &s.host == host)
    }

    pub(crate) fn sidebar_target_process(
        &self,
        target: &SidebarMenuTarget,
    ) -> Option<&ProcessEntry> {
        let SidebarMenuTarget::Process {
            process_id,
            host,
            host_id,
            ..
        } = target
        else {
            return None;
        };
        if !self.host_identity_matches(host.as_deref(), host_id.as_deref()) {
            return None;
        }
        self.processes.iter().find(|p| &p.id == process_id && &p.host == host)
    }

    fn sidebar_target_invalid_message(&self, target: &SidebarMenuTarget) -> String {
        if self.sidebar_host_changed(target) {
            return "This paired host changed while this was open. Reopen it to try again.".into();
        }
        match target {
            SidebarMenuTarget::Session { .. } => "This agent is no longer available.".into(),
            SidebarMenuTarget::Process { .. } => "This process is no longer available.".into(),
            SidebarMenuTarget::Project { .. } => "This project is no longer available.".into(),
        }
    }

    fn sidebar_stale_reply_message(&self, target: &SidebarMenuTarget) -> String {
        if self.sidebar_host_changed(target) {
            return "This paired host changed before the server answered. Refresh to see the current state.".into();
        }
        match target {
            SidebarMenuTarget::Session { .. } => {
                "This agent changed before the server answered. Refresh to see the current state."
                    .into()
            }
            SidebarMenuTarget::Process { .. } => {
                "This process changed before the server answered. Refresh to see the current state."
                    .into()
            }
            SidebarMenuTarget::Project { .. } => {
                "This project changed before the server answered. Refresh to see the current state."
                    .into()
            }
        }
    }

    fn next_sidebar_action_token(&mut self) -> u64 {
        self.shell.sidebar_action_seq = self.shell.sidebar_action_seq.wrapping_add(1).max(1);
        self.shell.sidebar_action_seq
    }

    fn sidebar_action_id(kind: SidebarRequestKind, token: u64) -> String {
        format!("{SIDEBAR_ACTION_ID}{}:{token}", kind.tag())
    }

    fn sidebar_action_in_flight(
        &self,
        kind: SidebarRequestKind,
        target: &SidebarMenuTarget,
    ) -> bool {
        self.shell
            .sidebar_pending
            .values()
            .any(|pending| pending.kind == kind && pending.target == *target)
    }

    fn sidebar_dialog_attempt(&self, kind: SidebarRequestKind, token: u64) -> bool {
        match (kind, self.shell.project_action.as_ref()) {
            (SidebarRequestKind::Snooze, Some(ProjectAction::AgentSnooze(form))) => {
                form.attempt == Some(token)
            }
            (SidebarRequestKind::Timer, Some(ProjectAction::AgentTimer(form))) => {
                form.attempt == Some(token)
            }
            _ => false,
        }
    }

    /// Show an error on the still-open dialog for this exact attempt. Returns false when
    /// that dialog was dismissed or replaced, leaving the newer dialog untouched.
    fn sidebar_set_dialog_failure(
        &mut self,
        kind: SidebarRequestKind,
        token: u64,
        message: &str,
    ) -> bool {
        match (kind, self.shell.project_action.as_mut()) {
            (SidebarRequestKind::Snooze, Some(ProjectAction::AgentSnooze(form)))
                if form.attempt == Some(token) =>
            {
                form.busy = false;
                form.attempt = None;
                form.error = Some(message.to_owned());
                true
            }
            (SidebarRequestKind::Timer, Some(ProjectAction::AgentTimer(form)))
                if form.attempt == Some(token) =>
            {
                form.busy = false;
                form.attempt = None;
                form.error = Some(message.to_owned());
                true
            }
            _ => false,
        }
    }

    /// Drop stale menus, confirmations and dialogs on disconnect, and report any sidebar
    /// action whose delivery is now unknown. Its reply, if one arrives, is ignored by token.
    pub(crate) fn sidebar_on_disconnect(&mut self) {
        let pending = std::mem::take(&mut self.shell.sidebar_pending);
        let mut messages: Vec<&'static str> = Vec::new();
        for (_, action) in pending {
            let message = match action.kind {
                SidebarRequestKind::Snooze => {
                    "Delivery unknown. Check whether the agent was snoozed after reconnecting."
                }
                SidebarRequestKind::Timer => {
                    "Delivery unknown. Check whether the timer was set after reconnecting."
                }
                SidebarRequestKind::Wake => {
                    "Delivery unknown. Check whether the agent woke after reconnecting."
                }
                SidebarRequestKind::Status => {
                    "Delivery unknown. Check the agent's status after reconnecting."
                }
            };
            if !messages.contains(&message) {
                messages.push(message);
            }
        }
        if !messages.is_empty() {
            self.shell.feedback = Some((Feedback::ActionFailed(messages.join(" ")), None));
        }
        self.shell.sidebar_menu = None;
        self.shell.confirm = None;
        self.close_project_action();
    }

    /// Handle the single reply to a sidebar snooze, timer or wake request. A reply for a
    /// dismissed or replaced dialog never edits the dialog now showing; success closes only
    /// the matching attempt, failures stay visible, and nothing is retried.
    pub(crate) fn sidebar_action_on_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let Some(rest) = id.strip_prefix(SIDEBAR_ACTION_ID) else {
            return;
        };
        let Some((tag, token)) = rest.split_once(':') else {
            return;
        };
        if tag == "labels" {
            self.on_sidebar_labels(token, result.filter(|_| ok), error);
            return;
        }
        let Some(kind) = SidebarRequestKind::parse(tag) else {
            return;
        };
        let Ok(token) = token.parse::<u64>() else {
            return;
        };
        let Some(pending) = self.shell.sidebar_pending.remove(&token) else {
            return;
        };
        if pending.kind != kind {
            return;
        }
        let unknown =
            self.conn != ConnState::Live || error.as_deref().is_some_and(delivery_unknown);
        let target_valid = self.sidebar_target_valid(&pending.target);
        let refusal = error
            .as_deref()
            .map(str::trim)
            .filter(|message| !message.is_empty())
            .map(str::to_owned);
        match pending.kind {
            SidebarRequestKind::Status => {
                let pinned = result
                    .filter(|_| ok)
                    .and_then(|value| serde_json::from_value::<PinnedStatusLabel>(value).ok());
                match pinned {
                    Some(pinned) if target_valid => {
                        if let SidebarMenuTarget::Session { session_id, .. } = &pending.target
                            && let Some(sess) =
                                self.sessions.iter_mut().find(|s| &s.id == session_id)
                        {
                            sess.status_label = pinned.label.map(|label| StatusLabelEntry {
                                name: label.name,
                                color: label.color,
                            });
                        }
                    }
                    _ => {
                        let message = if !target_valid {
                            self.sidebar_stale_reply_message(&pending.target)
                        } else if ok || unknown {
                            "Delivery unknown. Check the agent's status before trying again.".into()
                        } else {
                            refusal.unwrap_or_else(|| "Could not set the status.".into())
                        };
                        self.shell.feedback = Some((Feedback::ActionFailed(message), None));
                    }
                }
                if self.conn == ConnState::Live {
                    self.request_workbench_sync(false);
                }
            }
            SidebarRequestKind::Wake => {
                if ok {
                    let confirmed = result
                        .and_then(|value| serde_json::from_value::<AgentSnoozed>(value).ok())
                        .is_some_and(|answer| !answer.snoozed);
                    if confirmed && target_valid {
                        if let SidebarMenuTarget::Session {
                            session_id,
                            process_id,
                            host,
                            ..
                        } = &pending.target
                            && let Some(sess) = self.sessions.iter_mut().find(|s| {
                                &s.id == session_id
                                    && &s.process_id == process_id
                                    && &s.host == host
                            })
                        {
                            sess.snooze = None;
                        }
                        if self.conn == ConnState::Live {
                            self.request_workbench_sync(false);
                        }
                    } else {
                        let message = if !target_valid {
                            self.sidebar_stale_reply_message(&pending.target)
                        } else {
                            "Waking the agent succeeded, but the server's answer was unexpected. Refresh to check its state."
                                .into()
                        };
                        self.shell.feedback = Some((Feedback::ActionFailed(message), None));
                        if self.conn == ConnState::Live {
                            self.request_workbench_sync(false);
                        }
                    }
                } else {
                    let message = if !target_valid {
                        self.sidebar_stale_reply_message(&pending.target)
                    } else if unknown {
                        "Delivery unknown. Check whether the agent woke before trying again.".into()
                    } else {
                        refusal.unwrap_or_else(|| "Could not wake the agent.".into())
                    };
                    self.shell.feedback = Some((Feedback::ActionFailed(message), None));
                    if self.conn == ConnState::Live {
                        self.request_workbench_sync(false);
                    }
                }
            }
            SidebarRequestKind::Snooze | SidebarRequestKind::Timer => {
                let same_dialog = self.sidebar_dialog_attempt(pending.kind, token);
                if ok {
                    let confirmed = match pending.kind {
                        SidebarRequestKind::Snooze => result
                            .and_then(|value| serde_json::from_value::<AgentSnoozed>(value).ok())
                            .is_some_and(|answer| answer.snoozed),
                        SidebarRequestKind::Timer => {
                            let expected = match &pending.target {
                                SidebarMenuTarget::Session { process_id, .. } => {
                                    process_id.as_str()
                                }
                                _ => "",
                            };
                            result
                                .and_then(|value| serde_json::from_value::<Timer>(value).ok())
                                .is_some_and(|timer| {
                                    timer.owner_process_id.as_deref() == Some(expected)
                                })
                        }
                        SidebarRequestKind::Wake | SidebarRequestKind::Status => false,
                    };
                    if confirmed && target_valid {
                        if pending.kind == SidebarRequestKind::Snooze
                            && let SidebarMenuTarget::Session {
                                session_id,
                                process_id,
                                host,
                                ..
                            } = &pending.target
                            && let Some(sess) = self.sessions.iter_mut().find(|s| {
                                &s.id == session_id
                                    && &s.process_id == process_id
                                    && &s.host == host
                            })
                        {
                            sess.snooze = Some(AgentSnooze {
                                snoozed_at: Some(project_now().to_string()),
                                reminder: pending.reminder.clone(),
                            });
                        }
                        if same_dialog {
                            self.shell.project_action = None;
                        }
                        if self.conn == ConnState::Live {
                            self.request_workbench_sync(false);
                        }
                    } else {
                        let message = if !target_valid {
                            self.sidebar_stale_reply_message(&pending.target)
                        } else {
                            match pending.kind {
                                SidebarRequestKind::Snooze => {
                                    "Snoozed, but the server's answer was unexpected. Refresh before trying again."
                                }
                                SidebarRequestKind::Timer => {
                                    "Timer set, but the server's answer was unexpected. Refresh before trying again."
                                }
                                SidebarRequestKind::Wake | SidebarRequestKind::Status => "",
                            }
                            .into()
                        };
                        if !self.sidebar_set_dialog_failure(pending.kind, token, &message) {
                            self.shell.feedback = Some((Feedback::ActionFailed(message), None));
                        }
                        if self.conn == ConnState::Live {
                            self.request_workbench_sync(false);
                        }
                    }
                } else {
                    let message = if !target_valid {
                        self.sidebar_stale_reply_message(&pending.target)
                    } else if unknown {
                        match pending.kind {
                            SidebarRequestKind::Snooze => {
                                "Delivery unknown. Check whether the agent was snoozed before trying again."
                            }
                            SidebarRequestKind::Timer => {
                                "Delivery unknown. Check whether the timer was set before trying again."
                            }
                            SidebarRequestKind::Wake | SidebarRequestKind::Status => "",
                        }
                        .into()
                    } else {
                        refusal.unwrap_or_else(|| match pending.kind {
                            SidebarRequestKind::Snooze => "Could not snooze the agent.".into(),
                            SidebarRequestKind::Timer => "Could not set the timer.".into(),
                            SidebarRequestKind::Wake | SidebarRequestKind::Status => {
                                "Could not change the agent.".into()
                            }
                        })
                    };
                    if unknown {
                        // A disconnect may close the dialog before this reply is painted, so
                        // the unknown outcome also gets the window alert.
                        self.shell.feedback = Some((Feedback::ActionFailed(message.clone()), None));
                    }
                    let edited = self.sidebar_set_dialog_failure(pending.kind, token, &message);
                    if !edited && !unknown {
                        self.shell.feedback = Some((Feedback::ActionFailed(message), None));
                    }
                    if self.conn == ConnState::Live {
                        self.request_workbench_sync(false);
                    }
                }
            }
        }
    }

    /// `projectShown(allAgents, id)`: whether a project's agents list in Threads.
    pub fn project_shown_in_threads(&self, project_id: &str) -> bool {
        !self.shell.projects_hidden_in_threads.contains(project_id)
    }

    pub fn toggle_project_shown_in_threads(&mut self, project_id: &str) -> bool {
        if self.shell.projects_hidden_in_threads.remove(project_id) {
            true
        } else {
            self.shell.projects_hidden_in_threads.insert(project_id.to_owned());
            false
        }
    }

    /// Wake one snoozed agent by its captured identity. Remote snooze routes are not relayed,
    /// so only this host's agents are woken. The success reply clears the snooze; a refusal
    /// or unknown delivery is shown instead of being retried.
    pub fn wake_sidebar_session(&mut self, target: &SidebarMenuTarget) -> bool {
        let SidebarMenuTarget::Session {
            process_id, host, ..
        } = target
        else {
            return false;
        };
        if host.is_some() || process_id.is_empty() || !self.sidebar_target_valid(target) {
            return false;
        }
        let Some(sess) = self.sidebar_target_session(target) else {
            return false;
        };
        if !sess.is_snoozed() {
            return false;
        }
        if self.sidebar_action_in_flight(SidebarRequestKind::Wake, target) || !self.can_change() {
            return false;
        }
        match self.conn {
            ConnState::Live => {
                let Some(net) = self.net.clone() else {
                    return false;
                };
                let token = self.next_sidebar_action_token();
                self.shell.sidebar_pending.insert(
                    token,
                    PendingSidebarAction {
                        kind: SidebarRequestKind::Wake,
                        target: target.clone(),
                        reminder: None,
                    },
                );
                net.send(NetCommand::HttpDelete {
                    id: Self::sidebar_action_id(SidebarRequestKind::Wake, token),
                    path: format!(
                        "/api/processes/{}/snooze",
                        super::url_encode_component(process_id)
                    ),
                });
            }
            ConnState::Demo => {
                if let SidebarMenuTarget::Session { session_id, .. } = target
                    && let Some(sess) = self.sessions.iter_mut().find(|s| &s.id == session_id)
                {
                    sess.snooze = None;
                }
            }
            _ => return false,
        }
        true
    }

    /// Reads the labels of the open agent menu's host.
    fn load_sidebar_labels(&mut self) {
        if self.conn == ConnState::Demo {
            let labels = StatusLabels::Ready(self.settings.labels.clone());
            if let Some(menu) = &mut self.shell.sidebar_menu {
                menu.labels = labels;
            }
            return;
        }
        let token = self.next_sidebar_action_token();
        self.shell.sidebar_labels_read = token;
        let Some(net) = self.net.as_ref().filter(|_| self.conn == ConnState::Live) else {
            return;
        };
        let host = self.shell.sidebar_menu.as_ref().and_then(|menu| menu.target.host());
        let query = host
            .map(|host| format!("?host={}", super::url_encode_component(host)))
            .unwrap_or_default();
        net.send(NetCommand::HttpGet {
            id: format!("{SIDEBAR_ACTION_ID}labels:{token}"),
            path: format!("/api/settings/status-labels{query}"),
        });
    }

    fn on_sidebar_labels(&mut self, token: &str, result: Option<Value>, error: Option<String>) {
        if self.shell.sidebar_labels_read.to_string() != token {
            return;
        }
        if let Some(menu) = &mut self.shell.sidebar_menu {
            menu.labels = match result
                .and_then(|value| serde_json::from_value::<StatusLabelSettings>(value).ok())
            {
                Some(settings) => StatusLabels::Ready(settings.labels),
                None => {
                    StatusLabels::Failed(error.unwrap_or_else(|| "Could not load labels.".into()))
                }
            };
        }
    }

    /// Pins a status label on a running agent, or clears the one it has.
    pub fn set_sidebar_status(&mut self, target: &SidebarMenuTarget, label: Option<&StatusLabel>) {
        let SidebarMenuTarget::Session {
            session_id,
            process_id,
            ended,
            ..
        } = target
        else {
            return;
        };
        if process_id.is_empty()
            || *ended
            || !self.sidebar_target_valid(target)
            || self.sidebar_action_in_flight(SidebarRequestKind::Status, target)
            || !self.can_change()
        {
            return;
        }
        if self.conn == ConnState::Demo {
            if let Some(sess) = self.sessions.iter_mut().find(|s| &s.id == session_id) {
                sess.status_label = label.map(|label| StatusLabelEntry {
                    name: label.name.clone(),
                    color: label.color,
                });
            }
            return;
        }
        let Some(net) = self.net.clone() else { return };
        let token = self.next_sidebar_action_token();
        self.shell.sidebar_pending.insert(
            token,
            PendingSidebarAction {
                kind: SidebarRequestKind::Status,
                target: target.clone(),
                reminder: None,
            },
        );
        net.send(NetCommand::HttpPut {
            id: Self::sidebar_action_id(SidebarRequestKind::Status, token),
            path: format!(
                "/api/processes/{}/status-label",
                super::url_encode_component(process_id)
            ),
            body: Some(serde_json::json!({ "label": label.map(|label| &label.id) })),
        });
    }

    /// Open `Snooze <agent>` for a captured session row.
    pub fn open_sidebar_agent_snooze(&mut self, target: SidebarMenuTarget) -> bool {
        let SidebarMenuTarget::Session {
            process_id,
            host,
            label,
            ended,
            ..
        } = &target
        else {
            return false;
        };
        let session_label = label.clone();
        if host.is_some() || process_id.is_empty() || *ended || !self.sidebar_target_valid(&target)
        {
            return false;
        }
        if self
            .sidebar_target_session(&target)
            .is_some_and(|s| super::conversation::session_ended(&s.status) || s.is_snoozed())
        {
            return false;
        }
        self.close_project_action();
        self.shell.project_dialog_id = super::uuid::new_v4();
        self.shell.project_action = Some(ProjectAction::AgentSnooze(AgentSnoozeUi {
            target,
            session_label,
            reminder: TextEdit::new(""),
            busy: false,
            attempt: None,
            error: None,
        }));
        true
    }

    pub fn submit_sidebar_agent_snooze(&mut self) {
        let Some(ProjectAction::AgentSnooze(form)) = self.shell.project_action.as_ref() else {
            return;
        };
        if form.busy {
            return;
        }
        let target = form.target.clone();
        let reminder = form.reminder.text.trim().to_owned();
        let SidebarMenuTarget::Session {
            session_id,
            process_id,
            ..
        } = &target
        else {
            return;
        };
        let valid = self.sidebar_target_valid(&target)
            && target.host().is_none()
            && self.sidebar_target_session(&target).is_some_and(|s| {
                !s.process_id.is_empty()
                    && !super::conversation::session_ended(&s.status)
                    && !s.is_snoozed()
            });
        if !valid {
            let message = self.sidebar_target_invalid_message(&target);
            if let Some(ProjectAction::AgentSnooze(form)) = self.shell.project_action.as_mut() {
                form.busy = false;
                form.attempt = None;
                form.error = Some(message);
            }
            return;
        }
        if self.sidebar_action_in_flight(SidebarRequestKind::Snooze, &target) {
            if let Some(ProjectAction::AgentSnooze(form)) = self.shell.project_action.as_mut() {
                form.error = Some("Still waiting for the earlier snooze request.".into());
            }
            return;
        }
        let reminder = (!reminder.is_empty()).then_some(reminder);
        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else {
                if let Some(ProjectAction::AgentSnooze(form)) = self.shell.project_action.as_mut() {
                    form.error = Some("No connection to the server.".into());
                }
                return;
            };
            let token = self.next_sidebar_action_token();
            self.shell.sidebar_pending.insert(
                token,
                PendingSidebarAction {
                    kind: SidebarRequestKind::Snooze,
                    target: target.clone(),
                    reminder: reminder.clone(),
                },
            );
            if let Some(ProjectAction::AgentSnooze(form)) = self.shell.project_action.as_mut() {
                form.busy = true;
                form.attempt = Some(token);
                form.error = None;
            }
            // `SnoozeAgent { reminder?: string }` on `POST /api/processes/{id}/snooze`.
            let body = serde_json::to_value(SnoozeAgent {
                reminder: reminder.clone(),
            })
            .unwrap_or_else(|_| json!({}));
            net.send(NetCommand::HttpPost {
                id: Self::sidebar_action_id(SidebarRequestKind::Snooze, token),
                path: format!("/api/processes/{}/snooze", super::url_encode_component(process_id)),
                body: Some(body),
            });
            return;
        }
        if self.conn == ConnState::Demo {
            if let Some(sess) = self.sessions.iter_mut().find(|s| &s.id == session_id) {
                sess.snooze = Some(AgentSnooze {
                    snoozed_at: Some(project_now().to_string()),
                    reminder,
                });
            }
            self.shell.project_action = None;
            return;
        }
        if let Some(ProjectAction::AgentSnooze(form)) = self.shell.project_action.as_mut() {
            form.error = Some("No connection to the server.".into());
        }
    }

    /// Open `Set timer` for a captured session row. `POST /api/timers` is relayed for a paired
    /// host's qualified owner id, so remote agents can take timers too.
    pub fn open_sidebar_agent_timer(&mut self, target: SidebarMenuTarget) -> bool {
        let SidebarMenuTarget::Session {
            process_id,
            label,
            ended,
            ..
        } = &target
        else {
            return false;
        };
        let session_label = label.clone();
        if process_id.is_empty() || *ended || !self.sidebar_target_valid(&target) {
            return false;
        }
        if self.sidebar_target_session(&target).is_some_and(|s| {
            s.process_id.is_empty() || super::conversation::session_ended(&s.status)
        }) {
            return false;
        }
        self.close_project_action();
        self.shell.project_dialog_id = super::uuid::new_v4();
        self.shell.project_action = Some(ProjectAction::AgentTimer(Box::new(AgentTimerUi {
            target,
            session_label,
            duration: TextEdit::new(""),
            message: TextEdit::new(""),
            busy: false,
            attempt: None,
            error: None,
        })));
        true
    }

    pub fn submit_sidebar_agent_timer(&mut self) {
        let Some(ProjectAction::AgentTimer(form)) = self.shell.project_action.as_ref() else {
            return;
        };
        if form.busy {
            return;
        }
        let target = form.target.clone();
        let raw = form.duration.text.trim().to_owned();
        let message = form.message.text.trim().to_owned();
        let Some(seconds) = parse_timer_seconds(&raw).filter(|seconds| *seconds > 0.0) else {
            if let Some(ProjectAction::AgentTimer(form)) = self.shell.project_action.as_mut() {
                form.error = Some("Enter a duration like 30s, 5m, or 1h.".into());
            }
            return;
        };
        let process_id = match &target {
            SidebarMenuTarget::Session { process_id, .. } => process_id.clone(),
            _ => return,
        };
        let valid = self.sidebar_target_valid(&target)
            && !process_id.is_empty()
            && self.sidebar_target_session(&target).is_some_and(|s| {
                !s.process_id.is_empty() && !super::conversation::session_ended(&s.status)
            });
        if !valid {
            let message = self.sidebar_target_invalid_message(&target);
            if let Some(ProjectAction::AgentTimer(form)) = self.shell.project_action.as_mut() {
                form.busy = false;
                form.attempt = None;
                form.error = Some(message);
            }
            return;
        }
        if self.sidebar_action_in_flight(SidebarRequestKind::Timer, &target) {
            if let Some(ProjectAction::AgentTimer(form)) = self.shell.project_action.as_mut() {
                form.error = Some("Still waiting for the earlier timer request.".into());
            }
            return;
        }
        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else {
                if let Some(ProjectAction::AgentTimer(form)) = self.shell.project_action.as_mut() {
                    form.error = Some("No connection to the server.".into());
                }
                return;
            };
            let token = self.next_sidebar_action_token();
            self.shell.sidebar_pending.insert(
                token,
                PendingSidebarAction {
                    kind: SidebarRequestKind::Timer,
                    target: target.clone(),
                    reminder: None,
                },
            );
            if let Some(ProjectAction::AgentTimer(form)) = self.shell.project_action.as_mut() {
                form.busy = true;
                form.attempt = Some(token);
                form.error = None;
            }
            // `SetTimer { seconds, owner_process_id, label?, body? }` on `POST /api/timers`.
            let mut body = json!({ "seconds": seconds, "owner_process_id": process_id });
            if !message.is_empty() {
                body["label"] = Value::String(message.clone());
                body["body"] = Value::String(message);
            }
            net.send(NetCommand::HttpPost {
                id: Self::sidebar_action_id(SidebarRequestKind::Timer, token),
                path: "/api/timers".into(),
                body: Some(body),
            });
            return;
        }
        if self.conn == ConnState::Demo {
            self.shell.project_action = None;
            return;
        }
        if let Some(ProjectAction::AgentTimer(form)) = self.shell.project_action.as_mut() {
            form.error = Some("No connection to the server.".into());
        }
    }

    pub fn ask_close_session(&mut self, session_id: &str) {
        let Some(sess) = self.sessions.iter().find(|s| s.id == session_id) else {
            return;
        };
        let host = sess.host.clone();
        let host_id = self.host_id_for(host.as_deref());
        self.shell.confirm = Some(ConfirmDialog {
            heading: format!("Close {}?", sess.title),
            body: "This stops the agent and any subagents and processes it started.".into(),
            confirm_label: "Close agent".into(),
            action: ConfirmAction::CloseSession {
                session_id: sess.id.clone(),
                process_id: sess.process_id.clone(),
                host,
                host_id,
                label: sess.title.clone(),
            },
        });
    }

    pub fn ask_close_process(&mut self, process_id: &str) {
        let Some(proc) = self.processes.iter().find(|p| p.id == process_id) else {
            return;
        };
        let host = proc.host.clone();
        let host_id = self.host_id_for(host.as_deref());
        self.shell.confirm = Some(ConfirmDialog {
            heading: format!("Close {}?", proc.name),
            body: "This stops the process.".into(),
            confirm_label: "Close process".into(),
            action: ConfirmAction::CloseProcess {
                process_id: proc.id.clone(),
                host,
                host_id,
                label: proc.name.clone(),
            },
        });
    }

    pub fn cancel_confirm(&mut self) {
        self.shell.confirm = None;
    }

    pub fn accept_confirm(&mut self) {
        if !self.can_change() {
            return;
        }
        let Some(dialog) = self.shell.confirm.take() else {
            return;
        };
        if self.conn == ConnState::Demo {
            // Demo fixtures are never closed for real.
            return;
        }
        let mut optimistic: Option<(String, String)> = None;
        let process_id = match dialog.action {
            ConfirmAction::DeleteRecord {
                kind,
                project_id,
                id,
                revision,
            } => {
                self.delete_record(kind, &project_id, &id, revision);
                return;
            }
            ConfirmAction::CloseSession {
                session_id,
                process_id,
                host,
                host_id,
                ..
            } => {
                // Refuse stale, replaced or disconnected targets before the unsubscribe
                // or close request is sent; a same-name host replacement does not match.
                let valid = self.conn == ConnState::Live
                    && self.net.is_some()
                    && !process_id.is_empty()
                    && self.host_identity_matches(host.as_deref(), host_id.as_deref())
                    && self.sessions.iter().any(|s| {
                        s.id == session_id && s.process_id == process_id && s.host == host
                    });
                if !valid {
                    return;
                }
                // A target already closing is not sent again.
                if self
                    .shell
                    .pending_closes
                    .iter()
                    .any(|p| p.session_id == session_id && p.process_id == process_id)
                {
                    return;
                }
                if let Some(net) = &self.net {
                    net.send(NetCommand::Rpc {
                        id: format!("agent_unsub:{session_id}"),
                        tool: "patterm:agent:subscribe".into(),
                        arguments: json!({
                            "process_id": process_id,
                            "subscribed": false,
                        }),
                    });
                }
                optimistic = Some((session_id, process_id.clone()));
                process_id
            }
            ConfirmAction::CloseProcess {
                process_id,
                host,
                host_id,
                ..
            } => {
                let valid = self.conn == ConnState::Live
                    && self.net.is_some()
                    && !process_id.is_empty()
                    && self.host_identity_matches(host.as_deref(), host_id.as_deref())
                    && self.processes.iter().any(|p| p.id == process_id && p.host == host);
                if !valid {
                    return;
                }
                process_id
            }
        };
        if let Some(net) = self.net.clone()
            && !process_id.is_empty()
        {
            let token = self.next_close_token();
            net.send(NetCommand::HttpPost {
                id: format!("close_process:{token}"),
                path: format!("/api/processes/{}/close", super::url_encode_component(&process_id)),
                body: None,
            });
            if let Some((session_id, process_id)) = optimistic {
                // The close's unsubscribe above already covers this process; don't let
                // the selection fallback send it a second time.
                if self.subscribed_agent_process.as_deref() == Some(process_id.as_str()) {
                    self.subscribed_agent_process = None;
                }
                self.shell.pending_closes.push(PendingClose {
                    token: token.to_string(),
                    session_id,
                    process_id,
                    acked: false,
                    restore_selection: None,
                });
                let index = self.shell.pending_closes.len() - 1;
                self.optimistic_selection_after_close(index);
            }
        }
    }

    fn next_close_token(&mut self) -> u64 {
        self.shell.next_close_token = self.shell.next_close_token.wrapping_add(1);
        if self.shell.next_close_token == 0 {
            self.shell.next_close_token = 1;
        }
        self.shell.next_close_token
    }

    fn pending_close_target_present(&self, pending: &PendingClose) -> bool {
        self.sessions.iter().any(|s| {
            s.id == pending.session_id
                && (pending.process_id.is_empty() || s.process_id == pending.process_id)
        })
    }

    /// Sessions the sidebar, phone list and wait counts treat as already gone while
    /// their close is in flight. Derived each time from the authoritative list, so
    /// patches and stale reads never corrupt the real records.
    pub(crate) fn closing_sessions(&self) -> HashSet<String> {
        if self.shell.pending_closes.is_empty() {
            return HashSet::new();
        }
        let mut hidden = HashSet::new();
        for pending in &self.shell.pending_closes {
            for s in &self.sessions {
                if s.id == pending.session_id
                    && (pending.process_id.is_empty() || s.process_id == pending.process_id)
                {
                    hidden.insert(s.id.clone());
                }
            }
        }
        if hidden.is_empty() {
            return hidden;
        }
        loop {
            let before = hidden.len();
            for s in &self.sessions {
                if s.parent_id.as_deref().is_some_and(|parent| hidden.contains(parent)) {
                    hidden.insert(s.id.clone());
                }
            }
            if hidden.len() == before {
                break;
            }
        }
        // A stopped ancestor is listed only to hold live descendants under it. When
        // everything below it is closing, it leaves too; a recently failed agent is
        // listed on its own and stays.
        loop {
            let mut pruned = Vec::new();
            for s in &self.sessions {
                if hidden.contains(&s.id)
                    || !crate::state::conversation::session_ended(&s.status)
                    || s.status == "failed"
                {
                    continue;
                }
                let mut children = self
                    .sessions
                    .iter()
                    .filter(|c| c.parent_id.as_deref() == Some(s.id.as_str()))
                    .peekable();
                if children.peek().is_some() && children.all(|c| hidden.contains(&c.id)) {
                    pruned.push(s.id.clone());
                }
            }
            if pruned.is_empty() {
                break;
            }
            hidden.extend(pruned);
        }
        hidden
    }

    /// Drop optimistic closes the workbench has now confirmed: the target session is
    /// no longer an authoritative row (closed, removed, or replaced by a new process).
    pub(super) fn reconcile_pending_closes(&mut self) {
        if self.shell.pending_closes.is_empty() {
            return;
        }
        let sessions = &self.sessions;
        self.shell.pending_closes.retain(|p| {
            sessions.iter().any(|s| {
                s.id == p.session_id && (p.process_id.is_empty() || s.process_id == p.process_id)
            })
        });
    }

    pub(super) fn clear_pending_closes(&mut self) {
        self.shell.pending_closes.clear();
    }

    /// A success reply keeps the optimistic row hidden until the workbench lists its
    /// removal (the patch may arrive before or after the HTTP reply). Every failure is
    /// shown. A refusal puts the row, and the selection only if no newer one exists,
    /// back cleanly. An unknown outcome puts the row back and asks for the authoritative
    /// read. The write is never retried here, but the user can close it again.
    pub(super) fn on_close_reply(&mut self, token: &str, ok: bool, error: Option<String>) {
        let unknown =
            self.conn != ConnState::Live || error.as_deref().is_some_and(delivery_unknown);
        if !ok {
            self.action_failed(error, "Could not close it");
        }
        // Closing a terminal hides nothing, so it has no entry here.
        let Some(index) = self.shell.pending_closes.iter().position(|p| p.token == token) else {
            return;
        };
        if ok {
            self.shell.pending_closes[index].acked = true;
            let present = {
                let pending = &self.shell.pending_closes[index];
                self.pending_close_target_present(pending)
            };
            if !present {
                self.shell.pending_closes.remove(index);
            } else if self.conn == ConnState::Live {
                self.request_workbench_sync(false);
            }
            return;
        }
        let removed = self.shell.pending_closes.remove(index);
        if unknown {
            if self.conn == ConnState::Live {
                self.request_workbench_sync(false);
            }
        } else {
            self.restore_close_selection(removed.restore_selection);
        }
    }

    fn optimistic_selection_after_close(&mut self, index: usize) {
        let hidden = self.closing_sessions();
        let Some(original) = self.selected_session_id.clone() else {
            return;
        };
        if !hidden.contains(&original) {
            return;
        }
        let Some(project_id) =
            self.sessions.iter().find(|s| s.id == original).map(|s| s.project_id.clone())
        else {
            return;
        };
        let project_id = self.selected_project_id.clone().unwrap_or(project_id);
        let next = self
            .sessions
            .iter()
            .find(|s| {
                s.project_id == project_id && s.status == "running" && !hidden.contains(&s.id)
            })
            .or_else(|| {
                self.sessions
                    .iter()
                    .find(|s| s.project_id == project_id && !hidden.contains(&s.id))
            })
            .map(|s| s.id.clone());
        self.apply_close_selection(next.clone());
        let epoch = self.shell.selection_epoch;
        if let Some(pending) = self.shell.pending_closes.get_mut(index) {
            pending.restore_selection = Some(CloseSelection {
                original,
                auto: next,
                epoch,
            });
        }
    }

    fn apply_close_selection(&mut self, next: Option<String>) {
        let phone_home =
            self.startup.phone.get() == Some(true) && self.mobile_screen != MobileScreen::Detail;
        if self.tab == Tab::Conversation
            && !phone_home
            && let Some(id) = next.as_deref()
        {
            self.select_session(id);
        } else {
            self.switch_session(next);
            self.shell.selection_epoch = self.shell.selection_epoch.wrapping_add(1);
        }
    }

    fn restore_close_selection(&mut self, restore: Option<CloseSelection>) {
        let Some(restore) = restore else { return };
        if self.shell.selection_epoch != restore.epoch || self.selected_session_id != restore.auto {
            return;
        }
        let hidden = self.closing_sessions();
        if hidden.contains(&restore.original)
            || !self.sessions.iter().any(|s| s.id == restore.original)
        {
            return;
        }
        self.apply_close_selection(Some(restore.original));
    }

    fn notifications_live(&self) -> bool {
        self.conn == ConnState::Live && self.net.is_some()
    }

    /// (Re)connected or reset: start the list again and read the unread counts. The old
    /// rows stay until the first page replaces them.
    pub fn request_notifications(&mut self) {
        self.restart_notifications(false);
        self.refresh_notification_state();
    }

    /// `restart`: a new list for the current view. Replies for the old one are dropped.
    fn restart_notifications(&mut self, clear: bool) {
        let feed = &mut self.shell.notif;
        feed.generation = feed.generation.wrapping_add(1);
        feed.marks.clear();
        feed.cursor = None;
        feed.more = true;
        feed.loading = false;
        feed.error = None;
        feed.head_pending = false;
        feed.head_dirty = false;
        feed.unread_only = self.nav.notifications_unread_only;
        if clear {
            self.shell.notifications.clear();
        }
        self.load_more_notifications();
    }

    /// The All / Unread tabs: the chosen view outlives the tray and starts the list again.
    pub fn set_notifications_view(&mut self, unread_only: bool) {
        if self.nav.notifications_unread_only == unread_only {
            return;
        }
        self.nav.notifications_unread_only = unread_only;
        if self.notifications_live() {
            self.restart_notifications(true);
        }
    }

    fn notification_page_path(&self, cursor: Option<&str>) -> String {
        let mut path =
            format!("/api/notifications?include_resolved=true&limit={NOTIFICATION_PAGE}");
        if self.shell.notif.unread_only {
            path.push_str("&unread_only=true");
        }
        if let Some(cursor) = cursor {
            path.push_str("&cursor=");
            path.push_str(&super::url_encode_component(cursor));
        }
        path
    }

    /// `loadMore`: the next older page, one at a time, while any remain.
    pub fn load_more_notifications(&mut self) {
        if self.shell.notif.loading || !self.shell.notif.more {
            return;
        }
        if !self.notifications_live() {
            // Offline the list is what it is; demo fixtures have no older pages.
            self.shell.notif.more = false;
            return;
        }
        let path = self.notification_page_path(self.shell.notif.cursor.as_deref());
        self.shell.notif.loading = true;
        self.shell.notif.error = None;
        if let Some(net) = &self.net {
            net.send(NetCommand::HttpGet {
                id: format!("notifications:more:{}", self.shell.notif.generation),
                path,
            });
        }
    }

    /// The list's end came within reach of its viewport (or left it).
    pub fn notifications_near_end(&mut self, near: bool) -> bool {
        let changed = self.shell.notif.near_end != near;
        self.shell.notif.near_end = near;
        if near && self.shell.notification_tray_open {
            self.load_more_notifications();
            return true;
        }
        changed
    }

    /// `refreshHead`: the newest page, one in flight, a second request coalesced after it.
    fn refresh_notification_head(&mut self) {
        if !self.notifications_live() {
            return;
        }
        if self.shell.notif.head_pending {
            self.shell.notif.head_dirty = true;
            return;
        }
        self.shell.notif.head_pending = true;
        let path = self.notification_page_path(None);
        if let Some(net) = &self.net {
            net.send(NetCommand::HttpGet {
                id: format!("notifications:head:{}", self.shell.notif.generation),
                path,
            });
        }
    }

    /// `GET /api/notifications/state`: one read in flight; changes meanwhile read again
    /// after it, discarding the reply they made stale.
    fn refresh_notification_state(&mut self) {
        if !self.notifications_live() {
            return;
        }
        if self.shell.notif.state_pending {
            self.shell.notif.state_dirty = true;
            return;
        }
        let feed = &mut self.shell.notif;
        feed.state_fetch = feed.state_fetch.wrapping_add(1);
        feed.state_pending = true;
        let id = format!("notifications:state:{}", feed.state_fetch);
        if let Some(net) = &self.net {
            net.send(NetCommand::HttpGet {
                id,
                path: "/api/notifications/state".into(),
            });
        }
    }

    /// A read was written locally: a counts reply already in flight predates it.
    fn notification_counts_stale(&mut self) {
        if self.shell.notif.state_pending {
            self.shell.notif.state_dirty = true;
        }
    }

    /// Optimistically read one notification. A record that is already read or handled is
    /// not written again. The write is never retried: a failure shows it unread again and
    /// the server's counts settle the truth.
    pub fn read_notification(&mut self, id: &str) {
        let Some(item) = self.shell.notifications.iter_mut().find(|n| n.id == id) else {
            return;
        };
        if !item.unread() {
            return;
        }
        item.read = true;
        let item = item.clone();
        self.shell.count_read(&item);
        if !self.notifications_live() {
            return;
        }
        self.notification_counts_stale();
        self.shell.notif.read_locally.insert(id.to_owned());
        if let Some(net) = &self.net {
            net.send(NetCommand::HttpPost {
                id: format!("notification_read:{}:{id}", self.shell.notif.epoch),
                path: "/api/notifications/read".into(),
                body: Some(json!({ "ids": [id] })),
            });
        }
    }

    /// Optimistically read everything unread, the pages not loaded yet included. A second
    /// press while the previous write is unanswered is coalesced, and nothing is sent when
    /// nothing is unread.
    pub fn mark_all_notifications_read(&mut self) {
        if !self.shell.any_unread() || self.shell.notif.read_all.is_some() {
            return;
        }
        let ids: Vec<String> = self
            .shell
            .notifications
            .iter()
            .filter(|n| n.unread())
            .map(|n| n.id.clone())
            .collect();
        for item in &mut self.shell.notifications {
            if item.unread() {
                item.read = true;
            }
        }
        // `{ all: true }` reads every record, snoozed projects' and unloaded pages' too.
        if let Some(rows) = &mut self.shell.notif.unread {
            rows.clear();
        }
        if !self.notifications_live() {
            return;
        }
        self.notification_counts_stale();
        self.shell.notif.read_locally.extend(ids.iter().cloned());
        self.shell.notif.read_all = Some(ids);
        if let Some(net) = &self.net {
            net.send(NetCommand::HttpPost {
                id: format!("notification_read_all:{}", self.shell.notif.epoch),
                path: "/api/notifications/read".into(),
                body: Some(json!({ "all": true })),
            });
        }
    }

    /// Delivery is unknown once the socket drops: drop unconfirmed reads so the next page
    /// is authoritative, release any unanswered mark-all, and send presence again on the
    /// next socket. Nothing is replayed.
    pub fn notifications_on_disconnect(&mut self) {
        let feed = &mut self.shell.notif;
        feed.generation = feed.generation.wrapping_add(1);
        feed.epoch = feed.epoch.wrapping_add(1);
        feed.state_fetch = feed.state_fetch.wrapping_add(1);
        feed.loading = false;
        feed.head_pending = false;
        feed.head_dirty = false;
        feed.state_pending = false;
        feed.state_dirty = false;
        feed.read_locally.clear();
        feed.read_all = None;
        // Presence belongs to the socket: the next one hears it afresh.
        feed.presence = None;
        feed.blur_at = None;
        feed.viewed = None;
        feed.in_view = None;
        // A report fetch dies with the socket: say so rather than leave the page waiting.
        if feed.report.take().is_some() && self.routines.awaiting_run.is_some() {
            self.routine_report_failed();
            self.routines.error = Some("The report could not be loaded.".into());
        }
        self.settings_notifications_desktop_clear();
    }

    /// A tray row: read it, close the tray and open its page (`open` in
    /// `NotificationHistory.vue`).
    pub fn open_notification(&mut self, id: &str) {
        let Some(item) = self.shell.notifications.iter().find(|n| n.id == id).cloned() else {
            return;
        };
        self.read_notification(id);
        self.shell.notification_tray_open = false;
        match notification_target(&item.url) {
            Some(target) => self.open_notification_page(target),
            // An unknown page opens its agent when it names one, and nothing else.
            None => self.open_notification_target(item.process_id.as_deref()),
        }
    }

    /// A clicked desktop notification: read it and open its page. The click can come before
    /// the list has loaded, as when it started the app.
    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    pub(crate) fn open_desktop_notification(&mut self, id: &str, url: &str) {
        let listed = self.shell.notifications.iter().any(|n| n.id == id);
        self.shell.pending_read = (!listed || !self.notifications_live()).then(|| id.to_owned());
        self.read_notification(id);
        self.open_link(url);
    }

    /// Open the agent a process belongs to, when this client lists it.
    pub fn open_notification_target(&mut self, process_id: Option<&str>) {
        let Some(process_id) = process_id else {
            return;
        };
        if let Some(session_id) = self.session_for_process(process_id) {
            self.shell.notification_tray_open = false;
            self.shell.mobile_section = MobileSection::Threads;
            self.select_session(&session_id);
        }
    }

    /// Open the conversation behind a feed post.
    pub fn open_feed_session(&mut self, session_id: &str) {
        self.shell.mobile_section = MobileSection::Threads;
        self.select_session(session_id);
    }

    fn open_notification_project(&mut self, project_id: &str) {
        if !self.projects.iter().any(|p| p.id == project_id) {
            return;
        }
        self.shell.mobile_section = MobileSection::Threads;
        self.select_project(project_id);
        if self.tab.is_standalone() {
            self.open_tab(Tab::Conversation);
        }
        if self.startup.phone.get() == Some(true) {
            self.open_mobile_home();
        }
    }

    /// A routine run the client has loaded, from any list or an automation's `last_run`.
    fn notification_run(
        &self,
        matches: impl Fn(&AutomationRunRecord) -> bool,
    ) -> Option<AutomationRunRecord> {
        self.routines
            .runs
            .values()
            .flatten()
            .chain(self.routines.routines.iter().filter_map(|r| r.record.last_run.as_ref()))
            .find(|r| matches(r))
            .cloned()
    }

    /// Opens Automations on a run the client has not loaded, fetched by id from its host
    /// (`getAutomationRun` in `RoutinesPage.vue`). Nothing is selected until it arrives, and
    /// a failure says so: another report never stands in for it.
    fn fetch_notification_report(&mut self, report: String, host: Option<&str>) {
        self.await_routine_report(&report);
        let Some(net) = self.net.clone().filter(|_| self.conn == ConnState::Live) else {
            self.routine_report_failed();
            self.routines.error = Some("The report could not be loaded.".into());
            return;
        };
        let feed = &mut self.shell.notif;
        feed.report_fetch = feed.report_fetch.wrapping_add(1);
        feed.report = Some((feed.report_fetch, report.clone()));
        net.send(NetCommand::HttpGet {
            id: format!("notifications:report:{}", feed.report_fetch),
            path: notification_report_path(&report, host),
        });
    }

    /// Opens a link from the address bar, a push notification or an installed app's shortcut.
    /// It waits for the workspace, and for the bots when it may name one.
    pub fn open_link(&mut self, url: &str) {
        self.shell.pending_link = None;
        let Some(target) = notification_target(url) else {
            return;
        };
        let bots = match &target {
            NotificationTarget::Bot(_) => true,
            NotificationTarget::Agent { session, .. } => !self.can_open_session(session),
            _ => false,
        };
        if !self.location_ready || (bots && !self.bots.loaded) {
            self.shell.pending_link = Some(url.to_owned());
            self.ensure_bots_loaded();
            return;
        }
        self.open_notification_page(target);
    }

    /// Opens a link that was waiting for what has now loaded.
    pub(super) fn open_pending_link(&mut self) {
        if let Some(url) = self.shell.pending_link.take() {
            self.open_link(&url);
        }
    }

    /// The routes `notification_url` makes, opened the way Rune shows them.
    pub fn open_notification_page(&mut self, target: NotificationTarget) {
        self.leave_phone_bots();
        match target {
            NotificationTarget::Agent { project, session } => {
                if self.can_open_session(&session) {
                    self.shell.mobile_section = MobileSection::Threads;
                    self.select_session(&session);
                } else if let Some(bot) = self
                    .bots
                    .bots
                    .iter()
                    .find(|b| b.session_id.as_deref() == Some(session.as_str()))
                    .map(|b| b.id.clone())
                {
                    self.open_bot(&bot);
                } else {
                    self.open_notification_project(&project);
                }
            }
            NotificationTarget::Process { project, process } => {
                if let Some(session) = self.session_for_process(&process) {
                    self.shell.mobile_section = MobileSection::Threads;
                    self.select_session(&session);
                } else if let Some((owner, pty)) = self
                    .processes
                    .iter()
                    .find(|p| p.id == process || p.pty_process_id == process)
                    .map(|p| (p.project_id.clone(), p.pty_process_id.clone()))
                {
                    if self.selected_project_id.as_deref() != Some(owner.as_str()) {
                        self.select_project(&owner);
                    }
                    self.shell.mobile_section = MobileSection::Terminals;
                    self.select_pty(&pty);
                } else {
                    self.open_notification_project(&project);
                }
            }
            NotificationTarget::Project(project) => self.open_notification_project(&project),
            NotificationTarget::NewConversation(project) => {
                if self.projects.iter().any(|p| p.id == project) {
                    self.select_project(&project);
                    self.open_new_conversation();
                }
            }
            NotificationTarget::Page {
                project,
                page,
                record,
                message,
            } => {
                if self.projects.iter().any(|p| p.id == project) {
                    self.select_project(&project);
                    self.context.page = page;
                    self.open_mobile_tab(Tab::ProjectPages);
                    if let Some(id) = record {
                        self.open_project_record(&id, message.as_deref());
                    }
                }
            }
            NotificationTarget::Usage => self.open_mobile_tab(Tab::Usage),
            NotificationTarget::Sandboxes => self.open_mobile_tab(Tab::Sandboxes),
            NotificationTarget::Feed => self.open_mobile_tab(Tab::Feed),
            // The desktop has no projects page: the tray just closes.
            NotificationTarget::Projects => {
                if self.startup.phone.get() == Some(true) {
                    self.open_mobile_section(MobileSection::Projects);
                }
            }
            NotificationTarget::Bot(bot) => {
                if self.bots.bots.iter().any(|b| b.id == bot) {
                    self.open_bot(&bot);
                } else {
                    self.open_mobile_section(MobileSection::Bots);
                }
            }
            NotificationTarget::Settings(tab) => {
                let section = tab
                    .as_deref()
                    .and_then(|slug| SettingsSection::ALL.into_iter().find(|s| s.slug() == slug))
                    .unwrap_or(SettingsSection::LookAndFeel);
                self.enter_mobile_detail();
                self.open_settings(section);
            }
            NotificationTarget::Routines {
                host,
                report,
                run,
                automation,
            } => {
                self.enter_mobile_detail();
                self.open_tab(Tab::Routines);
                self.shell.notif.report = None;
                // A paired host's link opens that host's automations (`?host=`).
                self.select_routines_host(host.clone());
                if let Some(report) = report {
                    match self.notification_run(|r| r.id == report).filter(|_| host.is_none()) {
                        Some(run) => self.open_routine_report(run),
                        None => self.fetch_notification_report(report, host.as_deref()),
                    }
                } else if let Some(run) = run {
                    match self.notification_run(|r| r.process_id.as_deref() == Some(run.as_str())) {
                        Some(run) => self.open_routine_report(run),
                        None => self.await_routine_process(&run),
                    }
                } else if let Some(automation) = automation {
                    self.open_linked_routine(&automation);
                } else {
                    self.open_routines_list();
                }
            }
        }
        self.shell.notification_tray_open = false;
    }

    /// What the window shows that a notification can be about: an agent's conversation,
    /// a process's terminal, or a bot's chat. A phone's thread list shows none.
    fn viewed_target(&self) -> Option<ViewedTarget> {
        if self.startup.phone.get() == Some(true) && self.mobile_screen != MobileScreen::Detail {
            return None;
        }
        match self.tab {
            Tab::Conversation => self.selected_session_id.clone().map(ViewedTarget::Session),
            Tab::Terminal => {
                let pty = self.selected_pty_id.as_deref()?;
                self.processes
                    .iter()
                    .find(|p| p.pty_process_id == pty)
                    .map(|p| ViewedTarget::Process(p.id.clone()))
            }
            Tab::Bots => {
                let bot = self.bots.selected_bot_id.as_deref()?;
                self.bots
                    .bots
                    .iter()
                    .find(|b| b.id == bot)
                    .and_then(|b| b.process_id.clone())
                    .map(ViewedTarget::Process)
            }
            _ => None,
        }
    }

    /// The page in view, in the client's route shape, for presence.
    fn presence_route(&self) -> String {
        let project = self.selected_project_id.as_deref().unwrap_or_default();
        let enc = super::url_encode_component;
        match self.viewed_target() {
            Some(ViewedTarget::Session(id)) => {
                format!("/projects/{}/agents/{}", enc(project), enc(&id))
            }
            Some(ViewedTarget::Process(id)) => {
                format!("/projects/{}/processes/{}", enc(project), enc(&id))
            }
            None => "/".to_owned(),
        }
    }

    /// `App::on_focus`: the native window gained or lost the keyboard focus. Reads of the
    /// page in view stop at once on a loss; presence follows in `poll`.
    pub fn notifications_on_focus(&mut self, focused: bool, tx: &mut rune::Tx) {
        self.shell.notif.window_focus = Some(focused);
        if focused {
            self.shell.notif.blur_at = None;
        } else {
            self.shell.notif.in_view = None;
        }
        tx.request_poll();
    }

    /// Each frame's notification upkeep, called from `poll`.
    pub fn notifications_poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        let changed = self.settings_notifications_poll_push();
        #[cfg(target_arch = "wasm32")]
        crate::history::show_unread(self.shell.unread_total());
        #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
        super::settings::notifications::desktop::show_unread(self.shell.unread_total());
        let visible = tx.window_visible();
        if let Some(delay) = self.notifications_attention(now, visible) {
            tx.wake_after(std::time::Duration::from_secs_f64(delay.max(0.05)));
        }
        let focused = visible && self.shell.notif.window_focus.unwrap_or_else(window_focused);
        self.settings_notifications_desktop_poll(now, focused, tx);
        changed
    }

    /// Presence on change and every 30 s while focused (`reportPresence`), and the focused
    /// page's notifications read (`markViewedRead`). Hidden or unfocused, nothing is read
    /// and no heartbeat is sent; a focus loss that ends within `BLUR_SETTLE_S` sends no
    /// presence and reads nothing again on return. Sends nothing until the socket is live.
    /// Returns when to look again.
    fn notifications_attention(&mut self, now: f64, visible: bool) -> Option<f64> {
        if !self.notifications_live() {
            return None;
        }
        let focused = visible && self.shell.notif.window_focus.unwrap_or_else(window_focused);
        let mut wake = None;
        // A loss while visible, after reporting focus, waits to see if it lasts.
        let settling = if focused {
            self.shell.notif.blur_at = None;
            false
        } else {
            let at = *self.shell.notif.blur_at.get_or_insert(now);
            let settling = visible
                && self.shell.notif.presence == Some((true, true))
                && now - at < BLUR_SETTLE_S;
            if settling {
                wake = Some(at + BLUR_SETTLE_S - now);
            }
            settling
        };
        let presence = (visible, focused || settling);
        let due = focused && now - self.shell.notif.presence_at >= PRESENCE_HEARTBEAT_S;
        if self.shell.notif.presence != Some(presence) || due {
            self.shell.notif.presence = Some(presence);
            self.shell.notif.presence_at = now;
            let route = self.presence_route();
            if let Some(net) = &self.net {
                net.send(NetCommand::Rpc {
                    id: "notifications:presence".into(),
                    tool: "patterm:presence:update".into(),
                    arguments: json!({ "visible": presence.0, "focused": presence.1, "route": route }),
                });
            }
        }
        if !focused {
            self.shell.notif.in_view = None;
            // A settled loss forgets the page, so coming back reads it again; a transient
            // one keeps it, so nothing is read twice.
            if !settling {
                self.shell.notif.viewed = None;
            }
            return wake;
        }
        let wake = Some(PRESENCE_HEARTBEAT_S);
        let viewed = self.viewed_target();
        self.shell.notif.in_view = viewed.clone();
        if viewed == self.shell.notif.viewed {
            return wake;
        }
        self.shell.notif.viewed = viewed.clone();
        let Some(viewed) = viewed else { return wake };
        let (body, key) = match &viewed {
            ViewedTarget::Session(id) => (json!({ "session_id": id }), id),
            ViewedTarget::Process(id) => (json!({ "process_id": id }), id),
        };
        let unread = self.shell.notifications.iter().any(|n| {
            n.unread()
                && match &viewed {
                    ViewedTarget::Session(id) => n.session_id.as_deref() == Some(id.as_str()),
                    ViewedTarget::Process(id) => n.process_id.as_deref() == Some(id.as_str()),
                }
        });
        let counted = match &viewed {
            ViewedTarget::Process(id) => self.shell.unread_for(id) > 0,
            ViewedTarget::Session(id) => self
                .sessions
                .iter()
                .find(|s| &s.id == id)
                .is_some_and(|s| self.shell.unread_for(&s.process_id) > 0),
        };
        // Nothing unread there: no write.
        if !unread && !counted {
            return wake;
        }
        self.shell.notif.viewed_reads += 1;
        let id = format!("notifications:viewed:{key}");
        if let Some(net) = &self.net {
            net.send(NetCommand::HttpPost {
                id,
                path: "/api/notifications/read".into(),
                body: Some(body),
            });
        }
        wake
    }

    /// Whether a raised notification is about what the focused window shows (`inView`).
    fn notification_in_view(&self, record: &NotificationRecord) -> bool {
        match &self.shell.notif.in_view {
            Some(ViewedTarget::Session(id)) => {
                record.session_id.as_deref() == Some(id.as_str())
                    || self.sessions.iter().find(|s| &s.id == id).is_some_and(|s| {
                        record.process_id.as_deref() == Some(s.process_id.as_str())
                    })
            }
            Some(ViewedTarget::Process(id)) => record.process_id.as_deref() == Some(id.as_str()),
            None => false,
        }
    }

    pub fn next_waiting_session(&self) -> Option<&SessionEntry> {
        let current = self.selected_session_id.as_deref().map(|id| self.family_root_id(id));
        self.sidebar_scope().into_iter().find(|sess| {
            sess.activity.awaits_input()
                && !super::conversation::session_ended(&sess.status)
                && current.as_ref().is_none_or(|id| self.family_root_id(&sess.id) != *id)
        })
    }

    pub fn jump_to_next_waiting(&mut self) -> bool {
        let Some(session_id) = self.next_waiting_session().map(|s| s.id.clone()) else {
            return false;
        };
        self.shell.mobile_section = MobileSection::Threads;
        self.select_session(&session_id);
        true
    }

    /// Before another page opens: a phone shows only the chat in its Bots section, and leaving
    /// that ends a voice call.
    pub(super) fn leave_phone_bots(&mut self) {
        if self.startup.phone.get() == Some(true)
            && self.shell.mobile_section == MobileSection::Bots
        {
            self.end_bot_voice();
            self.shell.mobile_section = MobileSection::Threads;
        }
    }

    /// The mobile bottom navigation. Re-tapping Bots opens the picker;
    /// tapping it from elsewhere opens the last bot directly.
    pub fn open_mobile_section(&mut self, section: MobileSection) {
        if section != MobileSection::Bots {
            self.end_bot_voice();
        }
        self.drawer_open = false;
        self.project_menu_open = false;
        match section {
            MobileSection::Threads => {
                self.shell.mobile_section = section;
                self.open_mobile_home();
            }
            MobileSection::Bots => {
                let already = self.shell.mobile_section == section;
                self.shell.mobile_section = section;
                if self.tab != Tab::Bots {
                    self.invalidate_attachment_picker();
                }
                self.tab = Tab::Bots;
                // Stop controlling the thread the Bots tab now hides.
                if self.passive_library() && self.subscribed_agent_process.is_some() {
                    self.release_visible_agent();
                }
                self.ensure_bots_loaded();
                if already || (self.bots.selected().is_none() && self.shell.active_bot().is_none())
                {
                    self.shell.bot_picker_open = true;
                } else {
                    self.bots.picker_open = false;
                    self.enter_mobile_detail();
                }
            }
            MobileSection::Projects => {
                self.shell.mobile_section = section;
                self.show_mobile_library();
            }
            MobileSection::Terminals => {
                self.shell.mobile_section = section;
                if let Some(pty_id) = self.selected_pty_id.clone() {
                    self.select_pty(&pty_id);
                } else {
                    if self.tab != Tab::Terminal {
                        self.invalidate_attachment_picker();
                    }
                    self.tab = Tab::Terminal;
                    self.show_mobile_library();
                }
            }
            MobileSection::Diff => {
                self.shell.mobile_section = section;
                self.open_tab(Tab::Diff);
                self.enter_mobile_detail();
            }
            MobileSection::Context => {
                self.shell.mobile_section = section;
                self.show_mobile_library();
            }
        }
    }

    /// The desktop sidebar's mode. Threads and Projects follow All agents, which the palette
    /// can also toggle, so the two stay in step as `sidebarMode.ts` keeps them.
    pub fn sidebar_mode(&self) -> SidebarMode {
        match self.shell.sidebar_mode {
            SidebarMode::Bots => SidebarMode::Bots,
            _ if self.nav.sidebar.all_agents => SidebarMode::Threads,
            _ => SidebarMode::Projects,
        }
    }

    /// Choose a rail mode: it switches the sidebar panel and shows the sidebar if folded.
    pub fn choose_sidebar_mode(&mut self, mode: SidebarMode) {
        self.shell.sidebar_mode = mode;
        self.shell.sidebar_collapsed = false;
        match mode {
            SidebarMode::Threads => self.nav.sidebar.all_agents = true,
            SidebarMode::Projects => self.nav.sidebar.all_agents = false,
            SidebarMode::Bots => self.ensure_bots_loaded(),
        }
    }

    pub fn toggle_sidebar_collapsed(&mut self) {
        self.shell.sidebar_collapsed = !self.shell.sidebar_collapsed;
    }

    /// Families waiting on the user across shown projects (the Threads rail badge).
    pub fn threads_waiting_count(&self) -> usize {
        let scope = self.threads_scope();
        Self::family_roots(&scope)
            .into_iter()
            .filter(|root| !root.is_snoozed() && Self::family_waiting(&scope, root))
            .count()
    }

    /// Project-overview waiting families for the phone Threads tab badge:
    /// real input, error or stopped, never a ready-to-close agent alone.
    pub fn phone_waiting_count(&self) -> usize {
        let hidden = self.closing_sessions();
        let mut waiting = 0;
        for project in &self.projects {
            if self.project_snoozed(&project.id) {
                continue;
            }
            let scope: Vec<&SessionEntry> = self
                .sessions
                .iter()
                .filter(|sess| sess.project_id == project.id && !hidden.contains(&sess.id))
                .collect();
            for root in Self::family_roots(&scope) {
                let mut stack = vec![root.id.as_str()];
                let mut family_waiting = session_attention(root);
                while let Some(id) = stack.pop() {
                    for member in scope.iter().filter(|sess| sess.parent_id.as_deref() == Some(id))
                    {
                        family_waiting |= session_attention(member);
                        stack.push(&member.id);
                    }
                }
                if family_waiting {
                    waiting += 1;
                }
            }
        }
        waiting
    }

    /// The Bots rail dot: `Some(true)` amber when a bot waits on the user, `Some(false)` for an
    /// unread reply, `None` when quiet.
    pub fn bots_attention(&self) -> Option<bool> {
        let enabled = || self.bots.bots.iter().filter(|b| b.enabled);
        if enabled().any(|b| b.activity.awaits_input()) {
            return Some(true);
        }
        enabled()
            .any(|b| b.process_id.as_deref().is_some_and(|pid| self.shell.unread_for(pid) > 0))
            .then_some(false)
    }

    /// The project's processes the drawer and the sidebar footer count.
    pub fn project_processes(&self) -> Vec<&super::types::ProcessEntry> {
        let pid = self.selected_project_id.as_deref();
        self.processes
            .iter()
            .filter(|p| pid.is_none_or(|id| p.project_id == id) && !p.pty_process_id.is_empty())
            .collect()
    }

    /// Show or hide the bottom terminal drawer; opening it subscribes its terminal.
    pub fn toggle_terminal_drawer(&mut self) {
        self.shell.terminal_drawer_open = !self.shell.terminal_drawer_open;
        if self.shell.terminal_drawer_open {
            if self
                .selected_pty_id
                .as_deref()
                .is_none_or(|id| !self.project_processes().iter().any(|p| p.pty_process_id == id))
                && let Some(first) =
                    self.project_processes().first().map(|p| p.pty_process_id.clone())
            {
                self.bind_drawer_pty(&first);
                return;
            }
            self.ensure_terminal_subscribed();
        }
    }

    /// Switch the drawer's terminal without leaving the current page, or point at the tile
    /// that shows it.
    pub fn select_drawer_pty(&mut self, pty_id: &str) {
        let pin = PinKind::Terminal(pty_id.to_owned());
        if self.pin_shown(&pin) {
            self.locate_pin(&pin);
            return;
        }
        self.shell.terminal_drawer_open = true;
        self.bind_drawer_pty(pty_id);
    }

    /// The drawer's `+`: open a shell in the active project (`spawnDrawerShell`).
    pub fn spawn_drawer_terminal(&mut self) {
        if !self.can_change() || self.active_project().is_none() {
            return;
        }
        self.shell.terminal_drawer_open = true;
        if let Some(pty) = self.spawn_terminal("spawn_terminal") {
            self.bind_drawer_pty(&pty);
        }
    }

    /// Opens a shell in the active project. A live server answers the request later; a demo
    /// has its PTY at once.
    pub(super) fn spawn_terminal(&mut self, request: &str) -> Option<String> {
        if !self.can_change() {
            return None;
        }
        let project_id = self.active_project().map(|p| p.id.clone())?;
        if self.conn == ConnState::Live {
            if let Some(net) = &self.net {
                net.send(NetCommand::HttpPost {
                    id: request.into(),
                    path: "/api/processes".into(),
                    body: Some(json!({ "project_id": project_id })),
                });
            }
            return None;
        }
        // Demo mode never touches the network: append a local shell.
        let short = super::uuid::new_v4();
        let short = &short[..8];
        let pty = format!("pty_{short}");
        self.processes.push(super::types::ProcessEntry {
            id: format!("proc_{short}"),
            owner_process_id: None,
            project_id,
            name: "zsh".into(),
            command: String::new(),
            status: "running".into(),
            activity: "idle".into(),
            pty_process_id: pty.clone(),
            worktree_id: None,
            host: None,
        });
        Some(pty)
    }

    /// Pop the drawer's terminal out to the full Terminal page.
    pub fn pop_out_drawer_terminal(&mut self) {
        self.shell.terminal_drawer_open = false;
        match self.selected_pty_id.clone() {
            Some(pty) => self.select_pty(&pty),
            None => self.open_tab(Tab::Terminal),
        }
    }

    /// Leave a standalone page (Settings, Usage, Routines) for the workbench tab it opened
    /// from. Returns false when no standalone page is open.
    pub fn leave_standalone_page(&mut self) -> bool {
        if !self.tab.is_standalone() {
            return false;
        }
        let back = self.shell.last_workbench_tab;
        if back == Tab::Bots {
            self.shell.mobile_section = MobileSection::Bots;
        }
        self.open_tab(if back.is_standalone() {
            Tab::Conversation
        } else {
            back
        });
        true
    }

    /// Open a bot's slot from the picker, remembering it as the last bot.
    pub fn open_bot(&mut self, id: &str) {
        self.shell.select_bot(id);
        self.select_bot(id);
        self.bots.picker_open = false;
        self.shell.bot_picker_open = false;
        self.shell.mobile_section = MobileSection::Bots;
        self.tab = Tab::Bots;
        if self.passive_library() && self.subscribed_agent_process.is_some() {
            self.release_visible_agent();
        }
        self.enter_mobile_detail();
    }

    /// Handle replies owned by the shell. Returns true when consumed.
    pub fn apply_shell_rpc(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) -> bool {
        let (id, tag) = id.split_once(':').unwrap_or((id, ""));
        if id.starts_with("project_")
            && id != "project_wake"
            && (self.shell.project_action.is_none() || self.shell.project_dialog_id != tag)
        {
            // A dismissed mutation can still have committed on the server.
            if ok && !matches!(id, "project_logo_candidates" | "project_raster") {
                self.request_workbench_sync(false);
            }
            return true;
        }
        match id {
            "notifications" => {
                self.on_notifications_reply(tag, ok, result.as_ref());
                true
            }
            "notification_read" => {
                // The optimistic mark did not commit (or delivery is unknown): show it
                // unread again. Either way the server's counts settle the truth.
                let Some((epoch, tag)) = tag.split_once(':') else {
                    return true;
                };
                if epoch.parse().ok() != Some(self.shell.notif.epoch) {
                    return true;
                }
                if !ok
                    && self.shell.notif.read_locally.remove(tag)
                    && let Some(item) = self.shell.notifications.iter_mut().find(|n| n.id == tag)
                {
                    item.read = false;
                }
                self.refresh_notification_state();
                true
            }
            "notification_read_all" => {
                if tag.parse().ok() != Some(self.shell.notif.epoch) {
                    return true;
                }
                if let Some(ids) = self.shell.notif.read_all.take()
                    && !ok
                {
                    // Revert only what this write marked; other reads stand.
                    for id in ids {
                        if !self.shell.notif.read_locally.remove(&id) {
                            continue;
                        }
                        if let Some(item) = self.shell.notifications.iter_mut().find(|n| n.id == id)
                        {
                            item.read = false;
                        }
                    }
                }
                self.refresh_notification_state();
                true
            }
            "launch_agent" => {
                self.shell.launch_pending = false;
                if ok {
                    self.close_new_agent();
                    self.request_workbench_sync(false);
                } else {
                    self.shell.launch_error = Some(error.unwrap_or_else(|| "Launch failed".into()));
                }
                true
            }
            "create_project" => {
                self.shell.project_pending = false;
                let target = self.shell.pending_project_create.take();
                if ok {
                    if let Some(val) = result
                        && let Some(project) = val
                            .get("project")
                            .cloned()
                            .and_then(|v| serde_json::from_value::<Project>(v).ok())
                    {
                        let host = project
                            .host
                            .clone()
                            .or_else(|| target.as_ref().and_then(|t| t.host.clone()));
                        let host_id = target
                            .as_ref()
                            .filter(|t| t.host.is_some() && t.host == host)
                            .and_then(|t| t.host_id.clone())
                            .or_else(|| {
                                host.as_deref().and_then(|name| self.project_peer_host_id(name))
                            });
                        if !self.projects.iter().any(|p| p.id == project.id) {
                            self.projects.push(ProjectEntry {
                                id: project.id.clone(),
                                name: project.name.clone(),
                                path: project.path.clone(),
                                kind: project.kind,
                                host,
                                host_id,
                                remotes: Vec::new(),
                                logo: project.logo.clone(),
                            });
                        }
                        self.select_project(&project.id);
                    }
                    self.shell.mobile_section = MobileSection::Threads;
                    self.close_new_project();
                    self.request_workbench_sync(false);
                } else {
                    self.shell.project_error =
                        Some(error.unwrap_or_else(|| "Could not create project".into()));
                }
                true
            }
            "project_rename" => {
                if ok {
                    if let Some(project) = result
                        .as_ref()
                        .cloned()
                        .and_then(|v| serde_json::from_value::<Project>(v).ok())
                    {
                        // A newer workbench push may already have superseded the PUT.
                        // Never copy the acknowledgement over a versioned projection.
                        self.shell.pending_project_rename = None;
                        if self.held_workbench.is_none() {
                            self.apply_project_update(&project);
                        }
                        self.shell.project_action = None;
                        self.request_workbench_sync(false);
                    } else {
                        // The write reported success but not the record it wrote: fall back
                        // to the previous name and let one full read settle the truth.
                        self.rollback_project_rename(tag);
                        self.project_action_error(
                            "Rename saved, but the project changed unexpectedly".into(),
                        );
                        self.request_workbench_sync(true);
                    }
                } else {
                    self.rollback_project_rename(tag);
                    self.project_action_error(
                        error.unwrap_or_else(|| "Could not rename the project".into()),
                    );
                    if self.conn == ConnState::Live {
                        self.request_workbench_sync(false);
                    }
                }
                true
            }
            "project_logo_candidates" => {
                let parsed = result.as_ref().and_then(parse_logo_candidates);
                if let Some(ProjectAction::Logo(form)) = self.shell.project_action.as_mut() {
                    form.loading = false;
                    match parsed {
                        Some(candidates) if ok => form.candidates = candidates,
                        Some(_) => {}
                        None if ok => {
                            form.error = Some("Could not read the project's logo files".into())
                        }
                        None => {}
                    }
                    if !ok {
                        form.error =
                            Some(error.unwrap_or_else(|| "Could not look for logo files".into()));
                    }
                }
                true
            }
            "project_raster" => {
                if let Some(ProjectAction::Logo(form)) = self.shell.project_action.as_mut() {
                    form.busy = false;
                    if let Some(Value::String(data)) = result.filter(|_| ok) {
                        self.submit_project_logo(Some(data));
                    } else {
                        form.error = Some("That image could not be read.".into());
                    }
                }
                true
            }
            "project_logo" => {
                if ok {
                    if let Some(project) = result
                        .as_ref()
                        .cloned()
                        .and_then(|v| serde_json::from_value::<Project>(v).ok())
                    {
                        // A held workbench snapshot is authoritative; wait for its refresh
                        // rather than overwriting it with the acknowledgement.
                        if self.held_workbench.is_none() {
                            self.apply_project_update(&project);
                        }
                        self.shell.project_action = None;
                        self.request_workbench_sync(false);
                    } else {
                        self.project_action_error(
                            "Logo saved, but the project changed unexpectedly".into(),
                        );
                    }
                } else {
                    self.project_action_error(
                        error.unwrap_or_else(|| "Could not save the project logo".into()),
                    );
                }
                true
            }
            "project_snooze" => {
                if ok {
                    let until = result
                        .as_ref()
                        .cloned()
                        .and_then(|v| serde_json::from_value::<ProjectSnoozed>(v).ok())
                        .map(|s| s.snoozed_until);
                    if let Some(until) = until {
                        if self.held_workbench.is_none()
                            && let Some(id) = self
                                .shell
                                .project_action
                                .as_ref()
                                .map(|a| a.project_id().to_owned())
                        {
                            self.shell.project_snoozes.insert(id, until);
                        }
                        self.shell.project_action = None;
                        self.request_workbench_sync(false);
                    } else {
                        self.project_action_error(
                            "Snoozed, but the server gave no wake time".into(),
                        );
                    }
                } else {
                    self.project_action_error(
                        error.unwrap_or_else(|| "Could not snooze the project".into()),
                    );
                }
                true
            }
            "project_wake" => {
                let Some((attempt, tag)) = tag.split_once(':') else {
                    return true;
                };
                if !self.shell.waking.get(tag).is_some_and(|active| active == attempt) {
                    return true;
                }
                let woke = result
                    .as_ref()
                    .cloned()
                    .and_then(|v| serde_json::from_value::<ProjectWoke>(v).ok());
                self.shell.waking.remove(tag);
                if !ok || woke.is_none() {
                    self.shell.wake_error =
                        Some(error.unwrap_or_else(|| "Could not wake this project.".into()));
                }
                if ok && woke.is_some() {
                    if self.held_workbench.is_none() {
                        self.shell.project_snoozes.remove(tag);
                    }
                    self.request_workbench_sync(false);
                }
                if ok && woke.is_some_and(|w| w.woke) {
                    // Waking returns the notifications the project held to the tray.
                    self.request_notifications();
                }
                true
            }
            "project_remove" => {
                if ok {
                    if let Some(id) =
                        self.shell.project_action.as_ref().map(|a| a.project_id().to_owned())
                    {
                        self.remove_project_local(&id);
                    } else {
                        self.shell.project_action = None;
                    }
                    self.request_workbench_sync(false);
                } else {
                    self.project_action_error(
                        error.unwrap_or_else(|| "Could not remove the project".into()),
                    );
                }
                true
            }
            "close_process" => {
                self.on_close_reply(tag, ok, error);
                true
            }
            "spawn_terminal" | "spawn_pinned_terminal" => {
                if ok {
                    let pty = result
                        .as_ref()
                        .and_then(|v| v.get("process_id").or_else(|| v.get("processId")))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    if id == "spawn_pinned_terminal" {
                        self.pins.pending_terminals.extend(pty.map(|pty| (tag.to_owned(), pty)));
                    } else {
                        self.shell.pending_drawer_process = pty;
                    }
                    self.request_workbench_sync(false);
                } else {
                    self.action_failed(error, "Could not open a terminal.");
                }
                true
            }
            _ => false,
        }
    }

    /// Replies to the tray's reads: older pages, the newest page, unread counts, presence
    /// and read-on-view. Replies for a list or socket that has since changed are dropped.
    fn on_notifications_reply(&mut self, tag: &str, ok: bool, result: Option<&Value>) {
        let (kind, rest) = tag.split_once(':').unwrap_or((tag, ""));
        match kind {
            "more" => {
                if rest.parse().ok() != Some(self.shell.notif.generation) {
                    return;
                }
                self.shell.notif.loading = false;
                match result.filter(|_| ok) {
                    Some(page) => {
                        // A restarted list keeps its old rows until this first page lands.
                        if self.shell.notif.cursor.is_none() {
                            self.shell.notifications.clear();
                        }
                        self.shell.apply_notification_more(page);
                        if let Some(id) = self.shell.pending_read.take() {
                            self.read_notification(&id);
                        }
                    }
                    None => {
                        self.shell.notif.error = Some("Notifications could not be loaded.".into());
                        self.shell.notif.more = false;
                    }
                }
                // A short page can leave the list's end in view with more to fetch.
                if self.shell.notif.near_end && self.shell.notification_tray_open {
                    self.load_more_notifications();
                }
            }
            "head" => {
                if rest.parse().ok() != Some(self.shell.notif.generation) {
                    return;
                }
                self.shell.notif.head_pending = false;
                if let Some(page) = result.filter(|_| ok) {
                    self.shell.apply_notification_head(page);
                }
                if std::mem::take(&mut self.shell.notif.head_dirty) {
                    self.refresh_notification_head();
                }
            }
            "state" => {
                if rest.parse().ok() != Some(self.shell.notif.state_fetch) {
                    return;
                }
                self.shell.notif.state_pending = false;
                if std::mem::take(&mut self.shell.notif.state_dirty) {
                    self.refresh_notification_state();
                    return;
                }
                if let Some(state) = result
                    .filter(|_| ok)
                    .and_then(|v| serde_json::from_value::<NotificationState>(v.clone()).ok())
                {
                    self.shell.notif.unread = Some(state.unread);
                    // Counts that arrive after the page came into view decide again
                    // whether it has anything to read (`refresh().then(markViewedRead)`).
                    self.shell.notif.viewed = None;
                }
            }
            "report" => {
                let Some((_, report)) =
                    self.shell.notif.report.take_if(|(fetch, _)| rest.parse().ok() == Some(*fetch))
                else {
                    return;
                };
                // The page moved on (another report, the list, a filter): leave it be.
                if self.routines.awaiting_run.as_deref() != Some(report.as_str()) {
                    return;
                }
                match result
                    .filter(|_| ok)
                    .and_then(|v| serde_json::from_value::<AutomationRunRecord>(v.clone()).ok())
                {
                    Some(run) => {
                        self.routines.error = None;
                        self.open_routine_report(run);
                    }
                    None => {
                        self.routine_report_failed();
                        self.routines.error = Some("The report could not be loaded.".into());
                    }
                }
            }
            // Presence and read-on-view are advisory: a failure is not retried.
            _ => {}
        }
    }

    /// Handle server pushes owned by the shell. Returns true when consumed.
    pub fn apply_shell_push(&mut self, kind: &str, payload: Value) -> bool {
        if kind != "notifications-changed" {
            return false;
        }
        match serde_json::from_value::<NotificationChange>(payload) {
            Ok(change) => {
                self.settings_notifications_on_change(&change);
                // A new record about the page in view is read at once (`inView`).
                if let NotificationChange::Raised { notification } = &change
                    && notification.read_at.is_none()
                    && notification.resolved_at.is_none()
                    && self.notification_in_view(notification)
                    && let Some(net) = &self.net
                {
                    net.send(NetCommand::HttpPost {
                        id: format!("notifications:viewed:{}", notification.id),
                        path: "/api/notifications/read".into(),
                        body: Some(json!({ "ids": [notification.id] })),
                    });
                }
                if self.shell.apply_notification_change(change) {
                    self.restart_notifications(false);
                }
            }
            // A change this client cannot read still means the list may be stale.
            Err(_) => self.refresh_notification_head(),
        }
        self.refresh_notification_state();
        true
    }
}

/// `LogoCandidates` is generated for the TypeScript client only, so read the two string
/// fields it carries into the same typed records the view draws.
fn parse_logo_candidates(value: &Value) -> Option<Vec<LogoCandidate>> {
    value
        .get("candidates")?
        .as_array()?
        .iter()
        .map(|candidate| {
            Some(LogoCandidate {
                path: candidate.get("path")?.as_str()?.to_owned(),
                data_url: candidate
                    .get("dataUrl")
                    .or_else(|| candidate.get("data_url"))?
                    .as_str()?
                    .to_owned(),
            })
        })
        .collect()
}

/// Durations for the sidebar's timer prompt: `30s`, `5m`, `1.5h`, `250ms`, or a bare
/// number of seconds, matching the palette's `parseDurationSeconds`.
pub(crate) fn parse_timer_seconds(value: &str) -> Option<f64> {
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
        "h" => Some(amount * 3600.0),
        _ => None,
    }
}

pub(crate) fn project_now() -> jiff::Timestamp {
    jiff::Timestamp::from_second(super::routines::now_secs()).unwrap_or_default()
}

fn project_zone() -> jiff::tz::TimeZone {
    #[cfg(target_arch = "wasm32")]
    if let Some(zone) = super::routines::local_iana_timezone()
        && let Ok(tz) = jiff::tz::TimeZone::get(&zone)
    {
        return tz;
    }
    jiff::tz::TimeZone::system()
}

/// Calculate the start on each local date separately across DST changes.
pub fn next_workday_start(start: &str) -> jiff::Timestamp {
    let (hour, minute) = start
        .split_once(':')
        .and_then(|(h, m)| Some((h.parse::<i8>().ok()?, m.parse::<i8>().ok()?)))
        .filter(|(h, m)| (0..24).contains(h) && (0..60).contains(m))
        .unwrap_or((9, 0));
    let zone = project_zone();
    let now = project_now();
    let today = zone.to_datetime(now).date();
    let at = |date: jiff::civil::Date| {
        zone.to_ambiguous_timestamp(date.at(hour, minute, 0, 0)).compatible().ok()
    };
    at(today)
        .filter(|time| *time > now)
        .or_else(|| today.tomorrow().ok().and_then(at))
        .unwrap_or(now)
}

/// "09:00 tomorrow", "17:30 today", or a date and time further out
/// (`describeWake` in `lib/projectSnooze.ts`).
pub fn describe_project_wake(until: &str) -> String {
    let Ok(ts) = until.parse::<jiff::Timestamp>() else {
        return until.to_owned();
    };
    let zone = project_zone();
    let local = zone.to_datetime(ts);
    let now = zone.to_datetime(project_now());
    let days = (now.date().duration_until(local.date()).as_secs_f64() / 86_400.0).round() as i64;
    let time = format!("{:02}:{:02}", local.hour(), local.minute());
    match days {
        0 => format!("{time} today"),
        1 => format!("{time} tomorrow"),
        _ => format!("{} {time}", local.date()),
    }
}

fn truncate_label(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod project_tests {
    use super::*;
    #[test]
    fn late_removal_cannot_remove_the_project_in_a_new_dialog() {
        let mut state = AppState::demo();
        state.open_project_remove("proj_patterm");
        let reply = format!("project_remove:{}", state.shell.project_dialog_id);
        state.close_project_action();
        state.open_project_rename("proj_rune");
        state.apply_shell_rpc(&reply, true, None, None);
        assert!(state.projects.iter().any(|project| project.id == "proj_rune"));
        assert!(matches!(state.shell.project_action, Some(ProjectAction::Rename(_))));
    }

    #[test]
    fn optimistic_rename_rolls_back_on_error_and_ignores_a_second_submit() {
        let mut state = AppState::live();
        state.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        state.conn = ConnState::Live;
        state.projects.push(ProjectEntry {
            id: "proj_rune".into(),
            name: "Rune".into(),
            path: "/srv/rune".into(),
            kind: patterm_protocol::projects::ProjectKind::Workspace,
            host: None,
            host_id: None,
            remotes: Vec::new(),
            logo: None,
        });
        state.selected_project_id = Some("proj_rune".into());

        state.open_project_rename("proj_rune");
        if let Some(ProjectAction::Rename(form)) = state.shell.project_action.as_mut() {
            form.name.replace_text("Rune Next");
        }
        state.submit_project_rename();
        let dialog = state.shell.project_dialog_id.clone();
        assert_eq!(state.display_project_name(&state.projects[0]), "Rune Next");

        // A second submit while the first is in flight changes neither the name nor the request.
        if let Some(ProjectAction::Rename(form)) = state.shell.project_action.as_mut() {
            form.name.replace_text("Rune Later");
        }
        state.submit_project_rename();
        assert_eq!(state.display_project_name(&state.projects[0]), "Rune Next");

        state.apply_shell_rpc(
            &format!("project_rename:{dialog}"),
            false,
            None,
            Some("refused".into()),
        );
        assert_eq!(state.projects[0].name, "Rune");
        assert!(matches!(
            state.shell.project_action,
            Some(ProjectAction::Rename(ref form))
                if !form.busy && form.error.as_deref() == Some("refused")
        ));
        assert!(state.shell.pending_project_rename.is_none());

        // Retrying in the same dialog gets a new token, so the failed attempt's late
        // success cannot settle the retry.
        if let Some(ProjectAction::Rename(form)) = state.shell.project_action.as_mut() {
            form.name.replace_text("Rune Retry");
        }
        state.submit_project_rename();
        assert_ne!(state.shell.project_dialog_id, dialog);
        state.apply_shell_rpc(
            &format!("project_rename:{dialog}"),
            true,
            Some(json!({
                "id": "proj_rune",
                "name": "Rune Next",
                "path": "/srv/rune",
                "logo": null,
                "kind": "workspace",
            })),
            None,
        );
        assert_eq!(state.display_project_name(&state.projects[0]), "Rune Retry");
        assert!(matches!(
            state.shell.project_action,
            Some(ProjectAction::Rename(ref form)) if form.busy
        ));
    }

    #[test]
    fn stale_rename_reply_does_not_settle_a_newer_dialog() {
        let mut state = AppState::live();
        state.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        state.conn = ConnState::Live;
        state.projects.push(ProjectEntry {
            id: "proj_rune".into(),
            name: "Rune".into(),
            path: "/srv/rune".into(),
            kind: patterm_protocol::projects::ProjectKind::Workspace,
            host: None,
            host_id: None,
            remotes: Vec::new(),
            logo: None,
        });
        state.selected_project_id = Some("proj_rune".into());

        state.open_project_rename("proj_rune");
        if let Some(ProjectAction::Rename(form)) = state.shell.project_action.as_mut() {
            form.name.replace_text("Rune One");
        }
        state.submit_project_rename();
        let first = state.shell.project_dialog_id.clone();

        // Dismissing abandons the write and shows the authoritative name again.
        state.close_project_action();
        assert_eq!(state.projects[0].name, "Rune");

        state.open_project_rename("proj_rune");
        if let Some(ProjectAction::Rename(form)) = state.shell.project_action.as_mut() {
            form.name.replace_text("Rune Two");
        }
        state.submit_project_rename();
        let second = state.shell.project_dialog_id.clone();

        state.apply_shell_rpc(
            &format!("project_rename:{first}"),
            true,
            Some(json!({
                "id": "proj_rune",
                "name": "Rune One",
                "path": "/srv/rune",
                "logo": null,
                "kind": "workspace",
            })),
            None,
        );
        assert_eq!(state.display_project_name(&state.projects[0]), "Rune Two");
        assert!(matches!(
            state.shell.project_action,
            Some(ProjectAction::Rename(ref form)) if form.busy
        ));

        // Another client committed a newer name and path before our old PUT returned.
        state.held_workbench=Some(super::super::HeldWorkbench{
            epoch:"now".into(),version:3,
            snapshot:patterm_protocol::workbench::WorkbenchSnapshot{
                projects:vec![serde_json::from_value(json!({
                    "project":{"id":"proj_rune","name":"Newer","path":"/new","logo":null,"kind":"workspace","contextRevision":3},
                    "processes":[],"worktrees":[],"timers":[]
                })).unwrap()],harnesses:vec![],sidebar_state:Default::default(),terminal_available:true,
            }
        });
        state.sync_from_held_workbench();
        assert_eq!(state.display_project_name(&state.projects[0]), "Rune Two");
        state.apply_shell_rpc(
            &format!("project_rename:{second}"),
            true,
            Some(json!({
                "id": "proj_rune",
                "name": "Rune Two",
                "path": "/srv/rune",
                "logo": null,
                "kind": "workspace",
            })),
            None,
        );
        assert_eq!(state.projects[0].name, "Newer");
        assert_eq!(state.projects[0].path, "/new");
        state.shell.waking.insert("proj_rune".into(), "older".into());
        state
            .shell
            .project_snoozes
            .insert("proj_rune".into(), "2099-01-01T10:00:00Z".into());
        state.apply_shell_rpc(
            "project_wake:older:proj_rune",
            true,
            Some(json!({"woke":true,"held":0})),
            None,
        );
        assert!(state.project_snoozed("proj_rune"));
        assert!(!state.shell.waking.contains_key("proj_rune"));
        assert!(state.shell.project_action.is_none());
    }

    #[test]
    fn desktop_notifications_respect_preferences_focus_and_changes() {
        let mut state = AppState::live();
        state.conn = ConnState::Live;
        let record = |id: &str,
                      delivery: &str,
                      held: bool,
                      urgency: &str,
                      source: &str,
                      title: &str,
                      audience: &str,
                      read: bool,
                      host: Option<&str>| {
            let read_at = if read {
                json!("2026-12-14T10:01:00Z")
            } else {
                Value::Null
            };
            json!({
                "id": id, "project_id": "proj_p", "process_id": "proc_p", "session_id": null,
                "source": source, "kind": "attention", "urgency": urgency,
                "delivery": delivery, "held": held, "audience": audience,
                "routed_to_process_id": null, "title": title, "body": "Body", "occurrences": 1,
                "created_at": "2026-12-14T10:00:00Z", "updated_at": "2026-12-14T10:00:00Z",
                "read_at": read_at, "resolved_at": null, "url": "/projects/proj_p/agents/s",
                "project_name": "p", "process_name": null, "host": host,
            })
        };
        let raised = |state: &mut AppState, value: Value| {
            state.apply_shell_push(
                "notifications-changed",
                json!({ "type": "raised", "notification": value }),
            );
        };

        raised(
            &mut state,
            record(
                "id1",
                "all",
                false,
                "normal",
                "integrated",
                "Hello",
                "user",
                false,
                Some("work"),
            ),
        );
        assert!(state.settings_notifications_take_desktop_due(4.9, false).is_empty());
        let due = state.settings_notifications_take_desktop_due(5.0, false);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, "id1");
        assert_eq!(due[0].title, "Hello on work");
        assert_eq!(due[0].body, "Body");
        assert_eq!(due[0].urgency, NotificationUrgency::Normal);

        // Clicking it reads it and opens its page, once the workspace has loaded.
        assert_eq!(state.shell.unread_total(), 1);
        state.open_desktop_notification(&due[0].id, &due[0].url);
        assert_eq!(state.shell.unread_total(), 0);
        assert_eq!(state.shell.pending_link.as_deref(), Some("/projects/proj_p/agents/s"));

        // A click that started the app is read once the list has loaded. An ID the list doesn't
        // have, as in a made-up link, reads nothing.
        let page = json!({ "items": [record(
            "id0", "all", false, "normal", "integrated", "Hello", "user", false, None,
        )], "next_cursor": null });
        for (clicked, unread) in [("made-up", 1), ("id0", 0)] {
            state.shell.notifications.clear();
            state.open_desktop_notification(clicked, "/usage");
            let tag = format!("more:{}", state.shell.notif.generation);
            state.on_notifications_reply(&tag, true, Some(&page));
            assert_eq!(state.shell.unread_total(), unread, "{clicked}");
        }

        // A focused window swallows a due notice instead of showing it later.
        raised(
            &mut state,
            record(
                "id2",
                "all",
                false,
                "normal",
                "integrated",
                "Focused",
                "user",
                false,
                None,
            ),
        );
        assert!(state.settings_notifications_take_desktop_due(10.0, true).is_empty());
        assert!(state.settings_notifications_take_desktop_due(20.0, false).is_empty());

        // High urgency is immediate, except the test notice that waits five seconds.
        raised(
            &mut state,
            record("id3", "all", false, "high", "runtime", "Failure", "user", false, None),
        );
        let due = state.settings_notifications_take_desktop_due(20.0, false);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].urgency, NotificationUrgency::High);
        raised(
            &mut state,
            record(
                "id4",
                "all",
                false,
                "high",
                "system",
                "Test notification",
                "user",
                false,
                None,
            ),
        );
        assert!(state.settings_notifications_take_desktop_due(24.9, false).is_empty());
        let due = state.settings_notifications_take_desktop_due(25.0, false);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].title, "Test notification");

        // In-app, held, read, parent-only and low urgency rules.
        raised(
            &mut state,
            record(
                "in_app",
                "in_app",
                false,
                "normal",
                "integrated",
                "In app",
                "user",
                false,
                None,
            ),
        );
        raised(
            &mut state,
            record(
                "held",
                "all",
                true,
                "normal",
                "integrated",
                "Held",
                "user",
                false,
                None,
            ),
        );
        raised(
            &mut state,
            record(
                "read",
                "all",
                false,
                "normal",
                "integrated",
                "Read",
                "user",
                true,
                None,
            ),
        );
        raised(
            &mut state,
            record(
                "parent",
                "all",
                false,
                "normal",
                "integrated",
                "Parent",
                "parent",
                false,
                None,
            ),
        );
        assert!(state.settings_notifications_take_desktop_due(100.0, false).is_empty());
        raised(
            &mut state,
            record("low", "all", false, "low", "terminal", "Bell", "user", false, None),
        );
        let due = state.settings_notifications_take_desktop_due(105.0, false);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].urgency, NotificationUrgency::Low);

        // Read, resolved and held updates cancel pending notices.
        raised(
            &mut state,
            record(
                "id7",
                "all",
                false,
                "normal",
                "integrated",
                "Cancel",
                "user",
                false,
                None,
            ),
        );
        state.apply_shell_push("notifications-changed", json!({ "type": "read", "ids": ["id7"] }));
        assert!(state.settings_notifications_take_desktop_due(120.0, false).is_empty());
        raised(
            &mut state,
            record(
                "id8",
                "all",
                false,
                "normal",
                "integrated",
                "Holding",
                "user",
                false,
                None,
            ),
        );
        state.apply_shell_push(
            "notifications-changed",
            json!({
                "type": "updated",
                "notification": record("id8", "all", true, "normal", "integrated", "Holding", "user", false, None),
            }),
        );
        assert!(state.settings_notifications_take_desktop_due(130.0, false).is_empty());

        // Disconnect/auth and reset clear pending notices; nothing is replayed.
        raised(
            &mut state,
            record(
                "id9",
                "all",
                false,
                "normal",
                "integrated",
                "Disconnect",
                "user",
                false,
                None,
            ),
        );
        state.notifications_on_disconnect();
        assert!(state.settings_notifications_take_desktop_due(140.0, false).is_empty());
        state.conn = ConnState::Live;
        raised(
            &mut state,
            record(
                "id10",
                "all",
                false,
                "normal",
                "integrated",
                "Reset",
                "user",
                false,
                None,
            ),
        );
        state.apply_shell_push("notifications-changed", json!({ "type": "reset" }));
        assert!(state.settings_notifications_take_desktop_due(150.0, false).is_empty());
    }

    #[test]
    fn notification_burst_requests_just_one_trailing_page() {
        // A live client whose socket points at a closed loopback port: requests take
        // their live path and never reach a server.
        let mut state = AppState::live();
        state.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        state.conn = ConnState::Live;
        let record = |id: &str, process: &str, read: bool| {
            let read_at = if read {
                json!("2026-12-14T10:01:00Z")
            } else {
                Value::Null
            };
            let url = format!("/projects/proj_p/processes/{process}");
            json!({
                "id": id, "project_id": "proj_p", "process_id": process, "session_id": null,
                "source": "integrated", "kind": "attention", "urgency": "normal",
                "delivery": "all", "held": false, "audience": "user",
                "routed_to_process_id": null, "title": id, "body": "", "occurrences": 1,
                "created_at": "2026-12-14T10:00:00Z", "updated_at": "2026-12-14T10:00:00Z",
                "read_at": read_at, "resolved_at": null, "url": url,
                "project_name": "p", "process_name": null,
            })
        };

        // Bursts of changes read the counts once, then once more after the reply.
        state.request_notifications();
        let fetch = state.shell.notif.state_fetch;
        for _ in 0..100 {
            state.apply_shell_push("notifications-changed", json!({ "type": "counts" }));
        }
        assert_eq!(state.shell.notif.state_fetch, fetch);
        assert!(state.shell.notif.state_dirty);
        // The stale reply is dropped for the trailing read.
        let counts = json!({ "unread": [
            { "process_id": "proc_a", "project_id": "proj_p", "count": 45, "urgency": "normal", "snoozed": false, "preview": null },
            { "process_id": "proc_b", "project_id": "proj_q", "count": 4, "urgency": "high", "snoozed": true, "preview": null },
        ] });
        state.apply_shell_rpc(
            &format!("notifications:state:{fetch}"),
            true,
            Some(counts.clone()),
            None,
        );
        assert!(state.shell.notif.unread.is_none());
        assert_eq!(state.shell.notif.state_fetch, fetch + 1);
        state.apply_shell_rpc(
            &format!("notifications:state:{}", fetch + 1),
            true,
            Some(counts),
            None,
        );
        // Server counts beyond the first page; a snoozed project stays out of the badge
        // but keeps Mark all read and its tab dot.
        assert_eq!(state.shell.unread_total(), 45);
        assert_eq!(state.shell.highest_urgency(), Some(NotificationUrgency::Normal));
        assert!(state.shell.any_unread());
        assert_eq!(state.shell.unread_urgency("proc_b"), Some(NotificationUrgency::High));

        // Cursor paging: an older list's reply is dropped, pages append without repeats.
        let generation = state.shell.notif.generation;
        assert!(state.shell.notif.loading);
        let first: Vec<Value> =
            (0..30).map(|i| record(&format!("n{i}"), "proc_a", false)).collect();
        state.apply_shell_rpc(
            &format!("notifications:more:{}", generation.wrapping_sub(1)),
            true,
            Some(json!({ "items": [record("old", "proc_a", false)], "total": 1, "next_cursor": null })),
            None,
        );
        assert!(state.shell.notifications.is_empty());
        state.apply_shell_rpc(
            &format!("notifications:more:{generation}"),
            true,
            Some(json!({ "items": first, "total": 45, "next_cursor": "c1" })),
            None,
        );
        assert_eq!(state.shell.notifications.len(), 30);
        assert!(state.shell.notifications_more());
        state.shell.notification_tray_open = true;
        state.notifications_near_end(true);
        assert!(state.shell.notifications_loading());
        let second: Vec<Value> =
            (29..45).map(|i| record(&format!("n{i}"), "proc_a", i == 44)).collect();
        state.apply_shell_rpc(
            &format!("notifications:more:{generation}"),
            true,
            Some(json!({ "items": second, "total": 45, "next_cursor": null })),
            None,
        );
        assert_eq!(state.shell.notifications.len(), 45);
        assert!(!state.shell.notifications_more());

        // Reading one takes it off the server's count at once; another client's read and
        // a resolution arrive live, and handled records stay listed but never unread.
        state.read_notification("n0");
        assert_eq!(state.shell.unread_total(), 44);
        state.read_notification("n0");
        assert_eq!(state.shell.unread_total(), 44, "a read record is not written again");
        state.apply_shell_push("notifications-changed", json!({ "type": "read", "ids": ["n1"] }));
        state.apply_shell_push(
            "notifications-changed",
            json!({ "type": "resolved", "ids": ["n2"] }),
        );
        let item = |s: &AppState, id: &str| {
            s.shell.notifications.iter().find(|n| n.id == id).cloned().unwrap()
        };
        assert!(!item(&state, "n1").unread());
        assert!(item(&state, "n2").resolved);
        assert!(item(&state, "n2").meta().ends_with("Handled"));
        // A head page fetched before those reads cannot show them unread again.
        state.refresh_notification_head();
        let head: Vec<Value> = (0..3).map(|i| record(&format!("n{i}"), "proc_a", false)).collect();
        state.apply_shell_rpc(
            &format!("notifications:head:{generation}"),
            true,
            Some(json!({ "items": head, "total": 45, "next_cursor": "c1" })),
            None,
        );
        assert!((0..3).all(|i| !item(&state, &format!("n{i}")).unread()));
        assert_eq!(state.shell.notifications.len(), 45);
        // A repeat makes a read record unread again and moves it to the top.
        state.apply_shell_push(
            "notifications-changed",
            json!({ "type": "updated", "notification": record("n1", "proc_a", false) }),
        );
        assert_eq!(state.shell.notifications[0].id, "n1");
        assert!(state.shell.notifications[0].unread());

        // The Unread view starts the list again; switching back to it again is a no-op.
        state.set_notifications_view(true);
        assert!(state.shell.notifications.is_empty());
        assert_eq!(state.shell.notif.generation, generation + 1);
        state.set_notifications_view(true);
        assert_eq!(state.shell.notif.generation, generation + 1);

        // A disconnect drops in-flight replies and unconfirmed reads; nothing is replayed.
        state.notifications_on_disconnect();
        assert!(state.shell.notif.read_locally.is_empty());
        assert!(state.shell.notif.presence.is_none());
        state.apply_shell_rpc(
            &format!("notifications:more:{}", generation + 1),
            true,
            Some(json!({ "items": [record("late", "proc_a", false)], "total": 1, "next_cursor": null })),
            None,
        );
        assert!(state.shell.notifications.is_empty());

        // Focus, not visibility, gates reads and heartbeats. A visible but unfocused window
        // reads nothing; a blur shorter than BLUR_SETTLE_S sends no presence and reads
        // nothing twice; a hidden window never reads; a reconnect reports afresh.
        state.conn = ConnState::Live;
        state.tab = Tab::Conversation;
        state.selected_session_id = Some("sess_p".into());
        state.shell.notif.unread = Some(vec![NotificationUnread {
            process_id: Some("proc_p".into()),
            project_id: Some("proj_p".into()),
            count: 1,
            urgency: NotificationUrgency::Normal,
            snoozed: false,
            preview: None,
        }]);
        state.sessions = AppState::demo()
            .sessions
            .into_iter()
            .take(1)
            .map(|mut s| {
                s.id = "sess_p".into();
                s.process_id = "proc_p".into();
                s
            })
            .collect();
        let mut tx = rune::Tx::default();
        state.notifications_on_focus(false, &mut tx);
        state.notifications_attention(100.0, true);
        assert_eq!(
            state.shell.notif.presence,
            Some((true, false)),
            "visible, not focused"
        );
        assert_eq!(state.shell.notif.viewed_reads, 0, "unfocused reads nothing");
        assert!(state.shell.notif.in_view.is_none());
        state.notifications_on_focus(true, &mut tx);
        state.notifications_attention(101.0, true);
        assert_eq!(state.shell.notif.presence, Some((true, true)));
        assert_eq!(state.shell.notif.viewed_reads, 1, "focus reads the page in view");
        let sent = state.shell.notif.presence_at;
        state.notifications_on_focus(false, &mut tx);
        assert!(state.shell.notif.in_view.is_none(), "reads stop at once on a blur");
        let settle = state.notifications_attention(101.2, true);
        assert!(settle.is_some_and(|d| (d - BLUR_SETTLE_S).abs() < 1e-6), "{settle:?}");
        state.notifications_attention(101.6, true);
        state.notifications_on_focus(true, &mut tx);
        state.notifications_attention(101.8, true);
        assert_eq!(
            state.shell.notif.presence_at, sent,
            "a transient blur sends no presence"
        );
        assert_eq!(state.shell.notif.viewed_reads, 1, "nor reads the page again");
        state.notifications_on_focus(false, &mut tx);
        state.notifications_attention(110.0, true);
        state.notifications_attention(111.5, true);
        assert_eq!(
            state.shell.notif.presence,
            Some((true, false)),
            "a lasting blur is reported"
        );
        let away = state.shell.notif.presence_at;
        state.notifications_attention(200.0, true);
        assert_eq!(state.shell.notif.presence_at, away, "no heartbeat while unfocused");
        state.notifications_on_focus(true, &mut tx);
        state.notifications_attention(201.0, false);
        assert_eq!(
            state.shell.notif.presence,
            Some((false, false)),
            "hidden is never focused"
        );
        assert_eq!(state.shell.notif.viewed_reads, 1, "hidden reads nothing");
        state.notifications_on_disconnect();
        state.notifications_attention(202.0, true);
        assert_eq!(
            state.shell.notif.presence,
            Some((true, true)),
            "reported again after reconnect"
        );
        assert_eq!(
            state.shell.notif.viewed_reads, 2,
            "the page is read on the new socket"
        );

        use NotificationTarget as T;
        // A report older than the cached page is fetched by id on its host, and nothing
        // stands in for it meanwhile: not the newest run, not after a refreshed list.
        let run = |id: &str| {
            json!({
                "id": id, "automation_id": "auto_a", "scheduled_for": "2026-12-01T10:00:00Z",
                "started_at": null, "reported_at": null, "finished_at": null, "duration_ms": null,
                "status": "reported", "outcome": null, "output": null, "state_changed": false,
                "report_status": null, "needs_you": false, "excerpt": null, "report": "old",
                "live": false, "session_id": null, "process_id": null, "project_id": null,
            })
        };
        let latest = json!({ "runs": [run("run_new")] });
        // The picked run, where its automation still holds it.
        let held = |state: &AppState, automation: &str| {
            let picked = state.routines.selected_run.as_deref();
            let runs = state.routines.runs_of(automation);
            runs.iter().find(|r| picked == Some(r.id.as_str())).map(|r| r.id.clone())
        };
        state.on_routines_reply(
            &state.routines.host.fence("routines:log"),
            true,
            Some(latest.clone()),
            None,
        );
        state.open_notification_page(T::Routines {
            host: Some("work".into()),
            report: Some("run_old".into()),
            run: None,
            automation: None,
        });
        assert_eq!(
            notification_report_path("run_old", Some("work")),
            "/api/automation-runs/run_old?host=work"
        );
        assert_eq!(state.routines.awaiting_run.as_deref(), Some("run_old"));
        assert_eq!(state.routines.selected_run, None, "no other report while it loads");
        state.on_routines_reply(
            &state.routines.host.fence("routines:log"),
            true,
            Some(latest.clone()),
            None,
        );
        assert_eq!(
            state.routines.selected_run, None,
            "a refreshed list does not stand in"
        );
        let report = state.shell.notif.report_fetch;
        state.apply_shell_rpc(
            &format!("notifications:report:{}", report - 1),
            true,
            Some(run("run_x")),
            None,
        );
        assert_eq!(
            state.routines.selected_run, None,
            "a stale request's reply is dropped"
        );
        state.apply_shell_rpc(
            &format!("notifications:report:{report}"),
            true,
            Some(run("run_old")),
            None,
        );
        assert_eq!(state.routines.selected_run.as_deref(), Some("run_old"));
        assert_eq!(state.routines.selected_routine.as_deref(), Some("auto_a"));
        state.on_routines_reply(
            &state.routines.host.fence("routines:runs:auto_a"),
            true,
            Some(latest.clone()),
            None,
        );
        assert_eq!(
            held(&state, "auto_a").as_deref(),
            Some("run_old"),
            "the automation's newest runs keep the opened report"
        );
        // A failure says so and selects nothing; a reply after the page moved on is ignored.
        state.open_notification_page(T::Routines {
            host: None,
            report: Some("run_gone".into()),
            run: None,
            automation: None,
        });
        let report = state.shell.notif.report_fetch;
        state.apply_shell_rpc(
            &format!("notifications:report:{report}"),
            false,
            None,
            Some("404".into()),
        );
        assert_eq!(state.routines.selected_run, None);
        assert!(
            state.routines.error.is_some() && state.routines.report_missing,
            "the failure is shown"
        );
        state.open_notification_page(T::Routines {
            host: None,
            report: Some("run_late".into()),
            run: None,
            automation: None,
        });
        let report = state.shell.notif.report_fetch;
        state.open_routines_list();
        state.apply_shell_rpc(
            &format!("notifications:report:{report}"),
            true,
            Some(run("run_late")),
            None,
        );
        assert_eq!(state.routines.selected_run, None, "the list stays open");
        assert_eq!(state.routines.selected_routine, None);
        // A run known only as an automation's `last_run`, with 30 newer runs filling the
        // log, opens itself and stays open through both refreshes.
        let mut routine = crate::state::routines::RoutinesUiState::demo().routines[0].clone();
        let mut last: AutomationRunRecord = serde_json::from_value(run("run_last")).unwrap();
        last.automation_id = routine.record.id.clone();
        routine.record.last_run = Some(last);
        let automation = routine.record.id.clone();
        state.routines.routines = vec![routine];
        state.routines.runs.clear();
        state.on_routines_reply(
            &state.routines.host.fence("routines:log"),
            true,
            Some(latest.clone()),
            None,
        );
        let fetch = state.shell.notif.report_fetch;
        state.open_notification_page(T::Routines {
            host: None,
            report: Some("run_last".into()),
            run: None,
            automation: None,
        });
        assert_eq!(state.shell.notif.report_fetch, fetch, "a run in hand needs no fetch");
        assert_eq!(held(&state, &automation).as_deref(), Some("run_last"));
        assert_eq!(state.routines.selected_routine.as_deref(), Some(automation.as_str()));
        state.on_routines_reply(
            &state.routines.host.fence("routines:log"),
            true,
            Some(latest.clone()),
            None,
        );
        state.on_routines_reply(
            &state.routines.host.fence(&format!("routines:runs:{automation}")),
            true,
            Some(latest.clone()),
            None,
        );
        assert_eq!(
            held(&state, &automation).as_deref(),
            Some("run_last"),
            "never the newest in its place"
        );

        // Only the server's own routes open anything.
        assert_eq!(
            notification_target("/routines?host=work&report=run%3A7"),
            Some(T::Routines {
                host: Some("work".into()),
                report: Some("run:7".into()),
                run: None,
                automation: None,
            })
        );
        assert_eq!(
            notification_target("/routines/log?host=work"),
            Some(T::Routines {
                host: Some("work".into()),
                report: None,
                run: None,
                automation: None,
            })
        );
        assert_eq!(
            notification_target("/settings?tab=about"),
            Some(T::Settings(Some("about".into())))
        );
        assert_eq!(
            notification_target("/bots/work%3Aassistant"),
            Some(T::Bot("work:assistant".into()))
        );
        assert_eq!(
            notification_target("/projects/p/agents/s"),
            Some(T::Agent {
                project: "p".into(),
                session: "s".into()
            })
        );
        assert_eq!(
            notification_target("/projects/p/processes/x"),
            Some(T::Process {
                project: "p".into(),
                process: "x".into()
            })
        );
        assert_eq!(notification_target("/projects/p"), Some(T::Project("p".into())));
        assert_eq!(notification_target("/projects"), Some(T::Projects));
        assert_eq!(notification_target("/usage"), Some(T::Usage));
        assert_eq!(
            notification_target("/projects/p/new"),
            Some(T::NewConversation("p".into()))
        );
        assert_eq!(
            notification_target("/projects/p/bots/work%3Ab"),
            Some(T::Bot("work:b".into()))
        );
        assert_eq!(
            notification_target("/projects/p/todos/t"),
            Some(T::Page {
                project: "p".into(),
                page: ProjectPageKind::Todos,
                record: Some("t".into()),
                message: None
            })
        );
        assert_eq!(
            notification_target("/projects/p/history?conversation=c&message=m"),
            Some(T::Page {
                project: "p".into(),
                page: ProjectPageKind::History,
                record: Some("c".into()),
                message: Some("m".into())
            })
        );
        for refused in [
            "https://example.test/",
            "//example.test/x",
            "javascript:alert(1)",
            "/logout",
            "/projects/%zz",
        ] {
            assert_eq!(notification_target(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_link_waits_for_the_workspace_and_its_bots() {
        let mut state = AppState::demo();
        state.location_ready = false;
        state.open_link("/usage");
        assert_ne!(state.tab, Tab::Usage);
        state.location_ready = true;
        state.open_pending_link();
        assert_eq!(state.tab, Tab::Usage);
        assert_eq!(state.shell.pending_link, None);

        let bot = state.bots.bots[0].id.clone();
        state.bots.loaded = false;
        state.open_link(&format!("/bots/{bot}"));
        assert_eq!(state.tab, Tab::Usage);
        state.bots.loaded = true;
        state.open_pending_link();
        assert_eq!(state.tab, Tab::Bots);
        assert_eq!(state.bots.selected_bot_id, Some(bot));

        state.open_link("https://example.test/");
        assert_eq!(state.tab, Tab::Bots, "only the app's own pages open");

        // A phone's bot chat makes way for the page.
        state.startup.phone.set(Some(true));
        assert_eq!(state.shell.mobile_section, MobileSection::Bots);
        state.open_link("/usage");
        assert_eq!(state.shell.mobile_section, MobileSection::Threads);
    }

    #[test]
    fn an_automation_link_outlasts_the_page_s_first_read() {
        let mut state = AppState::demo();
        state.conn = ConnState::Live;
        state.location_ready = true;
        let list = json!({ "automations": state.routines.routines.iter()
            .map(|r| serde_json::to_value(&r.record).unwrap()).collect::<Vec<_>>() });
        // Not the one the page would open on by itself.
        let id = state.routines.routines.last().unwrap().record.id.clone();
        state.routines.routines.clear();
        state.routines.runs.clear();
        state.routines.loaded = false;
        state.open_link(&format!("/routines?automation={id}"));
        let list_id = state.routines.host.fence("routines:list");
        state.on_routines_reply(&list_id, true, Some(list), None);
        assert_eq!(state.routines.selected_routine.as_deref(), Some(id.as_str()));

        state.open_link("/routines?run=process_9");
        assert_eq!(state.routines.selected_run, None);
        let run = json!({
            "id": "run_9", "automation_id": id, "scheduled_for": "2026-12-01T10:00:00Z",
            "started_at": null, "reported_at": null, "finished_at": null, "duration_ms": null,
            "status": "reported", "outcome": null, "output": null, "state_changed": false,
            "report_status": null, "needs_you": false, "excerpt": null, "report": "done",
            "live": false, "session_id": null, "process_id": "process_9", "project_id": null,
        });
        let log_id = state.routines.host.fence("routines:log");
        state.on_routines_reply(&log_id, true, Some(json!({ "runs": [run] })), None);
        assert_eq!(state.routines.selected_run.as_deref(), Some("run_9"));

        // A run older than the log opens the agent it is still using.
        let agent = state.sessions[0].clone();
        state.open_link(&format!("/routines?run={}", agent.process_id));
        let log_id = state.routines.host.fence("routines:log");
        state.on_routines_reply(&log_id, true, Some(json!({ "runs": [] })), None);
        assert_eq!(state.selected_session_id.as_deref(), Some(agent.id.as_str()));
        assert_ne!(state.tab, Tab::Routines);
    }

    #[test]
    fn failed_wake_leaves_the_snooze_in_place() {
        let mut state = AppState::demo();
        state.open_project_snooze("proj_patterm");
        state.snooze_project_for(1);
        state.nav.sidebar.all_agents = true;
        state.shell.waking.insert("proj_patterm".into(), "first".into());
        state.apply_shell_rpc(
            "project_wake:first:proj_patterm",
            false,
            None,
            Some("offline".into()),
        );
        assert!(state.project_snoozed("proj_patterm"));
        assert!(state.sidebar_scope().iter().all(|s| s.project_id != "proj_patterm"));
        state.shell.waking.insert("proj_patterm".into(), "second".into());
        state.apply_shell_rpc(
            "project_wake:first:proj_patterm",
            true,
            Some(json!({"woke":true,"held":0})),
            None,
        );
        assert!(state.project_snoozed("proj_patterm"));
        assert!(state.shell.waking.contains_key("proj_patterm"));
        state.apply_shell_rpc(
            "project_wake:second:proj_patterm",
            true,
            Some(json!({"woke":true,"held":0})),
            None,
        );
        assert!(state.sidebar_scope().iter().any(|s| s.project_id == "proj_patterm"));
    }

    #[test]
    fn remote_project_creation_pins_the_peer_identity_and_survives_a_delayed_workbench() {
        let demo = AppState::demo();
        let mut state = AppState::live();
        state.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        state.conn = ConnState::Live;
        state.settings.hosts = demo.settings.hosts.clone();
        state.open_new_project();
        assert_eq!(state.shell.project_host.selected(), None);
        state.shell.project_path = TextEdit::new("/srv/old");
        state.shell.project_error = Some("old".into());
        state.choose_project_host(Some("mac-studio".into()));
        assert_eq!(state.shell.project_host.selected(), Some("mac-studio"));
        assert!(state.shell.project_path.text.is_empty());
        assert!(state.shell.project_error.is_none());

        // A same-name replacement is refused rather than creating on the new host.
        state
            .settings
            .hosts
            .as_mut()
            .unwrap()
            .peers
            .iter_mut()
            .find(|peer| peer.name == "mac-studio")
            .unwrap()
            .host_id = "host_other".into();
        state.shell.project_path = TextEdit::new("/srv/new");
        state.shell.project_name = TextEdit::new("New");
        state.create_project();
        assert!(!state.shell.project_pending);
        assert!(state.shell.project_error.as_deref().unwrap().contains("replaced"));
        assert!(state.shell.pending_project_create.is_none());

        // Choosing it again pins the current permanent id and sends the create.
        state.choose_project_host(Some("mac-studio".into()));
        state.shell.project_path = TextEdit::new("/srv/new");
        state.shell.project_name = TextEdit::new("New");
        state.create_project();
        assert!(state.shell.project_pending);
        let target = state.shell.pending_project_create.as_ref().unwrap();
        assert_eq!(target.host.as_deref(), Some("mac-studio"));
        assert_eq!(target.host_id.as_deref(), Some("host_other"));

        // The create reply omits host; the pinned target supplies it. A replaced mapping
        // while in flight does not become the project's permanent id.
        state
            .settings
            .hosts
            .as_mut()
            .unwrap()
            .peers
            .iter_mut()
            .find(|peer| peer.name == "mac-studio")
            .unwrap()
            .host_id = "host_never".into();
        state.apply_shell_rpc(
            "create_project",
            true,
            Some(json!({
                "project": {
                    "id": "mac-studio:project_new",
                    "name": "New",
                    "path": "/srv/new",
                    "kind": "workspace",
                    "logo": null
                }
            })),
            None,
        );
        assert!(!state.shell.project_pending && !state.shell.new_project_open);
        let project = state
            .projects
            .iter()
            .find(|project| project.id == "mac-studio:project_new")
            .expect("created project");
        assert_eq!(project.host.as_deref(), Some("mac-studio"));
        assert_eq!(project.host_id.as_deref(), Some("host_other"));
        assert_eq!(state.selected_project_id.as_deref(), Some("mac-studio:project_new"));

        // The delayed authoritative workbench record replaces the provisional row and keeps
        // its peer identity and selection.
        state.held_workbench = Some(super::super::HeldWorkbench {
            epoch: "now".into(),
            version: 4,
            snapshot: patterm_protocol::workbench::WorkbenchSnapshot {
                projects: vec![
                    serde_json::from_value(json!({
                        "project": {
                            "id": "mac-studio:project_new",
                            "name": "New authoritative",
                            "path": "/srv/new",
                            "logo": null,
                            "kind": "workspace",
                            "contextRevision": 0,
                            "host": "mac-studio",
                            "hostId": "host_other"
                        },
                        "processes": [],
                        "worktrees": [],
                        "timers": []
                    }))
                    .unwrap(),
                ],
                harnesses: vec![],
                sidebar_state: Default::default(),
                terminal_available: true,
            },
        });
        state.sync_from_held_workbench();
        let project = state
            .projects
            .iter()
            .find(|project| project.id == "mac-studio:project_new")
            .unwrap();
        assert_eq!(project.name, "New authoritative");
        assert_eq!(project.host.as_deref(), Some("mac-studio"));
        assert_eq!(project.host_id.as_deref(), Some("host_other"));
        assert_eq!(state.selected_project_id.as_deref(), Some("mac-studio:project_new"));
    }

    #[test]
    fn remote_rename_and_logo_updates_keep_the_peer_identity_and_wait_for_the_workbench() {
        use patterm_protocol::projects::ProjectKind;
        let demo = AppState::demo();
        let mut state = AppState::live();
        state.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        state.conn = ConnState::Live;
        state.settings.hosts = demo.settings.hosts.clone();
        state.peers.insert("mac-studio".into(), "host_mac".into());
        state.projects.push(ProjectEntry {
            id: "mac-studio:project_x".into(),
            name: "Old".into(),
            path: "/srv/old".into(),
            kind: ProjectKind::Workspace,
            host: Some("mac-studio".into()),
            host_id: Some("host_mac".into()),
            remotes: Vec::new(),
            logo: None,
        });
        state.selected_project_id = Some("mac-studio:project_x".into());

        state.open_project_rename("mac-studio:project_x");
        if let Some(ProjectAction::Rename(form)) = state.shell.project_action.as_mut() {
            form.name.replace_text("Renamed");
        }
        state.submit_project_rename();
        let dialog = state.shell.project_dialog_id.clone();
        state.apply_shell_rpc(
            &format!("project_rename:{dialog}"),
            true,
            Some(json!({
                "id": "mac-studio:project_x",
                "name": "Renamed",
                "path": "/srv/old",
                "kind": "workspace",
                "logo": null
            })),
            None,
        );
        let project = &state.projects[0];
        assert_eq!(project.name, "Renamed");
        assert_eq!(project.host.as_deref(), Some("mac-studio"));
        assert_eq!(project.host_id.as_deref(), Some("host_mac"));

        let logo = "data:image/png;base64,iVBORw0KGgo=";
        state.open_project_logo("mac-studio:project_x");
        let dialog = state.shell.project_dialog_id.clone();
        state.apply_shell_rpc(
            &format!("project_logo_candidates:{dialog}"),
            true,
            Some(json!({ "candidates": [] })),
            None,
        );
        state.submit_project_logo(Some(logo.into()));
        state.apply_shell_rpc(
            &format!("project_logo:{dialog}"),
            true,
            Some(json!({
                "id": "mac-studio:project_x",
                "name": "Renamed",
                "path": "/srv/old",
                "kind": "workspace",
                "logo": logo
            })),
            None,
        );
        let project = &state.projects[0];
        assert_eq!(project.logo.as_deref(), Some(logo));
        assert_eq!(project.host.as_deref(), Some("mac-studio"));
        assert_eq!(project.host_id.as_deref(), Some("host_mac"));
        assert!(state.held_workbench.is_none());

        // With a held snapshot, an acknowledgement waits for the authoritative refresh.
        state.held_workbench = Some(super::super::HeldWorkbench {
            epoch: "now".into(),
            version: 5,
            snapshot: patterm_protocol::workbench::WorkbenchSnapshot {
                projects: vec![
                    serde_json::from_value(json!({
                        "project": {
                            "id": "mac-studio:project_x",
                            "name": "Renamed",
                            "path": "/srv/old",
                            "logo": null,
                            "kind": "workspace",
                            "contextRevision": 0,
                            "host": "mac-studio",
                            "hostId": "host_mac"
                        },
                        "processes": [],
                        "worktrees": [],
                        "timers": []
                    }))
                    .unwrap(),
                ],
                harnesses: vec![],
                sidebar_state: Default::default(),
                terminal_available: true,
            },
        });
        state.sync_from_held_workbench();
        assert_eq!(state.projects[0].logo, None);
        assert_eq!(state.projects[0].host.as_deref(), Some("mac-studio"));
        assert_eq!(state.projects[0].host_id.as_deref(), Some("host_mac"));
        state.open_project_logo("mac-studio:project_x");
        let dialog = state.shell.project_dialog_id.clone();
        state.apply_shell_rpc(
            &format!("project_logo_candidates:{dialog}"),
            true,
            Some(json!({ "candidates": [] })),
            None,
        );
        state.submit_project_logo(Some(logo.into()));
        state.apply_shell_rpc(
            &format!("project_logo:{dialog}"),
            true,
            Some(json!({
                "id": "mac-studio:project_x",
                "name": "Renamed",
                "path": "/srv/old",
                "kind": "workspace",
                "logo": logo
            })),
            None,
        );
        assert_eq!(state.projects[0].logo, None);
        assert!(state.shell.project_action.is_none());
        assert_eq!(state.projects[0].host.as_deref(), Some("mac-studio"));
        assert_eq!(state.projects[0].host_id.as_deref(), Some("host_mac"));
        state.held_workbench.as_mut().unwrap().snapshot.projects[0].project.project.logo =
            Some(logo.into());
        state.sync_from_held_workbench();
        assert_eq!(state.projects[0].logo.as_deref(), Some(logo));
        assert_eq!(state.projects[0].host.as_deref(), Some("mac-studio"));
        assert_eq!(state.projects[0].host_id.as_deref(), Some("host_mac"));
    }
}

#[cfg(test)]
mod close_tests {
    use super::*;
    use crate::state::workbench::HeldWorkbench;
    use patterm_protocol::workbench::WorkbenchSnapshot;

    #[test]
    fn close_confirmation_refuses_stale_replaced_and_disconnected_targets_before_dispatch() {
        let live_demo = || {
            let mut state = AppState::demo();
            state.attach_net(crate::net::NetClient::connect(
                "http://127.0.0.1:9".into(),
                std::sync::Arc::new(|_| {}),
            ));
            state.conn = ConnState::Live;
            state.subscribed_agent_process = Some("agent_1".into());
            state.nav.sidebar.all_agents = false;
            state.selected_project_id = Some("proj_patterm".into());
            state.selected_session_id = Some("sess_rune_spike".into());
            state
        };

        let mut state = live_demo();
        state.ask_close_session("sess_rune_spike");
        state.sessions.retain(|s| s.id != "sess_rune_spike");
        state.accept_confirm();
        assert!(state.shell.confirm.is_none());
        assert_eq!(state.shell.next_close_token, 0, "stale session sends no command");
        assert!(state.shell.pending_closes.is_empty());
        assert!(state.closing_sessions().is_empty());
        assert_eq!(state.subscribed_agent_process.as_deref(), Some("agent_1"));

        let mut state = live_demo();
        state.ask_close_session("sess_rune_spike");
        state
            .sessions
            .iter_mut()
            .find(|s| s.id == "sess_rune_spike")
            .unwrap()
            .process_id = "agent_replaced".into();
        state.accept_confirm();
        assert_eq!(state.shell.next_close_token, 0, "replaced process sends no command");
        assert!(state.shell.pending_closes.is_empty());
        assert!(state.closing_sessions().is_empty());
        assert_eq!(state.subscribed_agent_process.as_deref(), Some("agent_1"));

        let mut state = live_demo();
        state.ask_close_session("sess_rune_spike");
        state.conn = ConnState::Disconnected;
        state.accept_confirm();
        assert_eq!(
            state.shell.next_close_token, 0,
            "disconnected confirmation sends no command"
        );
        assert!(state.shell.pending_closes.is_empty());
        assert!(state.closing_sessions().is_empty());
        assert_eq!(state.subscribed_agent_process.as_deref(), Some("agent_1"));

        let mut state = live_demo();
        state.ask_close_process("proc_watch");
        state.processes.retain(|p| p.id != "proc_watch");
        state.accept_confirm();
        assert_eq!(state.shell.next_close_token, 0, "stale process sends no command");
        assert!(state.shell.pending_closes.is_empty());

        let mut state = live_demo();
        state.ask_close_process("proc_watch");
        state.accept_confirm();
        assert_eq!(state.shell.next_close_token, 1, "valid process close dispatches once");
        assert!(
            state.shell.pending_closes.is_empty(),
            "closing a process does not hide an agent row"
        );
        assert!(state.closing_sessions().is_empty());
        assert_eq!(state.sessions.len(), 6);

        let mut state = live_demo();
        state.ask_close_session("sess_rune_spike");
        state.accept_confirm();
        assert_eq!(state.shell.next_close_token, 1, "valid thread close dispatches once");
        assert_eq!(state.shell.pending_closes.len(), 1);
        assert!(state.closing_sessions().contains("sess_rune_spike"));
    }

    #[test]
    fn optimistic_close_hides_subtree_and_refusal_restores_without_undoing_newer_selection() {
        let live_demo = || {
            let mut state = AppState::demo();
            state.attach_net(crate::net::NetClient::connect(
                "http://127.0.0.1:9".into(),
                std::sync::Arc::new(|_| {}),
            ));
            state.conn = ConnState::Live;
            state.nav.sidebar.all_agents = false;
            state.selected_project_id = Some("proj_patterm".into());
            state
        };
        let mut state = live_demo();
        state.select_session("sess_rune_spike");
        state.ask_close_session("sess_rune_spike");
        state.accept_confirm();
        assert_eq!(state.sessions.len(), 6, "authoritative sessions are untouched");
        let hidden = state.closing_sessions();
        assert!(
            hidden.contains("sess_rune_spike")
                && hidden.contains("sess_review")
                && hidden.contains("sess_snap")
        );
        assert!(!hidden.contains("sess_protocol") && !hidden.contains("sess_tokens"));
        assert_eq!(
            state.sidebar_scope().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["sess_protocol", "sess_tokens"],
        );
        assert_eq!(state.selected_session_id.as_deref(), Some("sess_protocol"));
        let first = format!("close_process:{}", state.shell.pending_closes[0].token);
        let token = state.shell.next_close_token;

        // A second confirmation for the same target is refused before unsubscribe or POST.
        state.ask_close_session("sess_rune_spike");
        state.accept_confirm();
        assert_eq!(state.shell.next_close_token, token);
        assert_eq!(state.shell.pending_closes.len(), 1);

        state.apply_shell_rpc(&first, false, None, Some("refused".into()));
        assert!(state.closing_sessions().is_empty());
        assert_eq!(state.sidebar_scope().len(), 5);
        assert_eq!(state.selected_session_id.as_deref(), Some("sess_rune_spike"));

        state.ask_close_session("sess_rune_spike");
        state.accept_confirm();
        let second = format!("close_process:{}", state.shell.pending_closes[0].token);
        state.select_session("sess_tokens");
        state.apply_shell_rpc(&second, false, None, Some("refused".into()));
        assert_eq!(
            state.selected_session_id.as_deref(),
            Some("sess_tokens"),
            "newer selection is kept"
        );
        assert!(state.closing_sessions().is_empty());

        state.ask_close_session("sess_review");
        state.accept_confirm();
        let hidden = state.closing_sessions();
        assert!(hidden.contains("sess_review"));
        assert!(!hidden.contains("sess_rune_spike") && !hidden.contains("sess_snap"));
        assert_eq!(state.selected_session_id.as_deref(), Some("sess_tokens"));
        let third = format!("close_process:{}", state.shell.pending_closes[0].token);
        state.apply_shell_rpc(&third, false, None, Some("refused".into()));
        assert!(state.closing_sessions().is_empty());
    }

    #[test]
    fn stopped_ancestor_and_failed_agent_optimistic_close_follow_hierarchy() {
        let row = |id: &str, parent: Option<&str>, process: &str, status: &str, activity: &str| {
            SessionEntry {
                native_agents: Vec::new(),
                id: id.into(),
                project_id: "proj_a".into(),
                title: id.into(),
                process_id: process.into(),
                status: status.into(),
                activity: activity.into(),
                harness: "claude".into(),
                model: None,
                host: None,
                status_label: None,
                asking: None,
                close_request: None,
                snooze: None,
                parent_id: parent.map(str::to_owned),
                activity_at: Some("2026-12-14T09:00:00Z".into()),
                goal: None,
                placement: patterm_protocol::sandboxes::SessionPlacement::Local,
                sandbox: None,
            }
        };
        let mut state = AppState::live();
        state.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        state.conn = ConnState::Live;
        state.selected_project_id = Some("proj_a".into());
        state.selected_session_id = Some("f".into());
        state.nav.sidebar.all_agents = false;
        state.sessions = vec![
            row("p", None, "proc_p", "exited", "idle"),
            row("c1", Some("p"), "proc_c1", "running", "working"),
            row("c2", Some("p"), "proc_c2", "running", "idle"),
            row("f", None, "proc_f", "failed", "idle"),
            row("q", None, "proc_q", "exited", "idle"),
            row("q1", Some("q"), "proc_q1", "running", "idle"),
        ];
        state.ask_close_session("c1");
        state.accept_confirm();
        let c1 = format!("close_process:{}", state.shell.pending_closes[0].token);
        assert_eq!(
            state.sidebar_scope().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["p", "c2", "f", "q", "q1"]
        );
        state.ask_close_session("c2");
        state.accept_confirm();
        let c2 = format!("close_process:{}", state.shell.pending_closes[1].token);
        assert_eq!(
            state.sidebar_scope().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["f", "q", "q1"]
        );
        state.apply_shell_rpc(&c1, false, None, Some("refused".into()));
        assert_eq!(
            state.sidebar_scope().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["p", "c1", "f", "q", "q1"]
        );
        state.apply_shell_rpc(&c2, false, None, Some("refused".into()));
        assert!(state.closing_sessions().is_empty());

        state.ask_close_session("q");
        state.accept_confirm();
        assert_eq!(
            state.sidebar_scope().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["p", "c1", "c2", "f"]
        );
        state.clear_pending_closes();
        assert_eq!(state.sidebar_scope().len(), 6);
        state.ask_close_session("f");
        state.accept_confirm();
        assert_eq!(
            state.sidebar_scope().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["p", "c1", "c2", "q", "q1"]
        );
        let failed = format!("close_process:{}", state.shell.pending_closes[0].token);
        state.apply_shell_rpc(&failed, false, None, Some("refused".into()));
        assert_eq!(state.sidebar_scope().len(), 6);
    }

    #[test]
    fn close_reconciles_reply_and_workbench_events_in_either_order_ignoring_stale_snapshots() {
        let session = |id: &str| {
            serde_json::json!({
                "id": id,
                "parentId": null,
                "processId": format!("proc_{id}"),
                "processStatus": "running",
                "sessionRole": "agent",
                "resumeStatus": "resumable",
                "activity": "idle",
                "backgroundTasks": 0,
                "startedAt": "2026-12-14T09:00:00Z",
                "exitedAt": null,
                "title": id
            })
        };
        let held = |version: u64, ids: &[&str]| HeldWorkbench {
            epoch: "e".into(),
            version,
            snapshot: WorkbenchSnapshot {
                projects: vec![
                    serde_json::from_value(serde_json::json!({
                        "project": {
                            "id": "proj_a", "name": "A", "path": "/a",
                            "kind": "workspace", "snoozedUntil": null, "contextRevision": 0
                        },
                        "projectSessions": ids.iter().map(|id| session(id)).collect::<Vec<_>>(),
                        "processes": [], "worktrees": [], "timers": []
                    }))
                    .unwrap(),
                ],
                harnesses: Vec::new(),
                sidebar_state: Default::default(),
                terminal_available: false,
            },
        };
        let live = |held: HeldWorkbench| {
            let mut state = AppState::live();
            state.attach_net(crate::net::NetClient::connect(
                "http://127.0.0.1:9".into(),
                std::sync::Arc::new(|_| {}),
            ));
            state.conn = ConnState::Live;
            state.held_workbench = Some(held);
            state.sync_from_held_workbench();
            state.nav.sidebar.all_agents = false;
            state
        };

        let mut state = live(held(1, &["a", "b", "c"]));
        state.select_session("a");
        state.ask_close_session("a");
        state.accept_confirm();
        let first = format!("close_process:{}", state.shell.pending_closes[0].token);
        assert_eq!(
            state.sidebar_scope().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["b", "c"]
        );
        state.apply_shell_rpc(&first, true, Some(json!({"closed": ["proc_a"]})), None);
        assert_eq!(state.shell.pending_closes.len(), 1);
        assert!(state.shell.pending_closes[0].acked);
        state.held_workbench = Some(held(2, &["a", "b", "c"]));
        state.sync_from_held_workbench();
        assert_eq!(
            state.sidebar_scope().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["b", "c"],
            "stale snapshot keeps the hide"
        );
        assert_eq!(state.shell.pending_closes.len(), 1);
        state.held_workbench = Some(held(3, &["b", "c"]));
        state.sync_from_held_workbench();
        assert!(state.shell.pending_closes.is_empty());
        assert_eq!(state.selected_session_id.as_deref(), Some("b"));
        state.apply_shell_rpc(&first, false, None, Some("delivery unknown".into()));
        assert_eq!(
            state.sidebar_scope().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["b", "c"]
        );

        let mut state = live(held(1, &["a", "b", "c"]));
        state.select_session("b");
        state.ask_close_session("b");
        state.accept_confirm();
        let b = format!("close_process:{}", state.shell.pending_closes[0].token);
        state.ask_close_session("c");
        state.accept_confirm();
        let c = format!("close_process:{}", state.shell.pending_closes[1].token);
        assert_ne!(b, c, "simultaneous closes have distinct reply ids");
        assert_eq!(
            state.sidebar_scope().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["a"]
        );
        state.held_workbench = Some(held(2, &["a", "c"]));
        state.sync_from_held_workbench();
        assert_eq!(state.shell.pending_closes.len(), 1);
        assert_eq!(state.shell.pending_closes[0].session_id, "c");
        state.apply_shell_rpc(&b, false, None, Some("delivery unknown".into()));
        assert_eq!(
            state.shell.pending_closes.len(),
            1,
            "settled attempt's late error is ignored"
        );
        assert_eq!(
            state.sidebar_scope().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["a"]
        );
        state.apply_shell_rpc(&c, true, None, None);
        state.held_workbench = Some(held(3, &["a"]));
        state.sync_from_held_workbench();
        assert!(state.shell.pending_closes.is_empty());
        assert_eq!(
            state.sidebar_scope().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["a"]
        );
    }

    #[test]
    fn a_terminal_that_may_have_opened_says_so() {
        let mut state = AppState::demo();
        let lost = "Connection lost. workstation dropped before it answered.";
        assert!(state.apply_shell_rpc("spawn_terminal", false, None, Some(lost.into())));
        assert!(
            matches!(&state.shell.feedback, Some((Feedback::ActionFailed(said), _)) if said == lost)
        );
        assert!(delivery_unknown(lost));
        assert!(delivery_unknown("workstation did not answer in time."));
        assert!(!delivery_unknown("workstation is not connected."));
    }

    #[test]
    fn a_close_with_no_answer_says_so_and_can_be_tried_again() {
        let live_demo = || {
            let mut state = AppState::demo();
            state.attach_net(crate::net::NetClient::connect(
                "http://127.0.0.1:9".into(),
                std::sync::Arc::new(|_| {}),
            ));
            state.conn = ConnState::Live;
            state.nav.sidebar.all_agents = false;
            state.selected_project_id = Some("proj_patterm".into());
            state
        };
        let mut state = live_demo();
        state.select_session("sess_rune_spike");
        state.ask_close_session("sess_rune_spike");
        state.accept_confirm();
        let a = format!("close_process:{}", state.shell.pending_closes[0].token);
        state.ask_close_session("sess_protocol");
        state.accept_confirm();
        let b = format!("close_process:{}", state.shell.pending_closes[1].token);
        assert_eq!(
            state.sidebar_scope().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["sess_tokens"]
        );
        state.workbench_fetch_in_flight = false;
        let lost = "Connection lost. workstation dropped before it answered.";
        state.apply_shell_rpc(&a, false, None, Some(lost.into()));
        assert!(
            state.workbench_fetch_in_flight,
            "unknown outcome reconciles via a read"
        );
        assert!(
            matches!(&state.shell.feedback, Some((Feedback::ActionFailed(said), _)) if said == lost)
        );
        let hidden = state.closing_sessions();
        assert!(!hidden.contains("sess_rune_spike") && hidden.contains("sess_protocol"));
        assert_eq!(state.selected_session_id.as_deref(), Some("sess_tokens"));

        let token = state.shell.next_close_token;
        state.ask_close_session("sess_rune_spike");
        state.accept_confirm();
        assert_eq!(state.shell.next_close_token, token + 1, "sent again");
        assert!(state.closing_sessions().contains("sess_rune_spike"));

        state.apply_shell_rpc(&b, false, None, Some("refused".into()));
        let hidden = state.closing_sessions();
        assert!(hidden.contains("sess_rune_spike") && !hidden.contains("sess_protocol"));
    }

    #[test]
    fn host_qualified_close_uses_exact_ids_and_only_hides_that_branch() {
        let mut state = AppState::demo();
        state.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        state.conn = ConnState::Live;
        state.nav.sidebar.all_agents = true;
        state.peers.insert("mac-studio".into(), "host_a".into());
        state.sessions.iter_mut().find(|s| s.id == "sess_mobile").unwrap().id =
            "mac-studio:sess_mobile".into();
        state.ask_close_session("mac-studio:sess_mobile");
        state.accept_confirm();
        assert_eq!(state.shell.pending_closes[0].process_id, "mac-studio:agent_9");
        let hidden = state.closing_sessions();
        assert!(hidden.contains("mac-studio:sess_mobile"));
        assert_eq!(hidden.len(), 1);
        let id = format!("close_process:{}", state.shell.pending_closes[0].token);
        state.apply_shell_rpc(&id, false, None, Some("refused".into()));
        assert!(state.closing_sessions().is_empty());
        assert_eq!(state.sessions.len(), 6);
    }
}

#[cfg(test)]
mod sidebar_action_tests {
    use super::*;
    use serde_json::json;

    fn live_demo() -> AppState {
        let mut state = AppState::demo();
        state.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        state.conn = ConnState::Live;
        state.tab = Tab::Conversation;
        state.shell.sidebar_mode = SidebarMode::Projects;
        state.nav.sidebar.folded_families.insert("sess_rune_spike".into());
        state
    }

    fn timer_answer(owner: &str) -> Value {
        json!({
            "id": "timer_1",
            "kind": "delay",
            "status": "pending",
            "ownerProcessId": owner,
            "watched": [],
            "body": "Check the build",
            "label": "Check the build",
            "firesAtUnixMs": 1000,
            "pausedRemainingMs": null,
            "createdAtUnixMs": 1
        })
    }

    fn open_session_menu(state: &mut AppState, session_id: &str) -> SidebarMenuTarget {
        assert!(state.open_sidebar_session_menu(
            session_id,
            PointerPress { x: 10.0, y: 10.0 },
            false,
        ));
        let target = state.shell.sidebar_menu.clone().unwrap().target;
        state.close_sidebar_menu();
        target
    }

    #[test]
    fn a_status_label_follows_the_servers_answer_and_a_refusal_keeps_the_old_one() {
        let mut state = live_demo();
        let point = PointerPress { x: 10.0, y: 10.0 };
        assert!(state.open_sidebar_session_menu("sess_rune_spike", point, false));
        let first = state.shell.sidebar_labels_read;
        assert!(state.open_sidebar_session_menu("sess_rune_spike", point, false));
        let read = |state: &mut AppState, token: u64, name: &str| {
            let labels = json!({ "labels": [{ "id": "label_1", "name": name, "color": "teal" }] });
            let id = format!("{SIDEBAR_ACTION_ID}labels:{token}");
            state.sidebar_action_on_reply(&id, true, Some(labels), None);
        };
        read(&mut state, first, "Stale");
        assert!(matches!(
            state.shell.sidebar_menu.as_ref().unwrap().labels,
            StatusLabels::Loading
        ));
        let current = state.shell.sidebar_labels_read;
        read(&mut state, current, "In review");
        let menu = state.shell.sidebar_menu.clone().unwrap();
        let StatusLabels::Ready(labels) = &menu.labels else {
            panic!("labels loaded")
        };

        let answer = |state: &mut AppState, ok: bool, label: Value| {
            let token = *state.shell.sidebar_pending.keys().next().expect("one request");
            state.sidebar_action_on_reply(
                &format!("{SIDEBAR_ACTION_ID}status:{token}"),
                ok,
                ok.then(|| json!({ "label": label })),
                (!ok).then(|| "The agent has stopped".into()),
            );
        };
        let shown = |state: &AppState| {
            let session = state.sessions.iter().find(|s| s.id == "sess_rune_spike").unwrap();
            session.status_label.as_ref().map(|label| label.name.clone())
        };
        state.set_sidebar_status(&menu.target, Some(&labels[0]));
        state.set_sidebar_status(&menu.target, None);
        assert_eq!(state.shell.sidebar_pending.len(), 1, "one change at a time");
        answer(
            &mut state,
            true,
            json!({ "id": "label_1", "name": "In review", "color": "teal" }),
        );
        assert_eq!(shown(&state).as_deref(), Some("In review"));
        state.set_sidebar_status(&menu.target, None);
        answer(&mut state, false, Value::Null);
        assert_eq!(shown(&state).as_deref(), Some("In review"));
        assert!(matches!(
            &state.shell.feedback,
            Some((Feedback::ActionFailed(message), _)) if message == "The agent has stopped"
        ));
        state.set_sidebar_status(&menu.target, None);
        answer(&mut state, true, Value::Null);
        assert_eq!(shown(&state), None);
    }

    fn form_attempt(state: &AppState) -> u64 {
        match state.shell.project_action.as_ref() {
            Some(ProjectAction::AgentTimer(form)) => form.attempt.expect("timer attempt"),
            Some(ProjectAction::AgentSnooze(form)) => form.attempt.expect("snooze attempt"),
            _ => panic!("no agent dialog open"),
        }
    }

    #[test]
    fn sidebar_timer_and_snooze_replies_keep_dialogs_and_never_edit_a_newer_one() {
        let mut state = live_demo();
        let target = open_session_menu(&mut state, "sess_review");
        assert!(state.open_sidebar_agent_timer(target.clone()));
        if let Some(ProjectAction::AgentTimer(form)) = state.shell.project_action.as_mut() {
            form.duration.replace_text("5m");
            form.message.replace_text("Check the build");
        }
        state.submit_sidebar_agent_timer();
        let first = form_attempt(&state);
        assert!(matches!(
            &state.shell.project_action,
            Some(ProjectAction::AgentTimer(form)) if form.busy && form.error.is_none()
        ));
        assert_eq!(state.shell.sidebar_pending.len(), 1);
        // A duplicate submit while in flight is refused, not dispatched.
        state.submit_sidebar_agent_timer();
        assert_eq!(form_attempt(&state), first);
        assert_eq!(state.shell.sidebar_pending.len(), 1);

        // A refusal stays in the dialog with the server's reason and no local mutation.
        state.sidebar_action_on_reply(
            &format!("{SIDEBAR_ACTION_ID}timer:{first}"),
            false,
            None,
            Some("Only a running agent can be snoozed".into()),
        );
        match state.shell.project_action.as_ref() {
            Some(ProjectAction::AgentTimer(form)) => {
                assert!(!form.busy && form.attempt.is_none());
                assert_eq!(form.error.as_deref(), Some("Only a running agent can be snoozed"));
            }
            _ => panic!("timer dialog should stay open after refusal"),
        }
        assert!(state.shell.sidebar_pending.is_empty());
        assert!(state.shell.feedback.is_none(), "inline refusal needs no toast");

        // A retry is a new request token; an unexpected answer keeps the prompt with an error.
        state.submit_sidebar_agent_timer();
        let second = form_attempt(&state);
        assert_ne!(second, first);
        state.sidebar_action_on_reply(
            &format!("{SIDEBAR_ACTION_ID}timer:{second}"),
            true,
            Some(timer_answer("agent_other")),
            None,
        );
        match state.shell.project_action.as_ref() {
            Some(ProjectAction::AgentTimer(form)) => {
                assert!(form.error.as_deref().unwrap_or("").contains("unexpected"));
                assert!(!form.busy && form.attempt.is_none());
            }
            _ => panic!("unexpected timer answer keeps dialog"),
        }

        // Success closes the matching attempt.
        state.submit_sidebar_agent_timer();
        let third = form_attempt(&state);
        state.sidebar_action_on_reply(
            &format!("{SIDEBAR_ACTION_ID}timer:{third}"),
            true,
            Some(timer_answer("agent_3")),
            None,
        );
        assert!(state.shell.project_action.is_none());
        assert!(state.shell.sidebar_pending.is_empty());

        // A reply for an older attempt never edits a dialog opened afterwards.
        assert!(state.open_sidebar_agent_timer(target.clone()));
        if let Some(ProjectAction::AgentTimer(form)) = state.shell.project_action.as_mut() {
            form.duration.replace_text("1m");
        }
        state.submit_sidebar_agent_timer();
        let old = form_attempt(&state);
        state.close_project_action();
        assert!(state.open_sidebar_agent_timer(target.clone()));
        state.sidebar_action_on_reply(
            &format!("{SIDEBAR_ACTION_ID}timer:{old}"),
            false,
            None,
            Some("server refused the old request".into()),
        );
        match state.shell.project_action.as_ref() {
            Some(ProjectAction::AgentTimer(form)) => {
                assert!(form.attempt.is_none() && !form.busy);
                assert!(form.error.is_none(), "the newer dialog is untouched");
                assert_eq!(form.duration.text, "");
            }
            _ => panic!("new timer dialog should remain open"),
        }
        assert!(matches!(
            state.shell.feedback,
            Some((Feedback::ActionFailed(ref message), _)) if message == "server refused the old request"
        ));
        state.close_project_action();

        // Snooze refusal keeps the dialog and leaves the agent awake; success applies the reminder.
        assert!(state.open_sidebar_agent_snooze(target.clone()));
        if let Some(ProjectAction::AgentSnooze(form)) = state.shell.project_action.as_mut() {
            form.reminder.replace_text("After lunch");
        }
        state.submit_sidebar_agent_snooze();
        let snooze_refused = form_attempt(&state);
        state.sidebar_action_on_reply(
            &format!("{SIDEBAR_ACTION_ID}snooze:{snooze_refused}"),
            false,
            None,
            Some("Only a running agent can be snoozed".into()),
        );
        match state.shell.project_action.as_ref() {
            Some(ProjectAction::AgentSnooze(form)) => {
                assert!(form.error.as_deref().unwrap_or("").contains("Only a running agent"));
                assert!(!form.busy && form.attempt.is_none());
            }
            _ => panic!("snooze dialog stays open after refusal"),
        }
        assert!(!state.sessions.iter().find(|s| s.id == "sess_review").unwrap().is_snoozed());
        state.submit_sidebar_agent_snooze();
        let snooze_ok = form_attempt(&state);
        state.sidebar_action_on_reply(
            &format!("{SIDEBAR_ACTION_ID}snooze:{snooze_ok}"),
            true,
            Some(json!({ "snoozed": true })),
            None,
        );
        assert!(state.shell.project_action.is_none());
        let review = state.sessions.iter().find(|s| s.id == "sess_review").unwrap();
        assert!(review.is_snoozed());
        assert_eq!(
            review.snooze.as_ref().and_then(|s| s.reminder.as_deref()),
            Some("After lunch")
        );
    }

    #[test]
    fn sidebar_unknown_delivery_and_disconnect_invalidate_without_replay() {
        let mut state = live_demo();
        let target = open_session_menu(&mut state, "sess_review");
        assert!(state.open_sidebar_agent_snooze(target.clone()));
        if let Some(ProjectAction::AgentSnooze(form)) = state.shell.project_action.as_mut() {
            form.reminder.replace_text("After lunch");
        }
        state.submit_sidebar_agent_snooze();
        let token = form_attempt(&state);
        // A rejected pending write carries Delivery unknown; the dialog keeps the message and
        // the window alert survives the disconnect that follows.
        state.sidebar_action_on_reply(
            &format!("{SIDEBAR_ACTION_ID}snooze:{token}"),
            false,
            None,
            Some("Connection lost. Delivery unknown. Check before retrying.".into()),
        );
        match state.shell.project_action.as_ref() {
            Some(ProjectAction::AgentSnooze(form)) => {
                assert!(form.error.as_deref().unwrap_or("").contains("Delivery unknown"));
                assert!(!form.busy && form.attempt.is_none());
            }
            _ => panic!("snooze dialog stays open on unknown delivery"),
        }
        assert!(matches!(
            state.shell.feedback,
            Some((Feedback::ActionFailed(ref message), _)) if message.contains("Delivery unknown")
        ));
        assert!(!state.sessions.iter().find(|s| s.id == "sess_review").unwrap().is_snoozed());
        assert!(state.shell.sidebar_pending.is_empty(), "no retry was dispatched");
        state.close_project_action();

        // Disconnecting with an action in flight reports unknown delivery, then clears stale
        // menu, confirmation and dialog state. A late reply does nothing.
        assert!(state.open_sidebar_agent_timer(target.clone()));
        if let Some(ProjectAction::AgentTimer(form)) = state.shell.project_action.as_mut() {
            form.duration.replace_text("5m");
        }
        state.submit_sidebar_agent_timer();
        let late = form_attempt(&state);
        state.open_sidebar_session_menu("sess_review", PointerPress { x: 1.0, y: 2.0 }, false);
        state.ask_close_session("sess_review");
        state.shell.feedback = None;
        state.sidebar_on_disconnect();
        assert!(state.shell.sidebar_menu.is_none());
        assert!(state.shell.confirm.is_none());
        assert!(state.shell.project_action.is_none());
        assert!(state.shell.sidebar_pending.is_empty());
        assert!(matches!(
            state.shell.feedback,
            Some((Feedback::ActionFailed(ref message), _)) if message.contains("Delivery unknown")
        ));
        let before = state.shell.feedback.clone();
        state.sidebar_action_on_reply(
            &format!("{SIDEBAR_ACTION_ID}timer:{late}"),
            true,
            Some(timer_answer("agent_3")),
            None,
        );
        assert!(state.shell.project_action.is_none());
        assert_eq!(state.shell.feedback, before, "late reply is ignored");
    }

    #[test]
    fn sidebar_targets_revalidate_permanent_host_id_and_wake_replies_report_failures() {
        let mut state = live_demo();
        // An absent remote peer mapping refuses remote actions and confirmations.
        state.sessions.iter_mut().find(|s| s.id == "sess_mobile").unwrap().status =
            "running".into();
        let unmapped = open_session_menu(&mut state, "sess_mobile");
        assert!(matches!(
            &unmapped,
            SidebarMenuTarget::Session { host: Some(host), host_id: None, .. } if host == "mac-studio"
        ));
        assert!(!state.sidebar_target_valid(&unmapped));
        let unmapped_project = {
            assert!(state.open_sidebar_project_menu(
                "proj_rune",
                PointerPress { x: 1.0, y: 2.0 },
                false,
            ));
            let target = state.shell.sidebar_menu.clone().unwrap().target;
            state.close_sidebar_menu();
            target
        };
        assert!(!state.sidebar_target_valid(&unmapped_project));
        let local = open_session_menu(&mut state, "sess_review");
        assert!(
            state.sidebar_target_valid(&local),
            "local actions need no peer mapping"
        );
        state.ask_close_session("sess_mobile");
        assert!(matches!(
            state.shell.confirm.as_ref(),
            Some(ConfirmDialog {
                action: ConfirmAction::CloseSession { host_id: None, .. },
                ..
            })
        ));
        state.accept_confirm();
        assert!(state.shell.confirm.is_none());
        assert_eq!(state.shell.next_close_token, 0, "unmapped remote close is refused");
        assert!(state.shell.pending_closes.is_empty());

        state.peers.insert("mac-studio".into(), "host_a".into());
        state.sessions.iter_mut().find(|s| s.id == "sess_mobile").unwrap().status =
            "running".into();
        let target = open_session_menu(&mut state, "sess_mobile");
        assert!(matches!(
            &target,
            SidebarMenuTarget::Session { host: Some(host), host_id: Some(id), .. }
                if host == "mac-studio" && id == "host_a"
        ));
        assert!(state.sidebar_target_valid(&target));
        // A same-name host replacement invalidates the menu target.
        state.peers.insert("mac-studio".into(), "host_b".into());
        assert!(!state.sidebar_target_valid(&target));

        // A confirmation pins the permanent host id and refuses after replacement.
        state.peers.insert("mac-studio".into(), "host_a".into());
        state.ask_close_session("sess_mobile");
        assert!(matches!(
            state.shell.confirm.as_ref(),
            Some(ConfirmDialog { action: ConfirmAction::CloseSession { host_id: Some(id), .. }, .. })
                if id == "host_a"
        ));
        state.peers.insert("mac-studio".into(), "host_b".into());
        state.accept_confirm();
        assert!(state.shell.confirm.is_none());
        assert_eq!(state.shell.next_close_token, 0, "replaced host sends no close");
        assert!(state.shell.pending_closes.is_empty());

        // A dialog opened before replacement refuses to dispatch, and its reply cannot touch
        // a replacement target if the host changes while in flight.
        state.peers.insert("mac-studio".into(), "host_a".into());
        let target = open_session_menu(&mut state, "sess_mobile");
        assert!(state.open_sidebar_agent_timer(target));
        if let Some(ProjectAction::AgentTimer(form)) = state.shell.project_action.as_mut() {
            form.duration.replace_text("5m");
        }
        state.peers.insert("mac-studio".into(), "host_b".into());
        state.submit_sidebar_agent_timer();
        match state.shell.project_action.as_ref() {
            Some(ProjectAction::AgentTimer(form)) => {
                assert!(form.error.as_deref().unwrap_or("").contains("paired host changed"));
                assert!(!form.busy && form.attempt.is_none());
            }
            _ => panic!("stale host timer stays open with an error"),
        }
        assert!(state.shell.sidebar_pending.is_empty());
        state.close_project_action();

        state.peers.insert("mac-studio".into(), "host_a".into());
        let target = open_session_menu(&mut state, "sess_mobile");
        assert!(state.open_sidebar_agent_timer(target));
        if let Some(ProjectAction::AgentTimer(form)) = state.shell.project_action.as_mut() {
            form.duration.replace_text("5m");
        }
        state.submit_sidebar_agent_timer();
        let token = form_attempt(&state);
        state.peers.insert("mac-studio".into(), "host_b".into());
        state.sidebar_action_on_reply(
            &format!("{SIDEBAR_ACTION_ID}timer:{token}"),
            true,
            Some(timer_answer("mac-studio:agent_9")),
            None,
        );
        match state.shell.project_action.as_ref() {
            Some(ProjectAction::AgentTimer(form)) => {
                assert!(form.error.as_deref().unwrap_or("").contains("paired host changed"));
            }
            _ => panic!("stale reply edits the same dialog with a host-changed error"),
        }
        state.close_project_action();

        // Wake uses the server's reply and surfaces refusal without clearing the snooze.
        let mut state = live_demo();
        let target = open_session_menu(&mut state, "sess_protocol");
        assert!(matches!(&target, SidebarMenuTarget::Session { snoozed: true, .. }));
        assert!(state.wake_sidebar_session(&target));
        assert!(
            state.sessions.iter().find(|s| s.id == "sess_protocol").unwrap().is_snoozed(),
            "wake waits for its reply"
        );
        assert_eq!(state.shell.sidebar_pending.len(), 1);
        assert!(!state.wake_sidebar_session(&target), "a duplicate wake is not sent");
        let token = *state.shell.sidebar_pending.keys().next().unwrap();
        state.sidebar_action_on_reply(
            &format!("{SIDEBAR_ACTION_ID}wake:{token}"),
            false,
            None,
            Some("The agent’s snooze changed before this request could clear it".into()),
        );
        assert!(state.sessions.iter().find(|s| s.id == "sess_protocol").unwrap().is_snoozed());
        assert!(matches!(
            state.shell.feedback,
            Some((Feedback::ActionFailed(ref message), _)) if message.contains("snooze changed")
        ));
        state.shell.feedback = None;
        assert!(state.wake_sidebar_session(&target));
        let token = *state.shell.sidebar_pending.keys().next().unwrap();
        state.sidebar_action_on_reply(
            &format!("{SIDEBAR_ACTION_ID}wake:{token}"),
            true,
            Some(json!({ "snoozed": false })),
            None,
        );
        assert!(!state.sessions.iter().find(|s| s.id == "sess_protocol").unwrap().is_snoozed());
        assert!(state.shell.feedback.is_none());
    }
}
