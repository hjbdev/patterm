//! Modular application state, navigation, demo fixtures, and live event dispatch.

pub(crate) mod attachment_preview;
pub mod bots;
pub mod browser;
#[cfg(target_os = "android")]
mod cached;
pub mod chat_row;
pub mod context;
pub mod conversation;
mod device_store;
pub mod diff;
pub mod drawer_height;
pub mod feed;
pub mod figures;
pub mod gallery;
pub mod handoff;
pub mod harness_names;
pub mod history_source;
pub mod host_edit;
pub mod hosts;
pub mod images;
pub mod import_notices;
pub mod launch_targets;
pub mod onboarding;
pub mod palette;
pub mod patterm_tool_view;
mod patterm_tools;
#[cfg(target_arch = "wasm32")]
mod preview;
pub mod project_folders;
pub mod record_actions;
pub mod record_edit;
pub mod resume;
pub mod routines;
pub mod sandboxes;
pub mod sandboxes_dashboard;
pub mod sandboxes_git;
pub mod secrets;
pub mod settings;
pub mod shell;
pub(crate) mod shortcuts;
pub mod sidebar_view;
pub mod sidebar_width;
pub mod task_drawer;
pub mod telemetry;
pub mod terminal;
pub mod tiling;
pub mod typefaces;
pub mod types;
pub mod ui_build;
pub mod usage;
pub mod uuid;
mod video_notes;
mod warm;
mod wire;
pub mod workbench;

use std::collections::{HashMap, HashSet};

use patterm_protocol::agents::AgentConversation;
use patterm_protocol::conversation::{DeliveryStatus, MessageKind, Role};
use patterm_protocol::diffs::{DiffFileContents, DiffScope, DiffSummary};
use patterm_protocol::projects::ProjectKind;
use patterm_protocol::socket::{ControlChange, TerminalMouseMode, TerminalStreamFailed};
use patterm_protocol::status_labels::StatusLabelColor;
use patterm_protocol::terminals::TerminalSubscribed;
use patterm_protocol::workbench::{WorkbenchPatch, WorkbenchRead};
use rune::TextEdit;
use rune_kit::diff::{DiffMode, DiffState, FileDiff};

use crate::net::{NetClient, NetCommand, NetEvent, default_server_url};
use crate::terminal::{Terminal, TerminalFeeds, TerminalGrid};

pub use self::bots::BotsState;
use self::conversation::ConversationUiState;
pub use self::shell::MobileSection;
pub use self::types::{
    BotEntry, BotItem, BotSessionEntry, ChatRow, ConnState, LaunchTarget, LaunchTargetPin,
    MobileScreen, ProcessEntry, ProjectEntry, Quit, RemoteProjectEntry, SessionEntry, SidebarMode,
    StatusLabelEntry, Tab, WorktreeEntry,
};
use self::workbench::{HeldWorkbench, PatchOutcome};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedThread {
    pub project: String,
    pub title: String,
    pub project_id: String,
    pub session: String,
    pub process: String,
    /// A paired host's permanent id. Its `session` and `process` are that
    /// host's own ids, never the name-qualified ones this host shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
}

impl SavedThread {
    fn valid(&self) -> bool {
        self.key().is_some()
            && !self.project_id.is_empty()
            && self.project_id.len() <= 320
            && (self.peer.is_some() || !self.project_id.contains(':'))
    }

    fn peer(&self) -> Option<patterm_sync::cache::Peer<'_>> {
        self.peer.as_deref().map(|id| (id, ""))
    }

    pub(crate) fn key(&self) -> Option<String> {
        patterm_sync::cache::thread_key(self.peer(), &self.project_id, &self.session, &self.process)
    }

    #[cfg(target_os = "android")]
    pub(crate) fn identity(&self) -> Option<String> {
        patterm_sync::cache::identity(self.peer(), &self.process)
    }
}

/// Plain text a saved preview may hold. Optimistic prompts are filtered by the caller.
#[cfg(any(target_os = "android", test))]
fn plain_row(row: &ChatRow) -> bool {
    use patterm_protocol::conversation::{MessageKind, Role};
    row.kind == MessageKind::Text
        && matches!(row.role, Role::User | Role::Assistant)
        && row.tool_name.is_none()
        && row.attachments.is_empty()
        && row.parent_id.is_none()
}

#[cfg(any(target_os = "android", test))]
impl AppState {
    /// `Some(None)` for this host's session, the peer for a paired host's, and
    /// `None` when the workbench gave no permanent id for its host.
    fn peer_of<'a>(&'a self, s: &'a SessionEntry) -> Option<Option<patterm_sync::cache::Peer<'a>>> {
        match s.host.as_deref() {
            None => Some(None),
            Some(name) => Some(Some((self.peers.get(name)?.as_str(), name))),
        }
    }

    /// The thread's cache key and stored process identity.
    fn thread_ids(&self, s: &SessionEntry) -> Option<(String, String)> {
        use patterm_sync::cache;
        let peer = self.peer_of(s)?;
        Some((
            cache::thread_key(peer, &s.project_id, &s.id, &s.process_id)?,
            cache::identity(peer, &s.process_id)?,
        ))
    }

    /// The open thread's key and confirmed plain text, streamed deltas included.
    /// Only rows the server sent for this process count: a prompt the agent
    /// accepted or held is still the client's own until its echo arrives.
    fn checkpoint_rows(&self) -> Option<(String, String)> {
        let s = self.active_session()?;
        if self.conversation.snapshot_owner.as_deref() != Some(s.process_id.as_str()) {
            return None;
        }
        let (key, identity) = self.thread_ids(s)?;
        let optimistic = &self.conversation.optimistic;
        let server = self.conversation.server_rows();
        let rows = self
            .messages
            .iter()
            .rev()
            .filter(|r| {
                plain_row(r) && server.contains(r.id.as_str()) && !optimistic.contains_key(&r.id)
            })
            .map(|r| (r.id.as_str(), r.role, r.text.as_str()));
        Some((key, patterm_sync::cache::encode_rows(&identity, rows)?))
    }
}

#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
pub(super) fn preference_path(key: &str) -> Option<std::path::PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(".config")))
        .map(|dir| dir.join("patterm-shell").join(key))
}

#[derive(Default)]
pub struct PhoneStartup {
    pub phone: std::cell::Cell<Option<bool>>,
    applied_layout: Option<bool>,
    pub threads: Vec<SavedThread>,
    pub opened: Option<SavedThread>,
    pub excerpt: Vec<(bool, String)>,
    #[cfg(target_os = "android")]
    reader: Option<std::sync::mpsc::SyncSender<SavedThread>>,
    #[cfg(target_os = "android")]
    revoked: bool,
    #[cfg(target_os = "android")]
    generation: u64,
    #[cfg(target_os = "android")]
    prefetch: usize,
    #[cfg(target_os = "android")]
    location: Option<(String, Option<(String, String)>)>,
    #[cfg(target_os = "android")]
    checkpoint: cached::Checkpoint,
    pub projects: Vec<(String, usize)>,
    pub ready: bool,
    pub licences: bool,
}

pub struct AppState {
    warm: warm::Warm,
    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    desktop_prefetch: usize,
    pub startup: PhoneStartup,
    pub link_menu: Option<String>,
    pub handoff: handoff::HandoffModalState,
    /// Safe-area bottom plus keyboard inset for mobile bottom sheets (set by `views::view`).
    pub sheet_bottom: std::cell::Cell<f32>,
    /// Bumped by every composer, project, thread or tab change so a picker opened for an older
    /// draft cannot attach files or show errors after the user returns to the same draft.
    pub(super) attachment_picker_epoch: u64,
    /// The composer's `+` menu.
    pub attach_menu_open: bool,
    /// Fences attachment upload replies to the route/target that sent them.
    pub(crate) upload_seq: u64,
    pub server_url: String,
    pub conn: ConnState,
    pub conn_detail: String,
    pub auth_error: Option<String>,
    pub tab: Tab,
    pub mobile_screen: MobileScreen,
    pub(crate) location_ready: bool,
    pub drawer_open: bool,
    pub project_menu_open: bool,
    pub shell: shell::ShellUiState,

    pub projects: Vec<ProjectEntry>,
    pub sessions: Vec<SessionEntry>,
    pub processes: Vec<ProcessEntry>,
    pub worktrees: Vec<WorktreeEntry>,

    pub selected_project_id: Option<String>,
    /// The open agent of an automation that belongs to no project. It is in `sessions` only
    /// while it is open, since no list shows it (`RoutineRunDialog.vue`).
    pub(crate) workspace_run: Option<String>,
    pub selected_session_id: Option<String>,
    pub selected_pty_id: Option<String>,
    pub selected_worktree_id: Option<String>,

    pub bots: BotsState,
    pub gallery: gallery::Gallery,
    pub browser: browser::BrowserPeek,
    pub secrets: secrets::SecretsState,
    /// Boxed, as it's large and debug builds copy the whole state between stack frames.
    pub context: Box<context::ContextState>,
    pub resume: resume::ResumeState,
    /// Command palette, hero launcher, sidebar view toggles and ContextHeader popovers.
    pub nav: palette::NavUiState,
    /// The Get started checklist.
    pub onboarding: onboarding::OnboardingUi,
    /// Boxed, as the state is moved by value and test threads have small stacks.
    pub settings: Box<settings::SettingsUiState>,
    pub sandboxes: Box<sandboxes::SandboxesUiState>,
    pub feed: feed::FeedUiState,
    pub routines: routines::RoutinesUiState,
    pub ui_build: ui_build::UiBuild,
    pub usage: usage::UsageUiState,
    /// Opt-in client usage telemetry for the local server (`state::telemetry`).
    pub(crate) usage_telemetry: telemetry::UsageTelemetryState,
    /// `/api/hosts` has been asked for a page's host picker (`state::hosts`).
    pub(crate) hosts_requested: bool,
    /// A `settings` change arrived during that read.
    hosts_changed: bool,
    import_notices: import_notices::ImportNotices,
    pub typefaces: typefaces::Typefaces,
    /// Paired hosts' presets and harnesses for the `@` composer (`state::hosts`).
    pub(crate) mention_hosts: hosts::MentionPresetsState,

    pub messages: Vec<ChatRow>,
    pub expanded_rows: HashSet<String>,
    pub conversation_status: DeliveryStatus,
    pub conversation_loading: bool,
    pub conversation_error: Option<String>,
    pub conversation: ConversationUiState,
    pub inline_figure_open: bool,
    pub composer: TextEdit,
    // Display-only transcript tails are separate from draft and delivery state.
    previews: Vec<conversation::TranscriptPreview>,
    #[cfg(target_arch = "wasm32")]
    intent: preview::Intent,
    wire: wire::Windows,
    /// Paired hosts' permanent ids by the name the workbench shows them by.
    #[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
    peers: HashMap<String, String>,
    drafts: HashMap<String, conversation::SessionDraft>,
    supplemental_files: HashMap<conversation::UploadOwner, Vec<conversation::ComposerAttachment>>,
    pub password: TextEdit,

    /// The selected terminal.
    pub terminal: Terminal,
    /// Where the network thread puts terminal output. It never comes through this state.
    pub(crate) terminal_feeds: TerminalFeeds,
    pub terminal_controlling: bool,
    /// The server says this client doesn't have control. Unlike `!terminal_controlling`, this is
    /// false while that isn't known, such as during a reconnect.
    pub terminal_shared: bool,
    terminal_control_seen: bool,
    terminal_mouse: terminal::TerminalMouse,
    terminal_uploads: terminal::TerminalUploads,
    /// The key of the terminal or agent's browser with keyboard focus.
    pub typing_into: Option<std::rc::Rc<str>>,
    /// Where a paste that holds files began, as [`AppState::typing_target`] names it: a browser
    /// reads a pasted image later, when focus may have moved.
    pub paste_began: Option<Option<String>>,
    pub terminal_subscribe_seq: u32,
    pub(crate) conversation_read: u64,
    pub terminal_resize_seq: u32,
    pub terminal_cols_rows: (u16, u16),
    /// The terminal pane last laid out: its width and height in points, and whether it is a phone's.
    pub(crate) terminal_pane: Option<(f32, f32, bool)>,
    /// The terminals pinned beside the conversation, by PTY, but for the selected one.
    pinned_terminals: HashMap<String, terminal::TerminalPane>,
    /// Panels pinned beside the conversation (`state::tiling`).
    pub pins: tiling::Pins,

    pub diff_state: DiffState,
    pub diff_scope: DiffScope,
    pub diff_mode: DiffMode,
    pub diff_summary_label: String,
    pub diff_file_diffs: Vec<(String, FileDiff)>,
    pub diff_loading: bool,
    pub diff_error: Option<String>,
    /// The changed-file tree, filters and open file.
    pub diff_review: diff::DiffReview,

    /// HTML figures and MCP Apps in transcripts and their sandboxed overlays.
    pub figures: figures::FiguresState,
    /// Decoded project logos, bot pictures and faces, shared by content.
    pub images: rune::ImageCache,
    pub media: images::MediaStore,
    pub net: Option<NetClient>,
    pub next_msg_seq: u64,
    pub quit: Quit,
    pub pending_reconnect_after_s: Option<f64>,
    pub pending_reconnect_at: Option<f64>,
    /// Browser reconnects tried since the last connection.
    reconnect_attempts: u32,
    /// When the workspace last became unavailable, and whether that has lasted long
    /// enough to mention.
    waiting_since: Option<f64>,
    waiting_notice: bool,
    pub(crate) subscribed_agent_process: Option<String>,
    pub(crate) subscribed_pty_process: Option<String>,
    pub(crate) diff_loaded_for: Option<(String, DiffScope)>,
    held_workbench: Option<HeldWorkbench>,
    workbench_generation: u64,
    workbench_fetch_in_flight: bool,
    workbench_fetch_dirty: bool,
    /// The in-flight read ignores the held epoch and version.
    workbench_fetch_full: bool,
    /// A reconnect still has to resubscribe terminals and conversations, even when the
    /// catch-up read finds nothing new.
    workbench_rebind: bool,
    workbench_failures: u8,
    retry_at: Option<f64>,
    live_hydrated: bool,
}

/// How long the workspace must be unavailable before it says so.
const WAITING_NOTICE_S: f64 = 2.0;
/// How long a browser's connection attempt may go unanswered before another is tried.
#[cfg(target_arch = "wasm32")]
const RECONNECT_STUCK_S: f64 = 45.0;

/// A small SVG data URL standing in for a project's uploaded logo in the offline demo.
const DEMO_RUNE_LOGO: &str = "data:image/svg+xml;utf8,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'%3E%3Crect width='24' height='24' rx='5' fill='%237c3aed'/%3E%3Cpath d='M7 18V6h6a3.5 3.5 0 0 1 0 7H7m6 0 4 5' fill='none' stroke='white' stroke-width='2.2' stroke-linecap='round' stroke-linejoin='round'/%3E%3C/svg%3E";

impl PhoneStartup {
    pub fn close_saved(&mut self) {
        self.opened = None;
        self.excerpt.clear();
    }

    pub fn open_saved(&mut self, thread: &SavedThread) {
        if self.ready || !thread.valid() || !self.threads.contains(thread) {
            return;
        }
        self.close_saved();
        self.opened = Some(thread.clone());
        #[cfg(target_os = "android")]
        if let Some(reader) = &self.reader {
            let _ = reader.try_send(thread.clone());
        }
    }
}

impl AppState {
    /// Bottom inset (safe area and software keyboard) mobile bottom sheets clear.
    pub fn sheet_bottom_inset(&self) -> f32 {
        self.sheet_bottom.get()
    }

    // Only an explicit tap may carry navigation across the first live snapshot.
    #[cfg(any(target_os = "android", test))]
    fn restore_opened_thread(&mut self) -> bool {
        let Some(thread) = self.startup.opened.take() else {
            return false;
        };
        self.startup.excerpt.clear();
        if !thread.valid() {
            return false;
        }
        let live = self.sessions.iter().find(|s| {
            if conversation::session_ended(&s.status) {
                return false;
            }
            match (&thread.peer, s.host.as_deref()) {
                (None, None) => {
                    s.id == thread.session
                        && s.project_id == thread.project_id
                        && s.process_id == thread.process
                        && self
                            .projects
                            .iter()
                            .any(|p| p.id == thread.project_id && p.host.is_none())
                }
                // The permanent id must match; the name only strips qualification.
                (Some(peer), Some(name)) => {
                    use patterm_sync::cache::unqualify;
                    self.peers.get(name) == Some(peer)
                        && unqualify(&s.id, name) == Some(thread.session.as_str())
                        && unqualify(&s.process_id, name) == Some(thread.process.as_str())
                        && self.projects.iter().any(|p| p.id == s.project_id)
                }
                _ => false,
            }
        });
        let Some((project, session)) = live.map(|s| (s.project_id.clone(), s.id.clone())) else {
            return false;
        };
        self.selected_project_id = Some(project);
        self.shell.mobile_section = MobileSection::Threads;
        self.switch_session(Some(session));
        self.tab = Tab::Conversation;
        self.enter_mobile_detail();
        true
    }

    /// Clean empty state for live desktop/browser startup: zero demo messages, composer text,
    /// bots, notifications, diffs, or context fixtures are ever constructed in live mode.
    pub fn live() -> Self {
        let mut diff_state = DiffState::new(Vec::new());
        diff_state.set_mode(DiffMode::Split);
        Self {
            startup: PhoneStartup::default(),
            link_menu: None,
            handoff: handoff::HandoffModalState::default(),
            sheet_bottom: Default::default(),
            attachment_picker_epoch: 0,
            attach_menu_open: false,
            upload_seq: 0,
            server_url: default_server_url(),
            conn: ConnState::Connecting,
            conn_detail: "Connecting...".into(),
            auth_error: None,
            tab: Tab::Conversation,
            warm: warm::Warm::default(),
            #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
            desktop_prefetch: 0,
            location_ready: false,
            mobile_screen: MobileScreen::Home,
            drawer_open: false,
            project_menu_open: false,
            shell: shell::ShellUiState::live(),
            projects: Vec::new(),
            sessions: Vec::new(),
            processes: Vec::new(),
            worktrees: Vec::new(),
            selected_project_id: None,
            workspace_run: None,
            selected_session_id: None,
            selected_pty_id: None,
            selected_worktree_id: None,
            bots: BotsState::live(),
            gallery: gallery::Gallery::default(),
            browser: browser::BrowserPeek::default(),
            secrets: secrets::SecretsState::default(),
            resume: Default::default(),
            context: Box::new(context::ContextState::live()),
            nav: palette::NavUiState::live(),
            onboarding: onboarding::OnboardingUi::default(),
            settings: Box::new(settings::SettingsUiState::live()),
            sandboxes: Box::new(sandboxes::SandboxesUiState::live()),
            feed: feed::FeedUiState::live(),
            routines: routines::RoutinesUiState::live(),
            ui_build: ui_build::UiBuild::default(),
            usage: usage::UsageUiState::live(),
            usage_telemetry: telemetry::UsageTelemetryState::live(),
            hosts_requested: false,
            hosts_changed: false,
            import_notices: Default::default(),
            typefaces: Default::default(),
            mention_hosts: hosts::MentionPresetsState::default(),
            messages: Vec::new(),
            expanded_rows: HashSet::new(),
            conversation_status: DeliveryStatus::Idle,
            conversation_loading: false,
            conversation_error: None,
            conversation: ConversationUiState::default(),
            inline_figure_open: false,
            composer: TextEdit::new(""),
            previews: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            intent: preview::Intent::default(),
            wire: wire::Windows::default(),
            drafts: HashMap::new(),
            supplemental_files: HashMap::new(),
            password: TextEdit::new(""),
            terminal: Terminal::new("", (92, 26)),
            terminal_feeds: TerminalFeeds::default(),
            terminal_controlling: false,
            terminal_shared: false,
            terminal_control_seen: false,
            terminal_mouse: terminal::TerminalMouse::default(),
            terminal_uploads: Default::default(),
            typing_into: None,
            paste_began: None,
            terminal_subscribe_seq: 0,
            conversation_read: 0,
            terminal_resize_seq: 1,
            terminal_cols_rows: (92, 26),
            terminal_pane: None,
            pinned_terminals: HashMap::new(),
            pins: tiling::Pins::default(),
            diff_state,
            diff_scope: DiffScope::Branch,
            diff_mode: DiffMode::Split,
            diff_summary_label: "No changes".into(),
            diff_file_diffs: Vec::new(),
            diff_loading: false,
            diff_error: None,
            diff_review: diff::DiffReview::default(),
            figures: figures::FiguresState::default(),
            images: rune::ImageCache::new(std::sync::Arc::new(|| {})),
            media: images::MediaStore::default(),
            net: None,
            next_msg_seq: 1,
            quit: Quit::No,
            pending_reconnect_after_s: None,
            pending_reconnect_at: None,
            reconnect_attempts: 0,
            waiting_since: None,
            waiting_notice: false,
            subscribed_agent_process: None,
            subscribed_pty_process: None,
            diff_loaded_for: None,
            held_workbench: None,
            peers: HashMap::new(),
            workbench_generation: 0,
            workbench_fetch_in_flight: false,
            workbench_fetch_dirty: false,
            workbench_fetch_full: false,
            workbench_rebind: false,
            workbench_failures: 0,
            retry_at: None,
            live_hydrated: true,
        }
    }

    pub fn demo() -> Self {
        let mut composer = TextEdit::new("@patterm-ui inspect WebGPU & WASM bundles cleanly.");
        composer.replace_with_pill(0..11, "pkg:patterm-ui", "@patterm-ui");
        composer.anchor = composer.text.len();
        composer.focus = composer.text.len();

        let (diff_review, demo_diffs) = diff::DiffReview::demo();
        let selected_diff = demo_diffs
            .iter()
            .find(|(path, _)| diff_review.selected.as_deref() == Some(path.as_str()))
            .map(|(_, diff)| diff.clone());
        let mut diff_state = DiffState::new(selected_diff.into_iter().collect());
        diff_state.set_mode(DiffMode::Split);

        let projects = vec![
            ProjectEntry {
                id: "proj_patterm".into(),
                name: "patterm-desktop".into(),
                path: "~/Dev/patterm-desktop".into(),
                kind: ProjectKind::Workspace,
                host: None,
                host_id: None,
                remotes: Vec::new(),
                logo: None,
            },
            ProjectEntry {
                id: "proj_rune".into(),
                name: "rune-ui".into(),
                path: "~/Dev/rune".into(),
                kind: ProjectKind::Workspace,
                host: Some("mac-studio".into()),
                host_id: Some("host_mac".into()),
                remotes: Vec::new(),
                // A saved logo, so the offline demo exercises `ProjectLogo.vue`'s image path.
                logo: Some(DEMO_RUNE_LOGO.into()),
            },
        ];

        let sessions = vec![
            SessionEntry {
                native_agents: Vec::new(),
                id: "sess_rune_spike".into(),
                project_id: "proj_patterm".into(),
                title: "Rune Frontend Spike".into(),
                process_id: "agent_1".into(),
                status: "running".into(),
                activity: "permission".into(),
                harness: "codex".into(),
                model: Some("gpt-5.4".into()),
                host: None,
                status_label: Some(StatusLabelEntry {
                    name: "Waiting for review".into(),
                    color: StatusLabelColor::Amber,
                }),
                asking: Some("Allow running `pnpm build`?".into()),
                close_request: None,
                snooze: None,
                parent_id: None,
                activity_at: Some("2026-12-10T16:58:00Z".into()),
                goal: Some("Port the Wave 2 launcher, palette and sidebar tree to Rune.".into()),
                placement: patterm_protocol::sandboxes::SessionPlacement::Local,
                sandbox: None,
            },
            SessionEntry {
                native_agents: Vec::new(),
                id: "sess_review".into(),
                project_id: "proj_patterm".into(),
                title: "Review: palette keyboard".into(),
                process_id: "agent_3".into(),
                status: "running".into(),
                activity: "working".into(),
                harness: "claude".into(),
                model: Some("claude-opus-4-6".into()),
                host: None,
                status_label: None,
                asking: None,
                close_request: None,
                snooze: None,
                parent_id: Some("sess_rune_spike".into()),
                activity_at: Some("2026-12-10T16:52:00Z".into()),
                goal: None,
                placement: patterm_protocol::sandboxes::SessionPlacement::Local,
                sandbox: None,
            },
            SessionEntry {
                native_agents: Vec::new(),
                id: "sess_snap".into(),
                project_id: "proj_patterm".into(),
                title: "Snapshot fidelity audit".into(),
                process_id: "agent_4".into(),
                status: "running".into(),
                activity: "idle".into(),
                harness: "opencode".into(),
                model: Some("sonnet".into()),
                host: None,
                status_label: None,
                asking: None,
                close_request: None,
                snooze: None,
                parent_id: Some("sess_rune_spike".into()),
                activity_at: Some("2026-12-10T16:31:00Z".into()),
                goal: None,
                placement: patterm_protocol::sandboxes::SessionPlacement::Local,
                sandbox: None,
            },
            SessionEntry {
                native_agents: Vec::new(),
                id: "sess_protocol".into(),
                project_id: "proj_patterm".into(),
                title: "Protocol Serde Parity".into(),
                process_id: "agent_2".into(),
                status: "running".into(),
                activity: "working".into(),
                harness: "claude".into(),
                model: Some("claude-opus-4-6".into()),
                host: None,
                status_label: None,
                asking: None,
                close_request: None,
                snooze: Some(patterm_protocol::snooze::AgentSnooze {
                    snoozed_at: Some("2026-12-08T16:40:00Z".into()),
                    reminder: None,
                }),
                parent_id: None,
                activity_at: Some("2026-12-10T15:20:00Z".into()),
                goal: None,
                placement: patterm_protocol::sandboxes::SessionPlacement::Local,
                sandbox: None,
            },
            SessionEntry {
                native_agents: Vec::new(),
                id: "sess_mobile".into(),
                project_id: "proj_rune".into(),
                title: "Android Safe Area Audit".into(),
                process_id: "mac-studio:agent_9".into(),
                status: "exited".into(),
                activity: "idle".into(),
                harness: "opencode".into(),
                model: Some("sonnet".into()),
                host: Some("mac-studio".into()),
                status_label: None,
                asking: None,
                close_request: None,
                snooze: None,
                parent_id: None,
                activity_at: Some("2026-12-09T11:02:00Z".into()),
                goal: None,
                placement: patterm_protocol::sandboxes::SessionPlacement::Local,
                sandbox: None,
            },
            SessionEntry {
                native_agents: Vec::new(),
                id: "sess_tokens".into(),
                project_id: "proj_patterm".into(),
                title: "Penpot token audit".into(),
                process_id: "agent_5".into(),
                status: "running".into(),
                activity: "question".into(),
                harness: "codex".into(),
                model: Some("gpt-5.4".into()),
                host: None,
                status_label: None,
                asking: Some("Keep the 13.5px goal line or round to 14px?".into()),
                close_request: None,
                snooze: None,
                parent_id: None,
                activity_at: Some("2026-12-04T09:15:00Z".into()),
                goal: None,
                placement: patterm_protocol::sandboxes::SessionPlacement::Local,
                sandbox: None,
            },
        ];

        let processes = vec![
            ProcessEntry {
                id: "proc_watch".into(),
                owner_process_id: Some("agent_1".into()),
                project_id: "proj_patterm".into(),
                name: "cargo-check".into(),
                command: "cargo check --manifest-path ui/Cargo.toml".into(),
                status: "running".into(),
                activity: "working".into(),
                pty_process_id: "pty_1".into(),
                worktree_id: Some("wt_spike".into()),
                host: None,
            },
            ProcessEntry {
                id: "proc_shell".into(),
                owner_process_id: None,
                project_id: "proj_patterm".into(),
                name: "zsh".into(),
                command: String::new(),
                status: "running".into(),
                activity: "idle".into(),
                pty_process_id: "pty_2".into(),
                worktree_id: Some("wt_spike".into()),
                host: None,
            },
        ];

        let worktrees = vec![
            WorktreeEntry {
                id: "wt_spike".into(),
                project_id: "proj_patterm".into(),
                branch: "patterm/rune-ui-spike".into(),
                path: ".worktrees/rune-ui-spike".into(),
                host: None,
            },
            WorktreeEntry {
                id: "wt_main".into(),
                project_id: "proj_patterm".into(),
                branch: "main".into(),
                path: "~/Dev/patterm-desktop".into(),
                host: None,
            },
        ];

        let messages = build_demo_messages();

        Self {
            workspace_run: None,
            startup: PhoneStartup::default(),
            link_menu: None,
            handoff: handoff::HandoffModalState::default(),
            sheet_bottom: Default::default(),
            attachment_picker_epoch: 0,
            attach_menu_open: false,
            upload_seq: 0,
            server_url: default_server_url(),
            conn: ConnState::Demo,
            conn_detail: "Offline Demo".into(),
            auth_error: None,
            tab: Tab::Conversation,
            warm: warm::Warm::default(),
            #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
            desktop_prefetch: 0,
            location_ready: false,
            mobile_screen: MobileScreen::Home,
            drawer_open: false,
            project_menu_open: false,
            shell: shell::ShellUiState::demo(),
            projects,
            sessions,
            processes,
            worktrees,
            selected_project_id: Some("proj_patterm".into()),
            selected_session_id: Some("sess_rune_spike".into()),
            selected_pty_id: Some("pty_1".into()),
            selected_worktree_id: Some("wt_spike".into()),
            bots: BotsState::demo(),
            gallery: gallery::Gallery::default(),
            browser: browser::BrowserPeek::default(),
            secrets: secrets::SecretsState::default(),
            resume: Default::default(),
            context: Box::new(context::ContextState::demo("proj_patterm", "sess_rune_spike")),
            nav: palette::NavUiState::demo(),
            onboarding: onboarding::OnboardingUi::default(),
            settings: Box::new(settings::SettingsUiState::demo()),
            sandboxes: Box::new(sandboxes::SandboxesUiState::demo()),
            feed: feed::FeedUiState::demo(),
            routines: routines::RoutinesUiState::demo(),
            ui_build: ui_build::UiBuild::default(),
            usage: usage::UsageUiState::demo(),
            usage_telemetry: telemetry::UsageTelemetryState::live(),
            hosts_requested: false,
            hosts_changed: false,
            import_notices: Default::default(),
            typefaces: Default::default(),
            mention_hosts: hosts::MentionPresetsState::demo(),
            messages,
            expanded_rows: HashSet::new(),
            conversation_status: DeliveryStatus::Idle,
            conversation_loading: false,
            conversation_error: None,
            conversation: ConversationUiState::default(),
            inline_figure_open: false,
            composer,
            previews: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            intent: preview::Intent::default(),
            wire: wire::Windows::default(),
            drafts: HashMap::new(),
            supplemental_files: HashMap::new(),
            password: TextEdit::new(""),
            terminal: TerminalGrid::sample_demo().into(),
            terminal_feeds: TerminalFeeds::default(),
            terminal_controlling: true,
            terminal_shared: false,
            terminal_control_seen: false,
            terminal_mouse: terminal::TerminalMouse::default(),
            terminal_uploads: Default::default(),
            typing_into: None,
            paste_began: None,
            terminal_subscribe_seq: 0,
            conversation_read: 0,
            terminal_resize_seq: 1,
            terminal_cols_rows: (92, 26),
            terminal_pane: None,
            pinned_terminals: HashMap::new(),
            pins: tiling::Pins::default(),
            diff_state,
            diff_scope: DiffScope::Branch,
            diff_mode: DiffMode::Split,
            diff_summary_label: format!(
                "{} files  +{}  -{}",
                diff_review.files.len(),
                diff_review.files.iter().map(|f| f.additions).sum::<u64>(),
                diff_review.files.iter().map(|f| f.deletions).sum::<u64>(),
            ),
            diff_file_diffs: demo_diffs,
            diff_loading: false,
            diff_error: None,
            diff_review,
            figures: figures::FiguresState::default(),
            images: rune::ImageCache::new(std::sync::Arc::new(|| {})),
            media: images::MediaStore::default(),
            net: None,
            next_msg_seq: 1,
            quit: Quit::No,
            pending_reconnect_after_s: None,
            pending_reconnect_at: None,
            reconnect_attempts: 0,
            waiting_since: None,
            waiting_notice: false,
            subscribed_agent_process: None,
            subscribed_pty_process: None,
            diff_loaded_for: None,
            held_workbench: None,
            peers: HashMap::new(),
            workbench_generation: 0,
            workbench_fetch_in_flight: false,
            workbench_fetch_dirty: false,
            workbench_fetch_full: false,
            workbench_rebind: false,
            workbench_failures: 0,
            retry_at: None,
            live_hydrated: false,
        }
    }

    pub fn attach_net(&mut self, net: NetClient) {
        self.server_url = net.server_url().to_owned();
        self.net = Some(net);
        self.conn = ConnState::Connecting;
        self.conn_detail = if self.server_url.is_empty() {
            "Connecting to origin...".into()
        } else {
            format!("Connecting to {}...", self.server_url)
        };
        // A live app keeps its state through the first connection, so its choices load here.
        if self.live_hydrated {
            self.load_sidebar_view();
            self.reset_onboarding();
        }
    }

    pub(super) fn can_mutate(&self) -> bool {
        matches!(self.conn, ConnState::Live | ConnState::Demo) && !self.workbench_missing()
    }

    /// Whether a change asked for now can be sent. If not, says so: nothing is queued to send
    /// later, and the screen must not show a change that didn't happen.
    pub(super) fn can_change(&mut self) -> bool {
        let ready = self.can_mutate();
        if !ready {
            self.action_failed(None, "Not connected. Try again once Patterm reconnects.");
        }
        ready
    }

    pub fn reconnecting(&self) -> bool {
        self.conn == ConnState::Disconnected
            || (self.net.is_some() && self.conn == ConnState::Connecting)
    }

    /// The workspace on screen can't be refreshed or changed right now.
    pub fn waiting(&self) -> bool {
        self.reconnecting() || self.starting() || self.workbench_retrying()
    }

    pub fn show_waiting_notice(&self) -> bool {
        self.waiting() && self.waiting_notice
    }

    pub fn show_sign_in(&self) -> bool {
        self.conn == ConnState::AuthRequired
    }

    /// One source per linked project, or just the owning peer on a standalone project.
    pub(crate) fn history_projects(&self) -> Vec<String> {
        let Some(id) = self.selected_project_id.as_ref() else {
            return Vec::new();
        };
        let Some(project) = self.projects.iter().find(|p| &p.id == id) else {
            return Vec::new();
        };
        self.launch_targets_for_project(project)
            .into_iter()
            .map(|target| target.target_project_id)
            .collect()
    }

    pub fn poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        #[cfg(target_arch = "wasm32")]
        self.poll_intent(tx);
        if tx.window_visible() {
            self.warm_poll(tx);
        } else {
            self.warm.suspend();
        }
        let mut changed = self.figures_poll(now, tx);
        changed |= self.notifications_poll(now, tx);
        #[cfg(target_os = "android")]
        self.checkpoint_poll(now, tx);
        if self.workbench_retrying() && !self.workbench_fetch_in_flight {
            let delay = 2_u32.pow(u32::from(self.workbench_failures.min(6) - 1)) as f64;
            let at = *self.retry_at.get_or_insert(now + delay);
            if now >= at {
                self.retry_at = None;
                self.request_workbench_sync(true);
            } else {
                tx.wake_after(std::time::Duration::from_secs_f64(at - now));
            }
        }
        self.conversation_read_poll(now, tx);
        self.apply_layout_change();
        #[cfg(target_os = "android")]
        {
            let progress = crate::android::back_progress();
            if self.shell.back_progress != progress {
                self.shell.back_progress = progress;
                changed = true;
            }
        }
        changed |= self.attachment_preview_poll();
        changed |= self.poll_media();
        changed |= self.typefaces_poll(tx);
        self.import_notices_poll(now, tx);
        changed |= self.history_search_poll(now, tx);
        changed |= self.resume_poll(now, tx);
        changed |= self.palette_search_poll(now, tx);
        changed |= self.resume_picker_poll(now, tx);
        if let Some((feedback, deadline)) = &mut self.shell.feedback {
            let until = *deadline.get_or_insert(now + feedback.seconds());
            if now >= until {
                self.shell.feedback = None;
                changed = true;
            } else {
                tx.wake_after(std::time::Duration::from_secs_f64(until - now));
            }
        }
        if let Some(call) = self.bot_voice()
            && (self.tab != Tab::Bots || self.bots.selected_bot_id.as_deref() != Some(&call.bot_id))
        {
            self.end_bot_voice();
            changed = true;
        }
        changed |= self.settings_left_behind();
        changed |= self.follow_session_context();
        self.settings_updates_poll(now, tx);
        self.ui_build_poll(tx);
        changed |= self.settings_usage_poll(now, tx);
        changed |= self.access_poll(tx);
        changed |= self.mcp_poll(now, tx);
        self.usage_telemetry_poll(now, tx);
        changed |= self.browser_poll(now, tx);
        changed |= self.follow_terminal_output();
        changed |= self.pins_poll(now, tx);
        changed |= self.sidebar_status_poll(now, tx);
        changed |= self.onboarding_poll(now, tx);
        changed |= self.terminal_capture_poll(now, tx);
        changed |= self.secrets_follow();
        changed |= self.bots_poll(now, tx);
        changed |= self.settings_bots_poll(now, tx);
        changed |= self.task_drawer_poll(now, tx);
        changed |= self.routines_poll(now, tx);
        changed |= self.handoff_poll(now, tx);
        changed |= self.handoff_poll(now, tx);
        if let Some(delay) = self.pending_reconnect_after_s.take() {
            let deadline = now + delay;
            self.pending_reconnect_at = Some(deadline);
            tx.wake_after(std::time::Duration::from_secs_f64(delay));
        }
        if let Some(deadline) = self.pending_reconnect_at {
            if now >= deadline {
                self.pending_reconnect_at = None;
                if let Some(net) = &self.net {
                    net.send(NetCommand::Reconnect);
                    self.conn = ConnState::Connecting;
                    self.conn_detail = "Reconnecting...".into();
                    changed = true;
                    self.reconnect_attempts = self.reconnect_attempts.saturating_add(1);
                }
            } else {
                tx.wake_after(std::time::Duration::from_secs_f64((deadline - now).max(0.05)));
            }
        }
        // Try again if a browser's attempt neither connects nor fails. The native client
        // gives up on its own.
        #[cfg(target_arch = "wasm32")]
        if self.conn == ConnState::Connecting
            && self.net.is_some()
            && self.pending_reconnect_at.is_none()
        {
            self.pending_reconnect_at = Some(now + RECONNECT_STUCK_S);
            tx.wake_after(std::time::Duration::from_secs_f64(RECONNECT_STUCK_S));
        }
        changed |= self.waiting_poll(now, tx);
        changed |= self.palette_timers_poll(tx);
        changed
    }

    /// A short drop recovers by itself, so it is only mentioned once it lasts.
    pub(crate) fn waiting_poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        let shown = self.waiting_notice;
        if self.waiting() {
            let left = *self.waiting_since.get_or_insert(now) + WAITING_NOTICE_S - now;
            self.waiting_notice = left <= 0.0;
            if left > 0.0 {
                tx.wake_after(std::time::Duration::from_secs_f64(left));
            }
        } else {
            self.waiting_since = None;
            self.waiting_notice = false;
        }
        self.waiting_notice != shown
    }

    fn apply_layout_change(&mut self) {
        let Some(phone) = self.startup.phone.get() else {
            return;
        };
        if self.startup.applied_layout.replace(phone) == Some(phone) {
            return;
        }
        if self.passive_library() {
            self.release_visible_agent();
        } else if self.conn == ConnState::Live
            && self.startup.ready
            && self.tab == Tab::Conversation
            && let (Some(net), Some(id)) =
                (self.net.clone(), self.active_agent_process_id().map(str::to_owned))
        {
            self.fetch_and_subscribe_agent(net, &id);
        }
    }

    fn passive_library(&self) -> bool {
        self.startup
            .phone
            .get()
            .unwrap_or(cfg!(target_os = "android"))
            // The phone's Bots tab hides the agent thread as fully as the library does.
            && (self.mobile_screen == MobileScreen::Home || self.tab == Tab::Bots)
    }

    fn release_visible_agent(&mut self) {
        #[cfg(target_os = "android")]
        self.checkpoint();
        self.unsubscribe_agent();
        self.conversation.subscription.clear();
        self.conversation_read = self.conversation_read.wrapping_add(1);
        self.conversation.reset_read();
        self.conversation.observing = true;
        self.conversation_loading = false;
    }

    pub(crate) fn show_mobile_library(&mut self) {
        self.mobile_screen = MobileScreen::Home;
        if self.passive_library() && self.subscribed_agent_process.is_some() {
            self.release_visible_agent();
        }
        self.mcp_app_sync_web_overlays();
    }

    pub fn open_mobile_home(&mut self) {
        // The editor unmounts before Rune can write its blur back to the draft.
        self.composer.focused = false;
        self.end_bot_voice();
        self.show_mobile_library();
        if self.tab == Tab::Sandboxes {
            self.sandboxes.dashboard.loaded = false;
        }
        #[cfg(target_os = "android")]
        self.save_location();
        self.drawer_open = false;
        self.project_menu_open = false;
        if self.shell.mobile_section != MobileSection::Context {
            self.shell.mobile_section = MobileSection::Threads;
        }
        crate::history::sync_home();
    }

    fn restore_location(&mut self, location: crate::history::Location) {
        if !self.projects.iter().any(|p| p.id == location.project) {
            return;
        }
        let saved = location.session.is_some();
        let mut session = location.session.filter(|id| {
            self.hold_workspace_run(id)
                || self.sessions.iter().any(|s| s.id == *id && s.project_id == location.project)
        });
        // The agent stopped while the app was closed, so do as if it had stopped on screen.
        let run_ended = location.workspace_run && session.is_none();
        if saved && session.is_none() {
            session = self.default_session(&location.project);
        }
        self.mobile_screen = location.screen;
        if self.passive_library() {
            self.release_visible_agent();
        }
        if self.tab != Tab::Conversation {
            self.invalidate_attachment_picker();
        }
        self.tab = Tab::Conversation;
        if self.selected_project_id.as_ref() == Some(&location.project) {
            self.switch_session(session);
            self.ensure_session_context_loaded();
        } else {
            self.bind_project(&location.project, session);
        }
        self.shell.mobile_section = location.section;

        self.nav.sidebar.all_agents = location.all;
        self.context.page = location.page;
        if let Some(id) = location.bot.filter(|id| self.bots.bots.iter().any(|b| b.id == *id)) {
            self.bots.switch_recipient(Some(id));
        }
        if let Some(id) = location.pty.filter(|id| {
            self.processes
                .iter()
                .any(|p| p.project_id == location.project && p.pty_process_id == *id)
        }) {
            self.bind_pty(&id);
        }
        if let Some(id) = location.worktree.filter(|id| {
            self.worktrees.iter().any(|w| w.project_id == location.project && w.id == *id)
        }) {
            self.bind_worktree(&id);
        }
        self.open_tab(location.tab);
        if run_ended {
            self.leave_ended_run();
        }
        if location.tab == Tab::ProjectPages
            && let Some(id) = location.record
        {
            self.open_project_record(&id, None);
        }
    }

    pub fn handle_browser_popstate(&mut self) {
        // Back can unmount the editor before Rune commits the words being dictated into it.
        self.composer.finish_composition();
        self.bots.composer.finish_composition();
        self.shell.launch_prompt.finish_composition();
        // Back on a phone closes the automation form, then the open automation, before it
        // leaves the page. The entry it used up is put back for the next one.
        if self.startup.phone.get() == Some(true)
            && self.mobile_screen == MobileScreen::Detail
            && self.routines_step_back()
        {
            crate::history::push_detail();
            return;
        }
        if let Some(location) = crate::history::read_location() {
            self.restore_location(location);
            return;
        }
        if self.shell.bot_picker_open {
            self.shell.bot_picker_open = false;
        } else if self.project_menu_open {
            self.project_menu_open = false;
        } else if self.mobile_screen == MobileScreen::Detail {
            self.show_mobile_library();
            self.drawer_open = false;
            self.project_menu_open = false;
            if self.shell.mobile_section != MobileSection::Context {
                self.shell.mobile_section = MobileSection::Threads;
            }
        }
    }

    pub(crate) fn enter_mobile_detail(&mut self) {
        if self.mobile_screen == MobileScreen::Home {
            self.mobile_screen = MobileScreen::Detail;
            crate::history::push_detail();
        }
    }

    pub fn open_tab(&mut self, tab: Tab) {
        if tab != self.tab {
            self.invalidate_attachment_picker();
        }
        if tab.is_standalone() && !self.tab.is_standalone() {
            self.shell.last_workbench_tab = self.tab;
        }
        if self.tab == Tab::Feed && tab != Tab::Feed {
            self.leave_feed();
        }
        if tab == Tab::Terminal {
            // One terminal surface at a time: the full page replaces the drawer.
            self.shell.terminal_drawer_open = false;
        }
        let prev_tab = self.tab;
        if (self.tab == Tab::Settings) != (tab == Tab::Settings) {
            // Settings opens on this host; a paired host's MCP servers don't outlive the page.
            self.settings_on_leave();
        }
        self.tab = tab;
        self.context.bot_records = false;
        self.context.run_records = false;
        self.sync_gallery();
        self.shell.notification_tray_open = false;
        match tab {
            Tab::Diff => self.ensure_diff_loaded(),
            Tab::Terminal => self.ensure_terminal_subscribed(),
            Tab::Bots => {
                self.ensure_bots_loaded();
                self.bots_ensure_conversation();
            }
            Tab::Conversation => {
                if let (Some(net), Some(proc_id)) =
                    (self.net.clone(), self.active_agent_process_id().map(str::to_owned))
                    && self.conn == ConnState::Live
                {
                    self.fetch_and_subscribe_agent(net, &proc_id);
                }
            }
            Tab::ProjectPages => self.open_context_page(),
            Tab::NewConversation => {}
            Tab::Settings => self.ensure_settings_loaded(),
            Tab::Routines => self.ensure_routines_loaded(),
            Tab::Usage => self.ensure_usage_loaded(),
            Tab::Sandboxes => self.enter_sandboxes_dashboard(prev_tab != Tab::Sandboxes),
            Tab::Feed => self.open_feed(),
        }
        if matches!(tab, Tab::Conversation | Tab::NewConversation) {
            self.ensure_mention_host_data();
        }
    }

    pub fn open_mobile_tab(&mut self, tab: Tab) {
        self.enter_mobile_detail();
        self.open_tab(tab);
        self.drawer_open = false;
        self.project_menu_open = false;
    }

    pub fn toggle_row_expanded(&mut self, key: &str) {
        if !self.expanded_rows.remove(key) {
            self.expanded_rows.insert(key.to_owned());
        }
    }

    pub fn select_project(&mut self, project_id: &str) {
        let session =
            self.sessions.iter().find(|s| s.project_id == project_id).map(|s| s.id.clone());
        self.bind_project(project_id, session);
        #[cfg(target_os = "android")]
        self.save_location();
    }

    fn bind_project(&mut self, project_id: &str, session: Option<String>) {
        if self.selected_project_id.as_deref() != Some(project_id) {
            self.invalidate_attachment_picker();
            if let Some(previous) = &self.selected_project_id {
                self.shell.launch_prompt.finish_composition();
                self.shell
                    .launch_drafts
                    .insert(previous.clone(), std::mem::take(&mut self.shell.launch_prompt));
            }
            self.shell.launch_prompt =
                self.shell.launch_drafts.remove(project_id).unwrap_or_default();
            self.shell.launch_worktree = None;
            self.shell.launch_target = None;
            self.shell.launch_target_combo.close();
            self.shell.launch_error = None;
            self.sandboxes.reset_launch_choice();
        }
        self.selected_project_id = Some(project_id.to_owned());
        self.drawer_open = false;
        self.project_menu_open = false;
        self.shell.project_combo.close();
        self.switch_session(session);
        if self.tab == Tab::Conversation
            && let Some(id) = self.selected_session_id.clone()
        {
            self.bind_session(&id);
        }
        if let Some(pty_id) = self
            .processes
            .iter()
            .find(|p| p.project_id == project_id && !p.pty_process_id.is_empty())
            .map(|p| p.pty_process_id.clone())
        {
            self.bind_pty(&pty_id);
        } else {
            self.release_terminal();
            self.selected_pty_id = None;
            self.clear_terminal();
        }
        if let Some(wt_id) =
            self.worktrees.iter().find(|w| w.project_id == project_id).map(|w| w.id.clone())
        {
            self.bind_worktree(&wt_id);
        } else {
            self.selected_worktree_id = None;
            self.reset_diff();
        }
        self.context_on_project_changed();
        self.sync_gallery();
        if self.tab == Tab::ProjectPages {
            self.ensure_context_loaded();
        }
        self.ensure_mention_host_data();
    }

    pub fn select_session(&mut self, session_id: &str) {
        // Selecting the owner again skips the usual session switch.
        if self.conversation.native_agent.is_some() {
            self.close_task();
        }
        self.shell.selection_epoch = self.shell.selection_epoch.wrapping_add(1);
        if self.tab != Tab::Conversation {
            self.invalidate_attachment_picker();
        }
        self.drawer_open = false;
        self.project_menu_open = false;
        if self.tab == Tab::Feed {
            self.leave_feed();
        }
        self.tab = Tab::Conversation;
        self.sync_gallery();
        let workspace_run = self.hold_workspace_run(session_id);
        let Some(project) =
            self.sessions.iter().find(|s| s.id == session_id).map(|s| s.project_id.clone())
        else {
            return;
        };
        self.enter_mobile_detail();
        if !workspace_run && self.selected_project_id.as_ref() != Some(&project) {
            self.bind_project(&project, Some(session_id.to_owned()));
        } else {
            self.bind_session(session_id);
        }
        // The conversation header shows worktree/link/todo/scratchpad chips at rest, so load
        // the session context whether or not the sidebar is open (`ContextHeader.vue:161-171`).
        self.ensure_session_context_loaded();
        #[cfg(target_os = "android")]
        self.save_location();
    }

    fn bind_session(&mut self, session_id: &str) {
        self.switch_session(Some(session_id.to_owned()));

        let proc_id =
            self.sessions.iter().find(|s| s.id == session_id).map(|s| s.process_id.clone());

        if let (Some(net), Some(proc_id)) = (self.net.clone(), proc_id)
            && !proc_id.is_empty()
            && self.conn == ConnState::Live
        {
            self.fetch_and_subscribe_agent(net, &proc_id);
        }
    }

    pub fn select_pty(&mut self, pty_id: &str) {
        self.drawer_open = false;
        self.project_menu_open = false;
        if self.tab != Tab::Terminal {
            self.invalidate_attachment_picker();
        }
        self.tab = Tab::Terminal;
        self.shell.terminal_drawer_open = false;
        self.bind_pty(pty_id);
        self.enter_mobile_detail();
    }

    /// Bind the drawer's terminal and subscribe it while the current page stays put.
    fn bind_drawer_pty(&mut self, pty_id: &str) {
        self.bind_pty(pty_id);
        self.ensure_terminal_subscribed();
    }

    fn clear_terminal(&mut self) {
        self.terminal = Terminal::new("", self.terminal.screen.size());
    }

    fn bind_pty(&mut self, pty_id: &str) {
        let changed = self.selected_pty_id.as_deref() != Some(pty_id);
        if changed {
            self.swap_selected_terminal(pty_id);
        }
        if self.tab == Tab::Terminal {
            self.ensure_terminal_subscribed();
        }
    }

    pub fn select_worktree(&mut self, worktree_id: &str) {
        self.drawer_open = false;
        self.project_menu_open = false;
        if self.tab != Tab::Diff {
            self.invalidate_attachment_picker();
        }
        self.tab = Tab::Diff;
        self.bind_worktree(worktree_id);
        self.enter_mobile_detail();
    }

    fn bind_worktree(&mut self, worktree_id: &str) {
        let changed = self.selected_worktree_id.as_deref() != Some(worktree_id);
        self.selected_worktree_id = Some(worktree_id.to_owned());
        if changed {
            self.reset_diff();
        }
        if self.tab == Tab::Diff {
            self.ensure_diff_loaded();
        }
    }

    pub fn submit_sign_in(&mut self) {
        let pw = self.password.text.clone();
        if pw.is_empty() {
            self.auth_error = Some("Enter password".into());
            return;
        }
        self.auth_error = None;
        if let Some(net) = &self.net {
            net.send(NetCommand::SignIn { password: pw });
        }
    }

    /// Quit stopped the server. The desktop window that asked closes, as quitting an app does;
    /// anywhere else a page says so until the server is back.
    fn application_stopped(&mut self, tx: &mut rune::Tx) {
        let asked = std::mem::replace(&mut self.quit, Quit::Stopped) == Quit::Stopping;
        if asked && cfg!(not(any(target_arch = "wasm32", target_os = "android"))) {
            tx.quit();
        }
    }

    pub fn reconnect(&mut self) {
        if let Some(net) = &self.net {
            net.block_writes(true);
            self.conn = ConnState::Connecting;
            self.conn_detail = "Reconnecting...".into();
            net.send(NetCommand::Reconnect);
        }
    }

    pub fn active_project(&self) -> Option<&ProjectEntry> {
        self.selected_project_id
            .as_ref()
            .and_then(|id| self.projects.iter().find(|p| &p.id == id))
            .or_else(|| {
                if self.waiting_for_peer() {
                    None
                } else {
                    self.projects.first()
                }
            })
    }

    pub fn project_snoozed(&self, id: &str) -> bool {
        self.shell
            .project_snoozes
            .get(id)
            .and_then(|until| until.parse::<jiff::Timestamp>().ok())
            .is_some_and(|until| until.as_second() > routines::now_secs())
    }

    pub fn active_session(&self) -> Option<&SessionEntry> {
        if self.conversation.missing_peer.is_some() {
            return None;
        }
        let id = self.selected_session_id.as_ref()?;
        self.sessions.iter().find(|s| &s.id == id && self.in_view_scope(s))
    }

    /// Whether an agent can show in the selected project: it belongs there, or to no project.
    fn in_view_scope(&self, s: &SessionEntry) -> bool {
        Some(&s.project_id) == self.selected_project_id.as_ref()
            || self.workspace_run.as_ref() == Some(&s.id)
    }

    /// The open agent, when it is an automation's that belongs to no project.
    pub fn open_workspace_run(&self) -> Option<&SessionEntry> {
        self.active_session().filter(|s| self.workspace_run.as_ref() == Some(&s.id))
    }

    /// Lists the agent of an automation that belongs to no project, so it can open. Returns
    /// whether `session_id` is one.
    fn hold_workspace_run(&mut self, session_id: &str) -> bool {
        if self.workspace_run.as_deref() == Some(session_id) {
            return true;
        }
        let Some(run) = self.held_workspace_run(|s| s.id == session_id) else {
            return false;
        };
        // Leaving this agent, or opening another, takes it off the list again.
        self.drop_workspace_run();
        self.workspace_run = Some(run.id.clone());
        self.sessions.push(run);
        true
    }

    fn drop_workspace_run(&mut self) {
        if let Some(id) = self.workspace_run.take() {
            self.sessions.retain(|s| s.id != id);
        }
    }

    /// A stopped run's report says how it went; another agent must not take its place.
    fn leave_ended_run(&mut self) {
        let phone_home =
            self.startup.phone.get() == Some(true) && self.mobile_screen == MobileScreen::Home;
        if self.tab == Tab::Conversation && !phone_home {
            self.open_tab(Tab::Routines);
        }
    }

    /// The agent to show in a project when none is chosen: a running one if there is one.
    fn default_session(&self, project_id: &str) -> Option<String> {
        let mut sessions = self.sessions.iter().filter(|s| s.project_id == project_id);
        let first = sessions.clone().next();
        sessions.find(|s| s.status == "running").or(first).map(|s| s.id.clone())
    }

    fn held_workspace_run(
        &self,
        matches: impl Fn(&patterm_protocol::workbench::SessionDto) -> bool,
    ) -> Option<SessionEntry> {
        workbench::workspace_run(&self.held_workbench.as_ref()?.snapshot, matches)
    }

    /// The session of an agent this window can open, by its process.
    pub(crate) fn session_for_process(&self, process_id: &str) -> Option<String> {
        self.sessions
            .iter()
            .find(|s| s.process_id == process_id)
            .map(|s| s.id.clone())
            .or_else(|| {
                self.held_workspace_run(|s| s.process_id.as_deref() == Some(process_id))
                    .map(|s| s.id)
            })
    }

    pub(crate) fn can_open_session(&self, session_id: &str) -> bool {
        self.sessions.iter().any(|s| s.id == session_id)
            || self.held_workspace_run(|s| s.id == session_id).is_some()
    }

    pub fn active_agent_process_id(&self) -> Option<&str> {
        self.active_session().map(|s| s.process_id.as_str()).filter(|id| !id.is_empty())
    }

    /// The project's workbench context revision, or 0 before the first snapshot.
    pub(crate) fn workbench_context_revision(&self, project_id: &str) -> u64 {
        self.held_workbench
            .as_ref()
            .and_then(|held| {
                held.snapshot.projects.iter().find(|pw| pw.project.project.id == project_id)
            })
            .map(|pw| pw.project.context_revision.max(0) as u64)
            .unwrap_or(0)
    }

    /// The last refresh failed, and another is on its way.
    pub fn workbench_retrying(&self) -> bool {
        self.conn == ConnState::Live && self.workbench_failures > 0
    }

    /// Refreshes are failing and there is no earlier workspace to work from. With one, only
    /// the lists can be out of date, and the server still checks every write.
    pub fn workbench_missing(&self) -> bool {
        self.workbench_retrying() && self.held_workbench.is_none()
    }

    fn workbench_read_failed(&mut self) {
        self.workbench_failures = self.workbench_failures.saturating_add(1);
        if self.workbench_missing() {
            if let Some(net) = &self.net {
                net.block_writes(true);
            }
        } else {
            self.finish_workbench_rebind();
        }
    }

    /// Tell the user that something they did was refused, with the server's reason if it
    /// gave one.
    fn action_failed(&mut self, error: Option<String>, fallback: &str) {
        let message = error.unwrap_or_else(|| fallback.to_owned());
        self.shell.feedback = Some((shell::Feedback::ActionFailed(message), None));
    }

    fn request_workbench_sync(&mut self, force_full: bool) {
        if self.workbench_fetch_in_flight {
            self.workbench_fetch_dirty = true;
            return;
        }
        let Some(net) = &self.net else { return };
        let catchup = self
            .held_workbench
            .as_ref()
            .filter(|_| !force_full)
            .map(HeldWorkbench::catchup_path);
        self.workbench_fetch_full = catchup.is_none();
        let path = catchup.unwrap_or_else(|| "/api/workbench".to_owned());
        self.workbench_generation = self.workbench_generation.wrapping_add(1);
        self.workbench_fetch_in_flight = true;
        self.workbench_fetch_dirty = false;
        net.send(NetCommand::HttpGet {
            id: format!("workbench:{}", self.workbench_generation),
            path,
        });
    }

    pub fn on_net_event(&mut self, ev: NetEvent, tx: &mut rune::Tx) {
        match ev {
            #[cfg(target_os = "android")]
            NetEvent::ProjectPreview(rows) => {
                if !self.startup.ready
                    && matches!(self.conn, ConnState::Connecting | ConnState::Disconnected)
                {
                    self.startup.projects = rows;
                }
            }
            #[cfg(target_os = "android")]
            NetEvent::SavedLibrary { threads, reader } => {
                if !self.startup.ready && !self.startup.revoked {
                    self.startup.threads = threads;
                    self.startup.reader = Some(reader);
                }
            }
            #[cfg(target_os = "android")]
            NetEvent::SavedExcerpt(thread, rows) => {
                if self.startup.reader.is_some() && self.startup.opened.as_ref() == Some(&thread) {
                    self.startup.excerpt = rows;
                }
            }
            #[cfg(target_os = "android")]
            NetEvent::CacheReady(generation) => {
                if self.conn == ConnState::Live {
                    self.checkpoints_lost();
                    self.startup.generation = generation;
                    self.startup.prefetch = crate::android::prefetch(-1);
                    if !self.startup.ready {
                        self.cache_request("location".into(), None);
                        if self.startup.reader.is_none() {
                            self.cache_request("workspace-v2".into(), None);
                        }
                    }
                }
            }
            #[cfg(target_os = "android")]
            NetEvent::Cached {
                generation,
                key,
                json,
            } => self.apply_cached(generation, key, json),
            #[cfg(target_os = "android")]
            NetEvent::CacheSaved { seq, ok } => self.checkpoint_settled(seq, ok),
            NetEvent::AuthRequired { detail } => {
                if let Some(net) = &self.net {
                    net.block_writes(true);
                }
                self.invalidate_attachment_picker();
                self.link_menu = None;
                self.clear_pending_closes();
                self.palette_on_disconnect();
                self.mcp_on_disconnect();
                self.figures.reset();
                self.startup = PhoneStartup::default();
                #[cfg(target_os = "android")]
                {
                    self.startup.revoked = true;
                }
                self.held_workbench = None;
                self.workbench_failures = 0;
                self.retry_at = None;
                self.workbench_rebind = false;
                self.location_ready = false;
                self.notifications_on_disconnect();
                self.import_notices_on_disconnect();
                {
                    self.warm = Default::default();
                }
                self.end_bot_voice();
                self.close_project_action();
                self.sidebar_on_disconnect();
                self.shell.waking.clear();
                self.shell.wake_error = None;
                self.resume_on_disconnect();
                self.gallery = gallery::Gallery::default();
                self.browser_on_disconnect();
                self.secrets_on_disconnect();
                self.routines_on_disconnect();
                self.media = self.media.emptied();
                self.conversation.older = Default::default();
                self.mark_delivery_interrupted();
                #[cfg(target_arch = "wasm32")]
                self.clear_tab_previews();
                self.previews.clear();
                self.conversation.snapshot_owner = None;
                self.wire = wire::Windows::default();
                self.context_invalidate();
                self.reset_mention_presets();
                // A retry now would take the sign-in form away.
                self.pending_reconnect_at = None;
                self.pending_reconnect_after_s = None;
                self.quit = Quit::No;
                self.conn = ConnState::AuthRequired;
                self.conn_detail = if detail.is_empty() {
                    "Sign in required".into()
                } else {
                    detail
                };
            }
            NetEvent::Connected => {
                if let Some(net) = &self.net {
                    net.block_writes(false);
                }
                self.startup.licences = false;
                self.clear_pending_closes();
                self.quit = Quit::No;
                self.conn = ConnState::Live;
                self.conn_detail = "Connected".into();
                self.auth_error = None;
                self.pending_reconnect_at = None;
                self.pending_reconnect_after_s = None;
                self.reconnect_attempts = 0;
                self.subscribed_agent_process = None;
                self.terminals_disconnected();
                self.diff_loaded_for = None;
                self.workbench_fetch_in_flight = false;
                self.workbench_fetch_dirty = false;
                if !self.live_hydrated {
                    self.clear_demo_state_for_live();
                }
                self.terminal_controlling = false;
                self.terminal_shared = false;
                self.conversation.observing = true;
                self.context_invalidate();
                self.workbench_failures = 0;
                self.retry_at = None;
                self.workbench_rebind = true;
                self.hosts_requested = false;
                self.hosts_changed = false;
                self.reset_mention_presets();
                self.figures.reset();
                self.request_workbench_sync(false);
                self.settings_on_connected();
                self.ui_build_on_connected();
                self.ensure_mention_host_data();
                self.bots_on_connected();
                self.onboarding_on_connected();
                self.routines.loaded = false;
                self.usage.loaded_days = None;
                match self.tab {
                    Tab::Routines => self.ensure_routines_loaded(),
                    Tab::Usage => self.ensure_usage_loaded(),
                    _ => {}
                }
                self.feed_on_connected();
                self.request_notifications();
                self.browser_on_connected();
                self.sandboxes_on_connected();
                self.sandboxes_dashboard_on_connected();
                self.read_secrets();
                self.restart_project_folders();
            }
            NetEvent::Disconnected { reason } => {
                if let Some(net) = &self.net {
                    net.block_writes(true);
                }
                if self.conn == ConnState::AuthRequired {
                    return;
                }
                if self.quit == Quit::Stopping {
                    // Whether it finished isn't known. The server says once it has.
                    self.quit = Quit::No;
                }
                self.invalidate_attachment_picker();
                self.clear_pending_closes();
                self.notifications_on_disconnect();
                self.warm.suspend();
                self.link_menu = None;
                #[cfg(target_os = "android")]
                {
                    self.startup.generation = 0;
                    self.startup.location = None;
                    if self.startup.reader.is_none() {
                        self.startup.threads.clear();
                        self.startup.close_saved();
                    }
                }
                self.end_bot_voice();
                self.close_project_action();
                self.palette_on_disconnect();
                self.mcp_on_disconnect();
                self.figures.reset();
                self.sidebar_on_disconnect();
                self.shell.waking.clear();
                self.shell.wake_error = None;
                self.resume_on_disconnect();
                self.gallery = gallery::Gallery::default();
                self.browser_on_disconnect();
                self.secrets_on_disconnect();
                self.routines_on_disconnect();
                self.media.disconnect();
                // The next snapshot invalidates previous pages if its epoch changed.
                self.conversation.older.pending = None;
                self.mark_delivery_interrupted();
                self.conversation_read = self.conversation_read.wrapping_add(1);
                self.terminal_controlling = false;
                self.terminal_shared = false;
                self.conversation.observing = true;
                self.conn = ConnState::Disconnected;
                self.conn_detail = reason;
                self.subscribed_agent_process = None;
                self.terminals_disconnected();
                self.workbench_fetch_in_flight = false;
                self.workbench_fetch_dirty = false;
                self.workbench_failures = 0;
                self.retry_at = None;
                self.workbench_rebind = false;
                // The socket took any in-flight read with it; a stuck read would park refreshes.
                self.conversation.reset_read();
                // Native HTTP jobs die with the socket. Release their loading
                // gates before Connected asks the visible panes to rebind.
                self.usage.loading = false;
                // Replies still owed by the old connection never reach the usage page.
                self.usage.host.refence();
                self.settings_usage_on_disconnect();
                self.sandboxes.fetching_workspaces.clear();
                self.sandboxes_dashboard_on_disconnected();
                // The hosts read died with the socket; the next page entry reads them again.
                self.hosts_requested = false;
                self.hosts_changed = false;
                self.reset_mention_presets();
                self.host_edit_on_disconnect();
                self.routines.loading = false;
                self.bots.loading = false;
                self.bots.work_log_loading = false;
                self.diff_loading = false;
                self.nav.palette.loading = false;
                self.context.history_loading = false;
                self.context.history_rows_loading = false;
                self.context.session_loading = false;
                #[cfg(target_arch = "wasm32")]
                {
                    self.intent = preview::Intent::default();
                    let delay = (0.25 * 2_f64.powi(self.reconnect_attempts.min(5) as i32)).min(5.0);
                    self.pending_reconnect_at = None;
                    self.pending_reconnect_after_s = Some(delay);
                    tx.wake_after(std::time::Duration::from_secs_f64(delay));
                }
                #[cfg(not(target_arch = "wasm32"))]
                let _ = tx;
            }
            NetEvent::RpcReply {
                id,
                ok,
                result,
                error,
            } => {
                if id.starts_with("handoff:") {
                    self.on_handoff_reply(&id, ok, result, error);
                    return;
                }
                if id.starts_with("usage_telemetry:") {
                    self.usage_telemetry_on_reply(&id, ok, result, error);
                    return;
                }
                if self.import_notices_on_reply(&id, ok, result.as_ref()) {
                    return;
                }
                if id.starts_with("figure:") {
                    self.figures_on_reply(&id, ok, result, error);
                    return;
                }
                if id.starts_with("preview:warm:") {
                    self.warm_reply(&id, result.filter(|_| ok));
                    return;
                }
                #[cfg(target_arch = "wasm32")]
                if id.starts_with("preview:") {
                    self.complete_intent(&id, result.filter(|_| ok));
                    return;
                }
                if let Some(seq) = id.strip_prefix("term_move:") {
                    self.on_terminal_reply(seq, Self::terminal_move_settled);
                    return;
                }
                if let Some(token) = id.strip_prefix("interaction:") {
                    self.interaction_reply(token, ok, error);
                    return;
                }
                if let Some(request) = id.strip_prefix("older:") {
                    self.older_reply(request, result.filter(|_| ok), error);
                    tx.instant();
                    return;
                }
                if let Some(key) = id.strip_prefix("task_output:") {
                    self.task_output_reply(key, result.filter(|_| ok), error);
                    return;
                }
                if let Some(key) = id.strip_prefix("conv:") {
                    let Some((serial, process)) = key.split_once(':') else {
                        return;
                    };
                    if serial.parse().ok() != Some(self.conversation_read)
                        || self.active_agent_process_id() != Some(process)
                        || self.conn != ConnState::Live
                    {
                        return;
                    }
                    self.conversation.reading = false;
                    if let Some(conv) = result
                        .filter(|_| ok)
                        .and_then(|v| serde_json::from_value::<AgentConversation>(v).ok())
                        .filter(|conv| conv.process_id == process)
                    {
                        self.receive_window(conv, None, tx);
                        return;
                    } else {
                        self.conversation_read_failed(
                            error.unwrap_or_else(|| "Conversation unavailable".into()),
                        );
                    }
                    self.finish_conversation_read();
                    return;
                }
                if let Some(key) = id.strip_prefix("agent_sub:") {
                    if key != self.conversation.subscription || self.conn != ConnState::Live {
                        return;
                    }
                    let sub = result.filter(|_| ok).and_then(|v| {
                        serde_json::from_value::<patterm_protocol::agents::AgentSubscribed>(v).ok()
                    });
                    self.conversation.reading = false;
                    if let Some(mut sub) = sub {
                        let wake_error = sub.wake_error.take();
                        if !self.conversation.control_seen {
                            self.conversation.observing = !sub.controlling;
                        }
                        let process = self.active_agent_process_id().map(str::to_owned);
                        if let Some(conv) = process.and_then(|id| self.wire.restore(&id, sub)) {
                            self.receive_window(conv, wake_error, tx);
                        } else {
                            // Legacy servers, paired agents, evictions and oversized payloads.
                            self.refresh_conversation();
                        }
                    } else {
                        self.subscribed_agent_process = None;
                        self.conversation.observing = true;
                        self.conversation_read_failed(
                            error.unwrap_or_else(|| "Subscription failed".into()),
                        );
                    }
                    return;
                }
                if let Some(key) = id.strip_prefix("agent_claim:") {
                    // The server publishes the owner before acknowledging a claim. A later
                    // owner change can already have superseded the acknowledgement.
                    if !ok && key == self.conversation.subscription && self.conn == ConnState::Live
                    {
                        self.action_failed(error, "Could not take control");
                    }
                    return;
                }
                if id == "__sign_in" {
                    if ok {
                        self.auth_error = None;
                        self.password = TextEdit::new("");
                        self.conn = ConnState::Connecting;
                        self.conn_detail = "Signed in".into();
                    } else {
                        self.invalidate_attachment_picker();
                        self.previews.clear();
                        self.conn = ConnState::AuthRequired;
                        self.auth_error = Some(error.unwrap_or_else(|| "Sign-in failed".into()));
                    }
                    return;
                }
                if id.starts_with("secrets:") {
                    self.secrets_on_net_reply(&id, ok, result, error);
                    return;
                }
                if id.starts_with("onboarding:") {
                    self.onboarding_on_net_reply(&id, ok, result);
                    return;
                }
                if id.starts_with("browser:") {
                    self.browser_on_net_reply(&id, ok, result, error);
                    return;
                }
                if id == "launch_sandbox_agent" {
                    self.on_sandbox_launch_reply(ok, result, error);
                    return;
                }
                if id.starts_with("sandbox_dash:") {
                    self.on_sandbox_dashboard_reply(&id, ok, result, error);
                    return;
                }
                if id.starts_with("sandbox:") {
                    self.on_sandbox_reply(&id, ok, result, error);
                    return;
                }
                if id.starts_with("mention_presets:") {
                    self.on_mention_presets_reply(&id, ok, result, error);
                    return;
                }
                if let Some(seq) = id.strip_prefix(ui_build::READ_ID) {
                    self.ui_build_on_reply(seq, ok, result);
                    return;
                }
                if id.starts_with("settings:") {
                    let hosts = matches!(id.as_str(), "settings:hosts" | "settings:unpair");
                    self.settings_on_net_reply(&id, ok, result, error);
                    if hosts {
                        self.hosts_on_reply();
                    }
                    self.mcp_flush_actions(tx);
                    return;
                }
                if id.starts_with("bot_") || id.starts_with("voice_") {
                    self.bots_on_net_reply(&id, ok, result, error);
                    return;
                }
                if let Some(token) = id.strip_prefix("term_upload:") {
                    self.on_terminal_upload(token, result.filter(|_| ok), error);
                    return;
                }
                if let Some(attachment) = id.strip_prefix("upload:") {
                    self.on_upload_reply(attachment, ok, result, error);
                    return;
                }
                if let Some(serial) = id.strip_prefix("workbench:") {
                    if serial.parse().ok() != Some(self.workbench_generation) {
                        return;
                    }
                    if self.conn != ConnState::Live {
                        return;
                    }
                    self.workbench_fetch_in_flight = false;
                    let full = std::mem::take(&mut self.workbench_fetch_full);
                    let read = result
                        .filter(|_| ok)
                        .and_then(|val| serde_json::from_value::<WorkbenchRead>(val).ok());
                    let Some(read) = read else {
                        if !full {
                            // A failed catch-up falls back to one full read.
                            self.request_workbench_sync(true);
                            return;
                        }
                        self.workbench_read_failed();
                        return;
                    };
                    let (changed, needs_resync) =
                        workbench::apply_read(&mut self.held_workbench, read);
                    if needs_resync {
                        if !full {
                            self.request_workbench_sync(true);
                        } else {
                            self.workbench_read_failed();
                        }
                        return;
                    }
                    self.workbench_rebind |= self.workbench_failures > 0;
                    if let Some(net) = &self.net {
                        net.block_writes(false);
                    }
                    self.workbench_failures = 0;
                    self.retry_at = None;
                    if changed {
                        self.sync_from_held_workbench();
                    } else {
                        // A Current reply still advances the post-ack generation; let an
                        // acknowledged rename settle from an authoritative snapshot it pins.
                        self.palette_reconcile_renames();
                    }
                    self.finish_workbench_rebind();
                    if self.workbench_fetch_dirty && self.conn == ConnState::Live {
                        self.request_workbench_sync(false);
                    }
                    return;
                }
                if id.starts_with(resume::RESUME_REQUEST_PREFIX) {
                    self.resume_on_reply(&id, ok, result, error);
                    return;
                }
                if id.starts_with("paired_command:") {
                    self.paired_command_reply(&id, ok, result, error);
                    return;
                }
                if id.starts_with(shell::SIDEBAR_ACTION_ID) {
                    self.sidebar_action_on_reply(&id, ok, result, error);
                    return;
                }
                if id.starts_with(palette::PALETTE_SEARCH_ID) {
                    self.palette_search_on_reply(&id, ok, result);
                    return;
                }
                if id == palette::PALETTE_QUIT_ID {
                    if ok {
                        self.application_stopped(tx);
                    } else if self.quit == Quit::Stopping {
                        self.quit = Quit::No;
                        self.action_failed(error, "Patterm couldn’t quit");
                    }
                    return;
                }
                if id.starts_with(palette::PALETTE_LIST_ID)
                    || id == palette::PALETTE_RUN_ID
                    || id.starts_with(palette::PALETTE_RENAME_ID)
                {
                    self.palette_on_reply(&id, ok, result, error);
                    // A server copy action completes after the initiating key or tap.
                    if id == palette::PALETTE_RUN_ID
                        && ok
                        && let Some(text) = self.nav.palette.pending_copy.take()
                    {
                        tx.copy(text);
                    }
                    return;
                }
                if id == "launch_agent" {
                    self.launcher_on_launch_reply(ok, result.as_ref());
                }
                if let Some(key) = id.strip_prefix("media:") {
                    self.media_response(key, ok, result.as_ref(), error.as_deref());
                    return;
                }
                if let Some(key) = id.strip_prefix("gallery:") {
                    self.gallery_reply(key, result.filter(|_| ok), error);
                    return;
                }
                if let Some(rest) = id.strip_prefix("ctxh:") {
                    self.on_history_page_reply(rest, ok, result, error, tx);
                    return;
                }
                if id.starts_with("ctx") {
                    self.on_context_reply(&id, ok, result, error);
                    return;
                }
                if id.starts_with("routines:") {
                    self.on_routines_reply(&id, ok, result, error);
                    return;
                }
                if id.starts_with("feed:") {
                    self.on_feed_reply(&id, ok, result, error);
                    return;
                }
                if id.starts_with("usage:") {
                    self.on_usage_reply(&id, ok, result, error);
                    return;
                }
                if id.starts_with(project_folders::PROJECT_FOLDERS_ID) {
                    self.project_folders_on_reply(&id, ok, result, error);
                    return;
                }
                if matches!(
                    id.as_str(),
                    "notifications"
                        | "launch_agent"
                        | "create_project"
                        | "close_process"
                        | "spawn_terminal"
                ) || id.starts_with("close_process:")
                    || id.starts_with("spawn_pinned_terminal:")
                    || id.starts_with("project_")
                    || id.starts_with("notifications:")
                    || id.starts_with("notification_read:")
                    || id.starts_with("notification_read_all:")
                {
                    self.apply_shell_rpc(&id, ok, result, error);
                    return;
                }
                if id.starts_with("agent_command:")
                    || id.starts_with("agent_new:")
                    || id.starts_with("agent_restart")
                    || id.starts_with("opencode_restart:")
                    || id.starts_with("resume_pick:")
                {
                    self.on_agent_workflow_reply(&id, ok, result, error);
                    return;
                }
                if id.strip_prefix("diff:").is_some_and(|rest| !self.expects_diff(rest)) {
                    return;
                }
                if !ok {
                    if id.starts_with("diff:") {
                        self.diff_loading = false;
                        self.diff_error = Some(
                            error.unwrap_or_else(|| "Diff unavailable for this worktree".into()),
                        );
                        return;
                    }
                    if let Some(rest) = id.strip_prefix("diff_file:") {
                        self.on_diff_file_failed(
                            rest,
                            error.unwrap_or_else(|| "Unable to load diff for this file".into()),
                        );
                        return;
                    }
                    let refused = match id.split(':').next() {
                        Some("agent_interrupt") => Some("Could not stop the agent"),
                        Some("agent_queue") => Some("Could not change the queued message"),
                        Some("agent_task_stop") => Some("Could not stop the task"),
                        Some("agent_unsnooze") => Some("Could not wake the agent"),
                        Some("agent_dismiss_reminder") => Some("Could not dismiss the reminder"),
                        Some("agent_configure") => Some("Could not change the setting"),
                        Some("agent_goal") => Some("Could not change the goal"),
                        Some("term_paste") => Some("Could not paste into the terminal"),
                        _ => None,
                    };
                    if let Some(message_id) = id.strip_prefix("agent_queue:") {
                        // The server says only this of a fault, such as losing the agent's host.
                        if error.as_deref().is_some_and(|error| {
                            error == "Server Error" || shell::delivery_unknown(error)
                        }) {
                            self.keep_unanswered_queued(Some(message_id));
                        } else {
                            self.on_agent_queue_reply(message_id, false);
                        }
                    }
                    if let Some(fallback) = refused {
                        self.action_failed(error, fallback);
                        // These show their result before the server answers, so put back
                        // what it last sent.
                        if id.starts_with("agent_") {
                            self.sync_from_held_workbench();
                            self.refresh_conversation();
                        }
                        return;
                    }
                    if let Some(message_id) = id.strip_prefix("agent_send:") {
                        self.on_agent_send_failed(
                            message_id,
                            error.unwrap_or_else(|| "Could not send prompt.".into()),
                        );
                    }
                    return;
                }
                if let Some(message_id) = id.strip_prefix("agent_send:") {
                    self.on_agent_send_reply(message_id, result.as_ref());
                    return;
                }
                if let Some(message_id) = id.strip_prefix("agent_queue:") {
                    self.on_agent_queue_reply(message_id, true);
                    return;
                }
                let Some(val) = result else { return };

                if let Some(mid) = id.strip_prefix("delivery:") {
                    if val["state"] == "accepted" {
                        self.accept_delivery(mid);
                    }
                } else if let Some(rest) = id.strip_prefix("diff:") {
                    if let Ok(summary) = serde_json::from_value::<DiffSummary>(val) {
                        self.note_worktree_stats(
                            rest,
                            summary.totals.additions,
                            summary.totals.deletions,
                        );
                        self.apply_diff_summary(rest, summary);
                    }
                } else if let Some(rest) = id.strip_prefix("diff_file:") {
                    if let Ok(file) = serde_json::from_value::<DiffFileContents>(val) {
                        self.apply_diff_file(rest, file);
                    }
                } else if let Some(seq) = id.strip_prefix("term_status:") {
                    let mouse = serde_json::from_value(val["mouse"].clone()).ok();
                    self.on_terminal_reply(seq, |s| s.terminal_mouse.answered(mouse));
                } else if let Some(seq) = id.strip_prefix("__term_sub:")
                    && let Ok(sub) = serde_json::from_value::<TerminalSubscribed>(val)
                {
                    self.on_terminal_reply(seq, |s| {
                        if !s.terminal_control_seen
                            && s.subscribed_pty_process.as_ref() == Some(&sub.process_id)
                        {
                            s.set_terminal_control(sub.ok && sub.controlling);
                        }
                    });
                }
            }
            NetEvent::ServerPush { kind, payload } => match kind.as_str() {
                "application-stopped" => self.application_stopped(tx),
                "workbench-patch" => {
                    if let Ok(patch) = serde_json::from_value::<WorkbenchPatch>(payload) {
                        match workbench::apply_patch(&mut self.held_workbench, patch) {
                            PatchOutcome::Applied => self.sync_from_held_workbench(),
                            PatchOutcome::Ignored => {}
                            PatchOutcome::NeedsResync => self.request_workbench_sync(false),
                        }
                    } else {
                        self.request_workbench_sync(false);
                    }
                }
                "conversation-events" => {
                    if let Ok(ev) = serde_json::from_value::<
                        patterm_protocol::agents::ConversationEvents,
                    >(payload)
                    {
                        self.bots_on_conversation_events(&ev);
                        self.apply_conversation_events(ev);
                    }
                }
                "assistant-event" => {
                    self.bots_on_server_push("assistant-event", payload);
                }
                "terminal-control" => {
                    if let Ok(ctrl) = serde_json::from_value::<ControlChange>(payload) {
                        self.on_open_terminal(&ctrl.process_id, |s| {
                            s.terminal_control_seen = true;
                            s.set_terminal_control(ctrl.controlling);
                        });
                        if self.active_agent_process_id() == Some(&ctrl.process_id) {
                            self.conversation.control_seen = true;
                            self.conversation.observing = !ctrl.controlling;
                        }
                        self.bots_on_control_change(&ctrl.process_id, ctrl.controlling);
                    }
                }
                "terminal-lifecycle" => {
                    if let Ok(mode) = serde_json::from_value::<TerminalMouseMode>(payload.clone()) {
                        if self.subscribed_pty_process.as_ref() == Some(&mode.process_id) {
                            self.terminal_mouse.changed(mode.mouse);
                        } else if self.pinned_terminals.contains_key(&mode.process_id) {
                            self.on_terminal(Some(&mode.process_id), |s| {
                                s.terminal_mouse.changed(mode.mouse);
                            });
                        }
                    } else if let Ok(failed) =
                        serde_json::from_value::<TerminalStreamFailed>(payload)
                    {
                        let message = format!("Terminal stream stopped: {}", failed.message);
                        self.shell.feedback = Some((shell::Feedback::ActionFailed(message), None));
                    }
                }
                "notifications-changed" => {
                    self.apply_shell_push(kind.as_str(), payload);
                    self.secrets_on_notifications_changed();
                }
                "data-changed" => {
                    if payload
                        .get("topics")
                        .and_then(|v| v.as_array())
                        .is_some_and(|topics| topics.iter().any(|t| t == "history"))
                    {
                        self.history_changed();
                        self.resume_on_history_changed();
                        if self.tab == Tab::ProjectPages
                            && self.context.page == context::ProjectPageKind::Media
                        {
                            self.load_gallery(self.gallery.filter, self.gallery.offset);
                        }
                    }
                    self.feed_on_data_changed(&payload);
                    self.routines_on_data_changed(&payload);
                    self.settings_on_data_changed(&payload);
                    self.hosts_on_data_changed(&payload);
                    self.bots_on_data_changed(&payload);
                    self.onboarding_on_data_changed(&payload);
                    self.browser_on_data_changed(&payload);
                    self.sandboxes_on_data_changed(&payload);
                    self.secrets_on_data_changed(&payload);
                }
                _ => {}
            },
            // `wire_live_network` puts these in `terminal_feeds` instead.
            NetEvent::TerminalFrame(_) => {}
        }
    }

    /// True when a modal dialog or confirmation overlay is currently open.
    pub(crate) fn has_blocking_modal(&self) -> bool {
        self.link_menu.is_some()
            || self.shell.new_project_open
            || self.shell.project_action.is_some()
            || self.shell.wake_error.is_some()
            || self.shell.new_agent_open
            || self.shell.confirm.is_some()
            || self.secrets.form_open
            || self.context.link_edit.is_some()
            || self.settings.has_modal_open()
            || self.sandboxes.has_modal_open()
            || self.routines.confirm_delete.is_some()
    }

    /// Wipe every demo-seeded field once the UI connects to or hydrates from a live server,
    /// guaranteeing zero demo composer text, transcripts, notifications, bots, or context leak.
    fn clear_demo_state_for_live(&mut self) {
        self.live_hydrated = true;
        self.handoff.reset();
        self.clear_pending_closes();
        self.hosts_requested = false;
        self.hosts_changed = false;
        self.reset_mention_presets();
        self.projects.clear();
        self.sessions.clear();
        self.workspace_run = None;
        self.processes.clear();
        self.worktrees.clear();
        self.selected_project_id = None;
        self.selected_session_id = None;
        self.selected_pty_id = None;
        self.selected_worktree_id = None;
        self.messages.clear();
        self.expanded_rows.clear();
        self.conversation_status = DeliveryStatus::Idle;
        self.conversation_loading = false;
        self.conversation_error = None;
        self.conversation = ConversationUiState::default();
        self.figures.reset();
        self.inline_figure_open = false;
        self.composer = TextEdit::new("");
        self.previews.clear();
        self.wire = wire::Windows::default();
        self.drafts.clear();
        self.supplemental_files.clear();
        self.bots.reset_for_live();
        self.browser = browser::BrowserPeek::default();
        self.secrets = secrets::SecretsState::default();
        self.context.reset_for_live();
        self.settings.reset_for_live();
        self.sandboxes.reset_for_live();
        self.feed.reset_for_live();
        self.routines.reset_for_live();
        self.usage.reset_for_live();
        self.usage_telemetry.reset();
        self.shell.reset_for_live();
        self.nav.reset_for_live();
        self.load_sidebar_view();
        self.reset_onboarding();
        self.clear_terminal();
        self.terminal_feeds.close_all();
        self.pinned_terminals.clear();
        self.reset_pins();
        self.reset_diff();
        self.diff_review = diff::DiffReview::default();
    }

    #[cfg(any(target_os = "android", test))]
    pub(crate) fn project_preview(&self) -> Vec<(String, usize)> {
        let mut counts = std::collections::HashMap::new();
        for session in &self.sessions {
            *counts.entry(&session.project_id).or_insert(0usize) += 1;
        }
        self.projects
            .iter()
            .take(20)
            .map(|p| {
                (
                    p.name.chars().take(80).collect(),
                    counts.get(&p.id).copied().unwrap_or(0),
                )
            })
            .collect()
    }

    pub fn starting(&self) -> bool {
        cfg!(target_os = "android")
            && !self.startup.ready
            && (self.conn == ConnState::Connecting
                || (self.conn == ConnState::Live && self.workbench_fetch_in_flight))
    }

    fn sync_from_held_workbench(&mut self) {
        if self.held_workbench.is_none() {
            return;
        }
        if !self.live_hydrated {
            self.clear_demo_state_for_live();
        }
        self.normalise_launch_harness();
        let Some(held) = self.held_workbench.as_ref() else {
            return;
        };

        let (projects, mut sessions, processes, worktrees) =
            workbench::project_snapshot(&held.snapshot);
        let run = self
            .workspace_run
            .as_ref()
            .and_then(|id| workbench::workspace_run(&held.snapshot, |s| s.id == *id));
        let run_ended = run.is_none() && self.open_workspace_run().is_some();
        sessions.extend(run);
        let peers = workbench::peer_ids(&held.snapshot);
        // A dropped link removes every project and session for a peer. That is
        // not an authoritative close. Pin only the open thread, never a new choice.
        let missing = self.active_session().and_then(|session| {
            let host = session.host.as_ref()?;
            let host_id = self.peers.get(host)?;
            (self.tab == Tab::Conversation && peers.get(host) != Some(host_id)).then(|| {
                conversation::MissingPeer {
                    host: host.clone(),
                    host_id: host_id.clone(),
                    title: session.title.clone(),
                }
            })
        });
        self.peers = peers;
        let bot_sessions = workbench::project_bot_sessions(&held.snapshot);
        let shell_bots = workbench::project_bots(&held.snapshot);
        let bot_started = sidebar_view::bot_started(&held.snapshot);
        self.shell.project_snoozes = held
            .snapshot
            .projects
            .iter()
            .filter_map(|pw| {
                let project = &pw.project.project;
                Some((project.id.clone(), project.snoozed_until.clone()?))
            })
            .collect();
        if let Some(peer) = missing {
            self.release_visible_agent();
            self.invalidate_attachment_picker();
            self.conversation.older.pending = None;
            self.conversation.missing_peer = Some(peer);
        }
        if let Some(peer) = &self.conversation.missing_peer
            && self.peers.get(&peer.host) == Some(&peer.host_id)
        {
            self.conversation.missing_peer = None;
        }
        let mut sandbox_status_changes: Vec<(String, String, Option<String>)> = Vec::new();
        for next in &sessions {
            let Some(sb) = next.sandbox.as_ref() else {
                continue;
            };
            let prev_running = self
                .sessions
                .iter()
                .find(|old| old.id == next.id)
                .map(|old| old.status == "running");
            let next_running = next.status == "running";
            let transitioned = match prev_running {
                Some(was_running) => was_running != next_running,
                None => {
                    !next_running
                        && self.sandboxes.workspaces.get(&sb.sandbox_id).is_some_and(|ws| {
                            ws.state == patterm_protocol::sandboxes::SandboxState::Ready
                                && !ws.can_resume
                        })
                }
            };
            if transitioned {
                sandbox_status_changes.push((
                    next.id.clone(),
                    sb.sandbox_id.clone(),
                    next.host.clone(),
                ));
            }
        }
        self.projects = projects;
        self.sessions = sessions;
        self.sandboxes_on_process_status_changes(&sandbox_status_changes);
        self.nav.sidebar.bot_started = bot_started;
        self.reconcile_pending_closes();
        #[cfg(target_os = "android")]
        if self.conn == ConnState::Live {
            self.save_workspace();
        }
        #[cfg(target_os = "android")]
        if self.conn == ConnState::Live
            && let Some(net) = &self.net
        {
            let rows = self.project_preview();
            if !self.startup.ready || rows != self.startup.projects {
                if let Ok(json) = serde_json::to_string(&rows) {
                    net.send(NetCommand::SavePreview(self.startup.generation, json));
                }
                self.startup.projects = rows;
            }
        }
        #[cfg(target_os = "android")]
        if !self.startup.ready {
            self.startup.reader = None;
            if self.restore_opened_thread() {
                self.startup.location = None;
                self.save_location();
            } else {
                self.restore_cached_location();
            }
        }
        self.startup.ready = true;
        self.processes = processes;
        self.worktrees = worktrees;
        let waiting_for_peer = self.waiting_for_peer();
        self.palette_reconcile_renames();
        self.bots_sync_sessions(bot_sessions);
        self.shell.sync_bots(shell_bots);
        // Avatars and every bot's face come from bot settings, which every sidebar mode shows.
        self.ensure_bots_loaded();

        if !waiting_for_peer
            && self
                .selected_project_id
                .as_ref()
                .is_none_or(|id| !self.projects.iter().any(|p| &p.id == id))
        {
            if self.selected_project_id.is_some() {
                self.context.reset_for_live();
                self.context.seq = self.context.seq.wrapping_add(1);
                self.shell.launch_prompt = TextEdit::new("");
                self.shell.launch_worktree = None;
                self.shell.launch_target = None;
                self.shell.launch_target_combo.close();
            }
            self.selected_project_id = self.projects.first().map(|p| p.id.clone());
        }
        if !waiting_for_peer
            && self.selected_session_id.as_ref().is_none_or(|id| {
                !self.sessions.iter().any(|s| &s.id == id && self.in_view_scope(s))
            })
        {
            if run_ended {
                self.leave_ended_run();
            }
            let session =
                self.selected_project_id.as_deref().and_then(|id| self.default_session(id));
            self.switch_session(session);
        }
        if self.missing_terminal_host().is_none()
            && self.selected_pty_id.as_ref().is_none_or(|id| {
                !self.processes.iter().any(|p| {
                    &p.pty_process_id == id
                        && Some(&p.project_id) == self.selected_project_id.as_ref()
                })
            })
        {
            let replacement = self
                .processes
                .iter()
                .filter(|p| {
                    Some(&p.project_id) == self.selected_project_id.as_ref()
                        && !p.pty_process_id.is_empty()
                })
                .map(|p| p.pty_process_id.clone())
                // A terminal in a tile stays there while there's another to select.
                .min_by_key(|pty| self.pin_shown(&tiling::PinKind::Terminal(pty.clone())));
            if let Some(pty_id) = replacement {
                self.bind_pty(&pty_id);
            } else if self.selected_pty_id.take().is_some() || self.subscribed_pty_process.is_some()
            {
                self.release_terminal();
                self.clear_terminal();
            }
        }
        if self.selected_worktree_id.as_ref().is_none_or(|id| {
            !self
                .worktrees
                .iter()
                .any(|w| &w.id == id && Some(&w.project_id) == self.selected_project_id.as_ref())
        }) {
            self.selected_worktree_id = self
                .worktrees
                .iter()
                .find(|w| Some(&w.project_id) == self.selected_project_id.as_ref())
                .map(|w| w.id.clone());
            self.reset_diff();
        }
        self.refresh_launch_target_fence();

        if !self.location_ready {
            self.location_ready = true;
            let link = crate::history::take_link();
            if let Some(location) = crate::history::read_location() {
                self.restore_location(location);
            } else if link.is_some() {
                self.shell.pending_link = link;
            }
            self.open_pending_link();
        }
        if let Some(pending) = self.shell.pending_drawer_process.clone()
            && let Some(pty) = self
                .processes
                .iter()
                .find(|p| p.id == pending || p.pty_process_id == pending)
                .map(|p| p.pty_process_id.clone())
        {
            self.shell.pending_drawer_process = None;
            self.bind_drawer_pty(&pty);
        }
        self.resume_after_sync();
        self.rebind_live_subscriptions();
        self.ensure_mention_host_data();
    }

    /// Resubscribe a reconnect that found no workbench change to apply.
    fn finish_workbench_rebind(&mut self) {
        if self.workbench_rebind && self.conn == ConnState::Live {
            self.rebind_live_subscriptions();
        }
    }

    /// (Re)open the socket subscriptions and keyed reads the current selection depends on.
    /// Each call is a no-op for anything already bound on this connection.
    fn rebind_live_subscriptions(&mut self) {
        self.workbench_rebind = false;
        if let Some(net) = self.net.clone() {
            // The phone library has no visible agent. Restoring a saved
            // selection must never silently claim a thread on another device.
            if !self.passive_library()
                && let Some(proc_id) = self.active_agent_process_id().map(str::to_owned)
            {
                self.fetch_and_subscribe_agent(net, &proc_id);
            }
            if self.tab == Tab::Terminal || self.shell.terminal_drawer_open {
                self.ensure_terminal_subscribed();
            }
            if self.tab == Tab::Diff {
                self.ensure_diff_loaded();
            }
            if self.tab == Tab::Bots {
                self.ensure_bots_loaded();
                self.bots_ensure_conversation();
                if self.context.sidebar_open || self.context.mobile_sheet_open {
                    self.ensure_session_context_loaded();
                }
            }
        }
        self.sync_gallery();
        if self.tab == Tab::ProjectPages {
            self.ensure_context_loaded();
        }
        // Hydrate the header's session chips for the active conversation; keyed, so repeat
        // workbench syncs do not refetch.
        if self.tab == Tab::Conversation
            && self.active_session().is_some()
            && !self.passive_library()
        {
            self.ensure_session_context_loaded();
        }
    }
}

pub(crate) fn url_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn build_demo_messages() -> Vec<ChatRow> {
    vec![
        ChatRow {
            id: "m1".into(),
            role: Role::User,
            kind: MessageKind::Text,
            title: None,
            text: "Build the Rune Phase 0 spike in an isolated worktree targeting desktop, WASM web, GPU terminal, diff review, and @rune/ui interactive figures.".into(),
            tool_name: None,
            tool_target: None,
            tool_command: None,
            tool_failed: false,
            streaming: false,
            ..ChatRow::default()
        },
        ChatRow {
            id: "m2".into(),
            role: Role::Assistant,
            kind: MessageKind::Tool,
            title: Some("Read".into()),
            text: "pub struct WorkbenchSnapshot { pub projects: Vec<ProjectWorkbench>, ... }".into(),
            tool_name: Some("read_file".into()),
            tool_target: Some("crates/patterm-protocol/src/workbench.rs".into()),
            tool_command: None,
            tool_failed: false,
            streaming: false,
            ..ChatRow::default()
        },
        ChatRow {
            id: "m3".into(),
            role: Role::Assistant,
            kind: MessageKind::Tool,
            title: Some("Run".into()),
            text: "Finished `dev` profile [unoptimized + debuginfo] target(s) in 2.23s\nChecking patterm-ui v0.1.0\n0 warnings, 5 unit tests passing".into(),
            tool_name: Some("run_command".into()),
            tool_target: Some("cargo check --target wasm32-unknown-unknown".into()),
            tool_command: Some("cargo check --manifest-path ui/Cargo.toml --target wasm32-unknown-unknown".into()),
            tool_failed: false,
            streaming: false,
            ..ChatRow::default()
        },
        ChatRow {
            id: "m4".into(),
            role: Role::Assistant,
            kind: MessageKind::Text,
            title: None,
            text: "## Rune UI Feasibility Summary\n\nThe shared `patterm-ui` crate targets both native Linux and `wasm32-unknown-unknown` from a single codebase:\n\n```rust\nCompositor::render(&mut self, f: &mut Frame<'_, AppState>) {\n    // Zero var<immediate> or storage buffers -> runs on WebGPU & WebGL2\n    f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| {\n        if site.mark == TERM_SLOT { self.draw_slot(f.queue, pass, site); }\n    });\n}\n```\n\n- **Conversation**: `rune_kit::Markdown` streaming + `@mention` pill composer\n- **Terminal**: v3 binary damage decoder + `fontdue` `R8Unorm` atlas\n- **Diff & Figures**: `rune_kit::diff::DiffView` + `@rune/ui` PsychoScript VM".into(),
            tool_name: None,
            tool_target: None,
            tool_command: None,
            tool_failed: false,
            streaming: true,
            ..ChatRow::default()
        },
    ]
}

#[cfg(not(target_arch = "wasm32"))]
impl AppState {
    pub(crate) fn thread_intent(&mut self, _id: &str, _inside: bool, _tx: &mut rune::Tx) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_session_loads_context_with_sidebar_closed() {
        let mut app = AppState::demo();
        app.context.sidebar_open = false;
        app.context.session_key = None;
        app.context.session_worktrees.clear();
        let sess = app.sessions[0].id.clone();
        app.select_session(&sess);
        assert!(app.context.session_key.is_some());
        assert!(!app.context.session_worktrees.is_empty());
    }

    #[test]
    fn paired_diff_replies_keep_the_worktree_and_file_path_intact() {
        let mut app = AppState::live();
        let mut tx = rune::Tx::default();
        for (scope, kind) in [
            ("branch", DiffScope::Branch),
            ("uncommitted", DiffScope::Uncommitted),
        ] {
            app.diff_loaded_for = Some(("desk:worktree_7".into(), kind));
            assert!(!app.expects_diff(&format!("other:worktree_7:{scope}")));
            app.on_net_event(
                NetEvent::RpcReply {
                    id: format!("diff:desk:worktree_7:{scope}"),
                    ok: true,
                    result: Some(serde_json::json!({
                        "worktree": {"id":"desk:worktree_7","repoPath":"/p","worktreePath":"/wt"},
                        "scope":scope, "base":{"commit":"abc"}, "files":[],
                        "totals":{"files":0,"additions":5,"deletions":3}, "truncated":false
                    })),
                    error: None,
                },
                &mut tx,
            );
            assert_eq!(app.nav.worktree_stats["desk:worktree_7"], (5, 3));
            app.on_diff_file_failed(&format!("other:worktree_7:{scope}:a:b"), "wrong".into());
            assert!(app.diff_review.notes.is_empty());
            app.on_diff_file_failed(&format!("desk:worktree_7:{scope}:a:b"), "missing".into());
            assert_eq!(app.diff_review.notes["a:b"], "missing");
        }
    }

    #[test]
    fn missing_peer_keeps_the_open_thread_until_the_owner_returns_or_the_user_moves() {
        let local = serde_json::json!({
            "project":{"id":"p","name":"Project","path":"/p","kind":"workspace","contextRevision":0},
            "projectSessions":[{
                "id":"a","processId":"proc_a","processStatus":"running","sessionRole":"agent",
                "resumeStatus":"resumable","activity":"idle","backgroundTasks":0,
                "startedAt":"2026-12-14T09:00:00Z","title":"Local"
            }],
            "processes":[], "worktrees":[], "timers":[]
        });
        let mut linked = local.clone();
        linked["project"]["remotes"] = serde_json::json!([{
            "host":"desk","hostId":"original","projectId":"desk:q","contextRevision":0
        }]);
        let mut remote = local["projectSessions"][0].clone();
        remote["host"] = "desk".into();
        remote["id"] = "desk:b".into();
        remote["processId"] = "desk:proc_b".into();
        remote["harness"] = "codex".into();
        remote["resumeId"] = "native-thread".into();
        remote["nativeAgents"] = serde_json::json!([{
            "id":"thread_child", "status":"running", "label":"Scout",
            "nativeAgent":{"readable":true,"toolIds":["spawn_1"]}
        }]);
        linked["projectSessions"].as_array_mut().unwrap().push(remote);
        let mut app = AppState::live();
        app.tab = Tab::Conversation;
        app.conn = ConnState::Live;
        app.held_workbench = Some(HeldWorkbench {
            epoch: "e".into(),
            version: 1,
            snapshot: patterm_protocol::workbench::WorkbenchSnapshot {
                projects: vec![serde_json::from_value(linked.clone()).unwrap()],
                harnesses: vec![],
                sidebar_state: Default::default(),
                terminal_available: false,
            },
        });
        app.sync_from_held_workbench();
        app.select_session("desk:b");
        assert_eq!(app.active_agent_process_id(), Some("desk:proc_b"));
        assert_eq!(app.history_projects(), ["p", "desk:q"]);
        let mut imported = history_source::HistoryEntry {
            id: "desk:imported".into(),
            project_id: Some("desk:q".into()),
            provider: "codex".into(),
            provider_conversation_id: Some("native-thread".into()),
            ..Default::default()
        };
        assert!(!app.history_entry_resumable(&imported));
        imported.project_id = Some("p".into());
        imported.id = "local".into();
        assert!(app.history_entry_resumable(&imported));
        let children = &app.active_session().unwrap().native_agents;
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].id, "thread_child");
        assert_eq!(children[0].native_agent.as_ref().unwrap().tool_ids, ["spawn_1"]);
        app.open_native_agent("desk:b", "thread_child");
        assert_eq!(app.selected_native_agent(), Some("thread_child"));
        app.select_session("desk:b");
        assert!(app.selected_native_agent().is_none());
        app.composer = TextEdit::new("remote draft");
        app.messages.push(ChatRow {
            text: "remote reply".into(),
            ..Default::default()
        });
        app.conversation.observing = false;
        app.subscribed_agent_process = Some("desk:proc_b".into());
        let mut replacement = linked.clone();
        replacement["project"]["remotes"][0]["hostId"] = "different".into();
        for update in [&local, &local, &replacement] {
            app.held_workbench.as_mut().unwrap().snapshot.projects[0] =
                serde_json::from_value(update.clone()).unwrap();
            app.sync_from_held_workbench();
            assert_eq!(app.selected_session_id.as_deref(), Some("desk:b"));
            assert!(app.active_agent_process_id().is_none());
            assert!(app.subscribed_agent_process.is_none());
            assert!(!app.conversation_controlling());
            assert_eq!(app.messages[0].text, "remote reply");
            assert_eq!(app.composer.text, "remote draft");
        }
        app.held_workbench.as_mut().unwrap().snapshot.projects[0] =
            serde_json::from_value(linked.clone()).unwrap();
        app.sync_from_held_workbench();
        assert_eq!(app.active_agent_process_id(), Some("desk:proc_b"));
        assert!(!app.conversation_controlling());
        assert_eq!(app.composer.text, "remote draft");
        app.held_workbench.as_mut().unwrap().snapshot.projects[0] =
            serde_json::from_value(local).unwrap();
        app.sync_from_held_workbench();
        app.select_session("a");
        app.held_workbench.as_mut().unwrap().snapshot.projects[0] =
            serde_json::from_value(linked).unwrap();
        app.sync_from_held_workbench();
        assert_eq!(app.active_agent_process_id(), Some("proc_a"));
        assert!(app.composer.text.is_empty());

        // A standalone remote project disappears too. A real close on a
        // connected peer must still allow the usual selection fallback.
        let mut standalone = serde_json::json!({
            "project":{"id":"desk:q","host":"desk","hostId":"original","name":"Remote",
                "path":"/q","kind":"workspace","contextRevision":0},
            "projectSessions":[], "processes":[], "worktrees":[], "timers":[]
        });
        let projects = &mut app.held_workbench.as_mut().unwrap().snapshot.projects;
        standalone["projectSessions"] = serde_json::to_value(
            projects[0].project_sessions.pop().into_iter().collect::<Vec<_>>(),
        )
        .unwrap();
        projects[0].project.remotes.clear();
        projects.push(serde_json::from_value(standalone).unwrap());
        app.sync_from_held_workbench();
        app.select_session("desk:b");
        let remote = app.held_workbench.as_mut().unwrap().snapshot.projects.pop().unwrap();
        app.sync_from_held_workbench();
        assert_eq!(app.selected_project_id.as_deref(), Some("desk:q"));
        assert!(app.active_project().is_none());
        assert_eq!(app.selected_session_id.as_deref(), Some("desk:b"));
        app.held_workbench.as_mut().unwrap().snapshot.projects.push(remote);
        app.sync_from_held_workbench();
        assert_eq!(app.active_agent_process_id(), Some("desk:proc_b"));
        app.held_workbench.as_mut().unwrap().snapshot.projects[1]
            .project_sessions
            .clear();
        app.sync_from_held_workbench();
        assert!(app.selected_session_id.is_none());
        assert!(app.conversation.missing_peer.is_none());
    }

    #[test]
    fn a_terminal_stays_open_while_its_paired_host_is_away() {
        let process = |id: &str| {
            serde_json::json!({
                "id": id, "projectId": "p", "name": id, "kind": "command", "status": "running",
                "command": "bash", "argv": [], "autoRestart": false,
                "ptyProcessId": id, "activity": "idle", "startedAt": "2026-12-14T09:00:00Z"
            })
        };
        let local = serde_json::json!({
            "project":{"id":"p","name":"Project","path":"/p","kind":"workspace","contextRevision":0},
            "projectSessions":[], "processes":[process("pty_here")], "worktrees":[], "timers":[]
        });
        let mut linked = local.clone();
        linked["project"]["remotes"] = serde_json::json!([{
            "host":"desk","hostId":"original","projectId":"desk:q","contextRevision":0
        }]);
        let mut closed = linked.clone();
        linked["processes"].as_array_mut().unwrap().push(process("desk:pty"));
        closed["processes"] = serde_json::json!([process("pty_here")]);
        let mut remote = local.clone();
        remote["project"]["id"] = "desk:q".into();
        remote["project"]["host"] = "desk".into();
        remote["project"]["hostId"] = "original".into();
        remote["processes"] = serde_json::json!([process("desk:pty")]);
        remote["processes"][0]["projectId"] = "desk:q".into();

        let mut app = AppState::live();
        app.tab = Tab::Terminal;
        app.conn = ConnState::Live;
        let show = |app: &mut AppState, projects: &[&serde_json::Value]| {
            app.held_workbench = Some(HeldWorkbench {
                epoch: "e".into(),
                version: 1,
                snapshot: patterm_protocol::workbench::WorkbenchSnapshot {
                    projects: projects
                        .iter()
                        .map(|p| serde_json::from_value((*p).clone()).unwrap())
                        .collect(),
                    harnesses: vec![],
                    sidebar_state: Default::default(),
                    terminal_available: false,
                },
            });
            app.sync_from_held_workbench();
        };
        show(&mut app, &[&linked]);
        app.select_pty("desk:pty");
        show(&mut app, &[&local]);
        assert_eq!(app.missing_terminal_host(), Some("desk"));
        assert_eq!(app.selected_pty_id.as_deref(), Some("desk:pty"));
        show(&mut app, &[&linked]);
        assert_eq!(app.missing_terminal_host(), None);
        assert_eq!(app.selected_pty_id.as_deref(), Some("desk:pty"));
        // Closed on a host that's still here, it gives way as before.
        show(&mut app, &[&closed]);
        assert_eq!(app.selected_pty_id.as_deref(), Some("pty_here"));

        // A project that exists only on the host stays selected too, in the drawer as well.
        for drawer in [false, true] {
            app.tab = if drawer {
                Tab::Conversation
            } else {
                Tab::Terminal
            };
            app.shell.terminal_drawer_open = drawer;
            show(&mut app, &[&local, &remote]);
            app.selected_project_id = Some("desk:q".into());
            app.bind_pty("desk:pty");
            for projects in [&[&local][..], &[&local, &remote][..]] {
                show(&mut app, projects);
                assert_eq!(app.selected_pty_id.as_deref(), Some("desk:pty"));
                assert_eq!(app.selected_project_id.as_deref(), Some("desk:q"));
                assert_eq!(app.active_project().is_some(), projects.len() == 2);
            }
        }
        // Moving on is the user's choice.
        app.select_pty("pty_here");
        assert_eq!(app.missing_terminal_host(), None);
    }

    #[test]
    fn reconnect_catchup_resyncs_on_gaps_and_foreign_epochs() {
        let held = || {
            Some(HeldWorkbench {
                epoch: "a".into(),
                version: 5,
                snapshot: patterm_protocol::workbench::WorkbenchSnapshot {
                    projects: Vec::new(),
                    harnesses: Vec::new(),
                    sidebar_state: Default::default(),
                    terminal_available: true,
                },
            })
        };
        let mut current = held();
        let bad: WorkbenchPatch = serde_json::from_value(serde_json::json!({
            "epoch":"a","from":5,"to":6,"changes":{"terminalAvailable":false,"sidebarState":7}
        }))
        .unwrap();
        assert_eq!(workbench::apply_patch(&mut current, bad), PatchOutcome::NeedsResync);
        let unchanged = current.unwrap();
        assert_eq!(unchanged.version, 5);
        assert!(unchanged.snapshot.terminal_available);
        let read = |v: serde_json::Value| serde_json::from_value::<WorkbenchRead>(v).unwrap();
        let patch = |from: u64, to: u64| {
            serde_json::json!({
                "epoch": "a", "from": from, "to": to, "changes": {"terminalAvailable": false}
            })
        };
        let cases = [
            (
                serde_json::json!({"epoch":"a","version":5,"current":true}),
                (false, false),
            ),
            // A push can move the held version past a slower reply.
            (
                serde_json::json!({"epoch":"a","version":4,"current":true}),
                (false, false),
            ),
            (
                serde_json::json!({"epoch":"a","version":6,"current":true}),
                (false, true),
            ),
            (
                serde_json::json!({"epoch":"b","version":5,"current":true}),
                (false, true),
            ),
            (
                serde_json::json!({"epoch":"a","version":6,"patches":[patch(5, 6)]}),
                (true, false),
            ),
            (
                serde_json::json!({"epoch":"a","version":7,"patches":[patch(5, 6)]}),
                (true, true),
            ),
            (
                serde_json::json!({"epoch":"a","version":7,"patches":[patch(6, 7)]}),
                (false, true),
            ),
            (
                serde_json::json!({"epoch":"b","version":1,"patches":[]}),
                (false, true),
            ),
        ];
        for (reply, expected) in cases {
            let mut current = held();
            assert_eq!(
                workbench::apply_read(&mut current, read(reply.clone())),
                expected,
                "{reply}"
            );
        }
        assert_eq!(
            workbench::apply_read(
                &mut None,
                read(serde_json::json!({"epoch":"a","version":5,"current":true}))
            ),
            (false, true)
        );
    }

    #[test]
    fn live_state_starts_without_session_context() {
        let app = AppState::live();
        assert!(app.context.session_key.is_none());
        assert!(app.context.session_worktrees.is_empty());
        assert!(app.context.session_references.is_empty());
        assert!(app.messages.is_empty());
    }

    #[test]
    fn adversarial_same_project_history_return_preserves_unsaved_fields() {
        let mut app = AppState::demo();
        app.context.todo_draft = TextEdit::new("not submitted");
        app.context.history_query = TextEdit::new("private filter");
        app.restore_location(crate::history::Location {
            project: app.selected_project_id.clone().unwrap(),
            session: app.selected_session_id.clone(),
            tab: Tab::Conversation,
            page: app.context.page,
            section: MobileSection::Context,
            screen: MobileScreen::Home,
            all: false,
            bot: None,
            pty: None,
            worktree: None,
            record: None,
            workspace_run: false,
        });
        assert_eq!(app.context.todo_draft.text, "not submitted");
        assert_eq!(app.context.history_query.text, "private filter");
    }

    #[test]
    fn a_reload_reopens_the_record_on_the_page() {
        let mut app = AppState::demo();
        let id = app.context.todos[0].id.clone();
        let location = |app: &AppState| crate::history::Location {
            project: app.selected_project_id.clone().unwrap(),
            session: None,
            tab: Tab::ProjectPages,
            page: crate::ProjectPageKind::Todos,
            section: MobileSection::Threads,
            screen: MobileScreen::Detail,
            all: false,
            bot: None,
            pty: None,
            worktree: None,
            record: Some(id.clone()),
            workspace_run: false,
        };
        app.context.selected_todo = None;
        app.restore_location(location(&app));
        assert_eq!(app.open_record(), Some(&id));

        app.context.todo_edit.title = TextEdit::new("unsaved");
        app.restore_location(location(&app));
        assert_eq!(app.context.todo_edit.title.text, "unsaved", "Back keeps the edit");

        app.context.bot_records = true;
        assert_eq!(app.open_record(), None, "a bot's record is in another project");
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    #[test]
    fn desktop_read_ahead_obeys_the_device_choice() {
        let mut app = AppState::demo();
        app.server_url = "http://127.0.0.1:8787".into();
        assert!(app.can_warm());
        app.server_url = "https://example.invalid".into();
        assert!(!app.can_warm());
        app.set_prefetch_choice(1);
        assert!(app.can_warm());
        app.set_prefetch_choice(2);
        assert!(!app.can_warm());
        app.server_url = "http://localhost:8787".into();
        assert!(!app.can_warm());
    }

    #[test]
    fn warm_switch_shows_only_a_matching_tail_until_the_read_finishes() {
        let mut app = AppState::demo();
        app.conn = ConnState::Live;
        let session = app.active_session().unwrap().clone();
        let mut snapshot = ConversationUiState::demo_interactive().snapshot.unwrap();
        snapshot.messages = (0..40)
            .map(|i| {
                patterm_protocol::conversation::Message::new(
                    i.to_string(),
                    Role::Assistant,
                    MessageKind::Text,
                    format!("old {i}"),
                )
            })
            .collect();
        let mut child = patterm_protocol::conversation::Message::new(
            "child",
            Role::Assistant,
            MessageKind::Text,
            "private child output",
        );
        child.parent_id = Some("spawn".into());
        snapshot.messages.push(child);
        let mut conv = AgentConversation {
            process_id: session.process_id.clone(),
            epoch: "origin".into(),
            harness: "codex".into(),
            capabilities: None,
            placement: None,
            sandbox: None,
            snapshot,
        };
        let saved = patterm_sync::cache::encode(&conv).unwrap();
        let text = patterm_sync::cache::decode(&saved, &conv.process_id).unwrap();
        assert_eq!(text.len(), 40);
        assert_eq!(text[39].text, "old 39");
        assert!(patterm_sync::cache::decode(&saved, "other").is_none());
        assert!(patterm_sync::cache::decode("corrupt", &conv.process_id).is_none());
        let mut remote = conv.clone();
        remote.process_id = "paired:process_1".into();
        assert!(patterm_sync::cache::encode(&remote).is_none());
        app.apply_conversation(conv.clone());
        app.conn = ConnState::Disconnected;
        app.switch_session(None);
        app.switch_session(Some(session.id.clone()));
        assert_eq!(app.transcript_rows().len(), 40);
        assert!(!app.conversation_controlling());
        app.conn = ConnState::Live;
        app.conversation_loading = true;
        assert!(app.messages.is_empty());
        assert!(app.conversation.snapshot.is_none());
        assert!(!app.conversation_controlling());
        assert_eq!(app.transcript_rows().len(), 40);
        assert_eq!(app.transcript_rows().last().unwrap().text, "old 39");
        let index = app.sessions.iter().position(|s| s.id == session.id).unwrap();
        app.sessions[index].process_id = "replacement".into();
        assert!(app.transcript_rows().is_empty());
        app.sessions[index] = session;
        app.conversation_loading = false;
        assert!(app.transcript_rows().is_empty());
        app.conversation_loading = true;
        conv.snapshot.messages.truncate(1);
        conv.snapshot.messages[0].text = "fresh".into();
        app.apply_conversation(conv);
        assert_eq!(app.transcript_rows().len(), 1);
        assert_eq!(app.transcript_rows()[0].text, "fresh");

        // The saved tail's first frame is already formatted, before the live read replaces
        // it: never a flash of raw Markdown. Code keeps its characters literally.
        let md = "# Saved plan\n\nShip **bold work** and keep `**literal**` as typed.\n\n```sh\necho *.rs\n```\n";
        let id = app.active_session().unwrap().id.clone();
        let mut snapshot = ConversationUiState::demo_interactive().snapshot.unwrap();
        snapshot.messages = vec![patterm_protocol::conversation::Message::new(
            "md",
            Role::Assistant,
            MessageKind::Text,
            md,
        )];
        app.apply_conversation(AgentConversation {
            process_id: app.active_session().unwrap().process_id.clone(),
            epoch: "origin".into(),
            harness: "codex".into(),
            capabilities: None,
            placement: None,
            sandbox: None,
            snapshot,
        });
        app.switch_session(None);
        app.switch_session(Some(id));
        app.conversation_loading = true;
        app.tab = Tab::Conversation;
        app.mobile_screen = MobileScreen::Detail;
        assert!(app.messages.is_empty());
        assert_eq!(app.transcript_rows()[0].text, md, "the saved tail is on screen");
        let mut rt =
            rune::Runtime::new(app, crate::views::view, (1280.0, 900.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        let shown: Vec<String> = rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting)
            .filter_map(|e| e.text)
            .map(|t| t.replace(['\u{2066}', '\u{2069}', '\u{202f}'], ""))
            .collect();
        assert!(rt.state.messages.is_empty(), "still the preview, not the live read");
        assert!(
            shown.iter().any(|t| t == "Saved plan"),
            "a heading, not `# …`: {shown:?}"
        );
        assert!(
            shown.iter().any(|t| t == "Ship bold work and keep **literal** as typed."),
            "{shown:?}"
        );
        assert!(
            shown.iter().any(|t| t.contains("echo *.rs")),
            "the fence shows its code"
        );
        assert!(
            !shown
                .iter()
                .any(|t| t.contains("# Saved") || t.contains("**bold") || t.contains("```"))
        );

        // A tail caught mid-stream draws the text as it will be, not its source markers,
        // on this host and a paired one alike.
        for (label, partial, marker, paired, idle_after) in [
            ("open emphasis", "Draft **unfinished", "**unfinished", false, false),
            ("open code span", "Run `cargo test", "`cargo", false, false),
            ("open fence", "Run:\n\n```sh\ncargo test", "```", false, false),
            ("open table", "| File | Change |\n|---", "|---", false, false),
            (
                "paired open emphasis",
                "Draft **unfinished",
                "**unfinished",
                true,
                false,
            ),
            (
                "idle after a streamed tail",
                "Draft **unfinished",
                "**unfinished",
                false,
                true,
            ),
        ] {
            let mut app = AppState::demo();
            app.conn = ConnState::Live;
            app.tab = Tab::Conversation;
            app.mobile_screen = MobileScreen::Detail;
            let id = app.active_session().unwrap().id.clone();
            let index = app.sessions.iter().position(|s| s.id == id).unwrap();
            app.sessions[index].activity = "working".into();
            if paired {
                let session = &mut app.sessions[index];
                session.host = Some("workstation".into());
                session.process_id = format!("workstation:{}", session.process_id);
            }
            let mut snapshot = ConversationUiState::demo_interactive().snapshot.unwrap();
            snapshot.status = DeliveryStatus::Working;
            snapshot.messages = vec![patterm_protocol::conversation::Message::new(
                "md2",
                Role::Assistant,
                MessageKind::Text,
                partial,
            )];
            app.apply_conversation(AgentConversation {
                process_id: app.active_session().unwrap().process_id.clone(),
                epoch: "origin".into(),
                harness: "codex".into(),
                capabilities: None,
                placement: None,
                sandbox: None,
                snapshot,
            });
            app.switch_session(None);
            app.switch_session(Some(id));
            if idle_after {
                app.sessions[index].activity = "idle".into();
            }
            app.conversation_loading = true;
            assert!(app.messages.is_empty());
            let mut rt = rune::Runtime::new(
                app,
                crate::views::view,
                (1280.0, 900.0),
                rune::Env::new(true, 1.0),
            );
            rt.frame(0.0);
            let shown: Vec<String> = rt
                .elements()
                .into_iter()
                .filter(|e| !e.exiting)
                .filter_map(|e| e.text)
                .map(|t| t.replace(['\u{2066}', '\u{2069}', '\u{202f}'], ""))
                .collect();
            assert!(rt.state.messages.is_empty(), "{label}: still the preview");
            assert!(
                !shown.iter().any(|t| t.contains(marker)),
                "{label}: raw markers in {shown:?}"
            );
        }
    }

    #[test]
    fn saved_tap_requires_exact_live_identity_and_back_cancels() {
        let mut app = AppState::demo();
        app.mobile_screen = MobileScreen::Home;
        let s = app.active_session().unwrap().clone();
        let thread = SavedThread {
            project: "project".into(),
            title: "title".into(),
            session: s.id.clone(),
            process: s.process_id.clone(),
            project_id: s.project_id.clone(),
            peer: None,
        };
        app.startup.threads.push(thread.clone());
        assert!(!app.restore_opened_thread());
        app.startup.open_saved(&thread);
        assert!(app.startup.opened.is_some());
        app.startup.close_saved();
        assert!(!app.restore_opened_thread());
        for i in 0..3 {
            let mut stale = thread.clone();
            match i {
                0 => stale.process.push_str("_old"),
                1 => stale.session.push_str("_old"),
                _ => stale.project_id.push_str("_old"),
            }
            app.startup.threads.push(stale.clone());
            app.startup.open_saved(&stale);
            assert!(!app.restore_opened_thread());
        }
        assert!(app.mobile_screen == MobileScreen::Home);
        app.startup.open_saved(&thread);
        assert!(app.restore_opened_thread());
        assert!(app.mobile_screen == MobileScreen::Detail);

        // A peer's name maps to its permanent id only while no other id claims the name.
        let first = "host_00000000-0000-4000-8000-000000000001";
        let second = "host_00000000-0000-4000-8000-000000000002";
        let project = |id: &str,
                       host: Option<&str>,
                       host_id: Option<&str>,
                       remotes: serde_json::Value| {
            serde_json::json!({
                "project": {"id": id, "name": "P", "path": "/", "kind": "workspace", "host": host,
                    "contextRevision": 0, "hostId": host_id, "remotes": remotes},
                "processes": [], "worktrees": [], "timers": []
            })
        };
        let snapshot = patterm_protocol::workbench::WorkbenchSnapshot {
            projects: serde_json::from_value(serde_json::json!([
                project("box:p", Some("box"), Some(first), serde_json::json!([])),
                project("twin:p", Some("twin"), Some(first), serde_json::json!([])),
                project("local", None, None, serde_json::json!([
                    {"host": "twin", "hostId": second, "projectId": "twin:q", "contextRevision": 0}
                ])),
                project("old:p", Some("old"), None, serde_json::json!([])),
            ]))
            .unwrap(),
            harnesses: Vec::new(),
            sidebar_state: Default::default(),
            terminal_available: true,
        };
        let ids = workbench::peer_ids(&snapshot);
        assert_eq!(ids.get("box").map(String::as_str), Some(first));
        assert!(!ids.contains_key("twin"), "a name claimed by two hosts keeps nothing");
        assert!(!ids.contains_key("old"), "no permanent id, no mapping");

        // A paired host's saved thread opens only for the same permanent id, under any name.
        let index = app.sessions.iter().position(|x| x.id == s.id).unwrap();
        app.switch_session(None);
        let live = &mut app.sessions[index];
        live.host = Some("desk".into());
        live.id = format!("desk:{}", s.id);
        live.process_id = format!("desk:{}", s.process_id);
        app.peers = HashMap::from([("desk".into(), first.into())]);
        let remote = SavedThread {
            project: "project · box".into(),
            title: "title".into(),
            session: s.id.clone(),
            process: s.process_id.clone(),
            project_id: s.project_id.clone(),
            peer: Some(first.into()),
        };
        let reused = SavedThread {
            peer: Some(second.into()),
            ..remote.clone()
        };
        let named = SavedThread {
            session: format!("desk:{}", s.id),
            ..remote.clone()
        };
        assert!(remote.key().is_some() && remote.key() != reused.key());
        assert!(named.key().is_none(), "a name-qualified id is never a saved identity");
        assert!(remote.key() != thread.key(), "local and remote keys never meet");
        app.startup.threads = vec![remote.clone(), reused.clone()];
        app.startup.open_saved(&reused);
        assert!(!app.restore_opened_thread(), "the name was reused by another host");
        app.peers.clear();
        app.startup.open_saved(&remote);
        assert!(
            !app.restore_opened_thread(),
            "an unmapped name cannot vouch for a host"
        );
        app.peers = HashMap::from([("desk".into(), first.into())]);
        app.startup.open_saved(&remote);
        assert!(
            app.restore_opened_thread(),
            "saved as box, the same host renamed desk"
        );
        assert_eq!(app.selected_session_id, Some(format!("desk:{}", s.id)));
    }

    #[test]
    fn adversarial_duplicate_stream_and_delayed_snapshot_do_not_rewind() {
        let mut app = AppState::demo();
        let process = app.active_agent_process_id().unwrap().to_owned();
        let snapshot = ConversationUiState::demo_interactive().snapshot.unwrap();
        let revision = snapshot.revision;
        let conversation = AgentConversation {
            process_id: process.clone(),
            epoch: "origin".into(),
            harness: "codex".into(),
            capabilities: None,
            placement: None,
            sandbox: None,
            snapshot,
        };
        app.apply_conversation(conversation.clone());
        let delta: patterm_protocol::agents::ConversationEvents = serde_json::from_value(serde_json::json!({
            "processId": process, "epoch":"origin", "resync":false,
            "events":[{"revision":revision+1,"kind":"append","id":"row","delta":"once","messageKind":"text"}]
        })).unwrap();
        app.conversation.reading = true;
        app.apply_conversation_events(delta.clone());
        assert!(app.messages.is_empty());
        app.conversation.reading = false;
        app.finish_conversation_read();
        app.apply_conversation_events(delta);
        assert_eq!(app.messages.last().unwrap().text, "once");
        app.apply_conversation(conversation);
        assert_eq!(app.messages.last().unwrap().text, "once");

        // A checkpoint holds confirmed text, streamed deltas included, never an unsent prompt.
        app.messages.push(ChatRow {
            id: "pending".into(),
            role: Role::User,
            kind: MessageKind::Text,
            text: "unsent".into(),
            ..ChatRow::default()
        });
        app.conversation.optimistic.insert("pending".into(), None);
        let s = app.active_session().unwrap().clone();
        let (key, json) = app.checkpoint_rows().unwrap();
        let local = serde_json::to_string(&("thread", &s.project_id, &s.id, &process)).unwrap();
        assert_eq!(key, local, "local keys are unchanged");
        let rows = patterm_sync::cache::decode(&json, &process).unwrap();
        assert_eq!(rows.last().unwrap().text, "once");
        assert!(rows.iter().all(|m| m.id != "pending" && m.text != "unsent"));

        // Accepted and held prompts leave the optimistic set but stay the client's own
        // until the server echoes them: no checkpoint or leave preview may hold one.
        use patterm_protocol::conversation::Message;
        app.conn = ConnState::Live;
        app.conversation.optimistic.clear();
        for (id, outcome) in [("sent-a", "accepted"), ("sent-h", "held")] {
            app.messages.push(ChatRow {
                id: id.into(),
                role: Role::User,
                kind: MessageKind::Text,
                text: format!("{outcome} prompt"),
                ..ChatRow::default()
            });
            app.conversation.optimistic.insert(id.into(), None);
            app.on_agent_send_reply(id, Some(&serde_json::json!({ "delivery": outcome })));
            assert!(app.conversation.optimistic.is_empty(), "{outcome} confirms delivery");
            assert!(app.messages.iter().any(|r| r.id == id), "{outcome} stays on screen");
        }
        let saved = |app: &AppState| {
            patterm_sync::cache::decode(&app.checkpoint_rows().unwrap().1, &process)
                .unwrap()
                .into_iter()
                .map(|m| m.text)
                .collect::<Vec<_>>()
        };
        let before = saved(&app);
        assert!(before.contains(&"once".to_owned()));
        assert!(
            !before.iter().any(|t| t.ends_with(" prompt") || t == "unsent"),
            "{before:?}"
        );
        // The accepted prompt's echo streams in; the held one arrives with a snapshot.
        let echo = |id: &str, client: &str, text: &str| {
            let mut m = Message::new(id, Role::User, MessageKind::Text, text);
            m.client_message_id = Some(client.into());
            m
        };
        let next = app.conversation.snapshot.as_ref().unwrap().revision + 1;
        let replace: patterm_protocol::agents::ConversationEvents =
            serde_json::from_value(serde_json::json!({
                "processId": process, "epoch": "origin", "resync": false,
                "events": [{"revision": next, "kind": "replace",
                    "message": echo("native-a", "sent-a", "accepted prompt")}]
            }))
            .unwrap();
        app.apply_conversation_events(replace);
        assert!(!app.messages.iter().any(|r| r.id == "sent-a"));
        let after = saved(&app);
        assert!(
            after.contains(&"accepted prompt".to_owned()),
            "the echo is the server's: {after:?}"
        );
        assert!(
            !after.contains(&"held prompt".to_owned()),
            "still unechoed: {after:?}"
        );
        let mut snapshot = ConversationUiState::demo_interactive().snapshot.unwrap();
        snapshot.revision = next + 1;
        snapshot.messages = vec![
            Message::new("row", Role::Assistant, MessageKind::Text, "once"),
            echo("native-a", "sent-a", "accepted prompt"),
            echo("native-h", "sent-h", "held prompt"),
        ];
        let echoed = AgentConversation {
            process_id: process.clone(),
            epoch: "origin".into(),
            harness: "codex".into(),
            capabilities: None,
            placement: None,
            sandbox: None,
            snapshot,
        };
        app.apply_conversation(echoed.clone());
        assert_eq!(saved(&app), ["once", "accepted prompt", "held prompt"]);
        // Leaving keeps a display-only tail in memory, under the same rule.
        app.messages.push(ChatRow {
            id: "sent-b".into(),
            role: Role::User,
            kind: MessageKind::Text,
            text: "late prompt".into(),
            ..ChatRow::default()
        });
        app.conversation.optimistic.insert("sent-b".into(), None);
        app.on_agent_send_reply("sent-b", Some(&serde_json::json!({ "delivery": "held" })));
        app.switch_session(None);
        let tail: Vec<_> =
            app.previews.last().unwrap().rows.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(tail, ["once", "accepted prompt", "held prompt"]);
        app.switch_session(Some(s.id.clone()));
        app.apply_conversation(echoed);

        // A paired host's thread is stored under its permanent id, never its name.
        let first = "host_00000000-0000-4000-8000-000000000001";
        let second = "host_00000000-0000-4000-8000-000000000002";
        let index = app.sessions.iter().position(|x| x.id == s.id).unwrap();
        let name_as = |app: &mut AppState, name: &str| {
            let live = &mut app.sessions[index];
            live.host = Some(name.into());
            live.id = format!("{name}:{}", s.id);
            live.process_id = format!("{name}:{process}");
            app.selected_session_id = Some(live.id.clone());
            app.conversation.snapshot_owner = Some(live.process_id.clone());
        };
        name_as(&mut app, "box");
        assert!(app.checkpoint_rows().is_none(), "no permanent id, nothing stored");
        app.peers = HashMap::from([("box".into(), first.into())]);
        let (remote_key, remote_json) = app.checkpoint_rows().unwrap();
        assert_ne!(remote_key, key);
        name_as(&mut app, "desk");
        app.peers = HashMap::from([("desk".into(), first.into())]);
        assert_eq!(
            app.checkpoint_rows().unwrap(),
            (remote_key.clone(), remote_json.clone()),
            "a renamed host keeps its key and rows"
        );
        app.peers = HashMap::from([("desk".into(), second.into())]);
        assert_ne!(
            app.checkpoint_rows().unwrap().0,
            remote_key,
            "a reused name is another host"
        );
        let identity = |peer| {
            patterm_sync::cache::identity(Some((peer, "desk")), &format!("desk:{process}")).unwrap()
        };
        assert!(patterm_sync::cache::decode(&remote_json, &identity(first)).is_some());
        assert!(patterm_sync::cache::decode(&remote_json, &identity(second)).is_none());
        assert!(patterm_sync::cache::decode(&remote_json, &process).is_none());
        assert!(patterm_sync::cache::identity(None, &format!("desk:{process}")).is_none());
        assert!(patterm_sync::cache::identity(Some(("desk", "desk")), &process).is_none());
        app.conversation.snapshot_owner = Some("another".into());
        assert!(app.checkpoint_rows().is_none(), "only this process's own rows count");

        // Under queue pressure a checkpoint is saved only once the store confirms it, a
        // dropped or superseded send is never taken as saved, and every write that lands
        // carries the newest text for its key, in the order it was sent.
        use patterm_sync::cache::Ledger;
        let mut ledger = Ledger::default();
        let (queue, worker) = std::sync::mpsc::sync_channel::<(u64, String, String)>(2);
        let mut newest = HashMap::new();
        let mut disk: HashMap<String, String> = HashMap::new();
        let mut order: HashMap<String, usize> = HashMap::new();
        let rank = |json: &str| json.split(':').next().unwrap().parse::<usize>().unwrap();
        let mut land = |disk: &mut HashMap<String, String>, key: String, json: String| {
            let previous = order.insert(key.clone(), rank(&json)).unwrap_or(0);
            assert!(rank(&json) >= previous, "{key} went back from {previous} to {json}");
            disk.insert(key, json);
        };
        for round in 1..=6 {
            for k in 0..3 {
                let (key, json) = (format!("k{k}"), format!("{round}:{k}"));
                newest.insert(key.clone(), json.clone());
                assert!(ledger.stage(key, json));
            }
            for (seq, key, json) in ledger.take() {
                if queue.try_send((seq, key, json)).is_err() {
                    ledger.settled(seq, false);
                }
            }
            // A slow worker commits one write per round.
            if let Ok((seq, key, json)) = worker.try_recv() {
                land(&mut disk, key, json);
                ledger.settled(seq, true);
            }
            if round == 3 {
                // The socket goes, with its queue and every answer it owed.
                while worker.try_recv().is_ok() {}
                ledger.lost();
            }
        }
        for _ in 0..8 {
            for (seq, key, json) in ledger.take() {
                if queue.try_send((seq, key, json)).is_err() {
                    ledger.settled(seq, false);
                }
            }
            while let Ok((seq, key, json)) = worker.try_recv() {
                land(&mut disk, key, json);
                ledger.settled(seq, true);
            }
        }
        assert!(!ledger.ready());
        assert_eq!(disk, newest, "every key ends on its newest text");
        assert!(
            !ledger.stage("k0".into(), newest["k0"].clone()),
            "saved text is not sent again"
        );
        // A write the store keeps refusing is given up after a bounded number of sends.
        assert!(ledger.stage("k0".into(), "7:0".into()));
        let mut sends = 0;
        while let Some((seq, ..)) = ledger.take().pop() {
            sends += 1;
            ledger.settled(seq, false);
        }
        assert_eq!(sends, usize::from(Ledger::ATTEMPTS));
        assert!(ledger.stage("k0".into(), "7:0".into()), "given up is not saved");

        // A, B, A: returning to saved text after a different checkpoint writes it again,
        // whether B is in flight, evicted or lost, and a late answer for B changes nothing.
        let mut ledger = Ledger::default();
        let send = |ledger: &mut Ledger| {
            ledger.take().into_iter().map(|(seq, _, json)| (seq, json)).collect::<Vec<_>>()
        };
        ledger.stage("t".into(), "A".into());
        let [(a, _)] = send(&mut ledger)[..] else {
            panic!()
        };
        ledger.settled(a, true);
        assert!(!ledger.stage("t".into(), "A".into()));
        ledger.stage("t".into(), "B".into());
        let [(b, _)] = send(&mut ledger)[..] else {
            panic!()
        };
        assert!(
            ledger.stage("t".into(), "A".into()),
            "B is in flight: A must be written again"
        );
        let [(again, ref json)] = send(&mut ledger)[..] else {
            panic!()
        };
        assert_eq!(json, "A");
        ledger.settled(b, true);
        assert!(
            !ledger.ready(),
            "a delayed answer for B neither saves nor resends anything"
        );
        assert!(!ledger.stage("t".into(), "A".into()), "A is still in flight");
        ledger.settled(again, true);
        assert!(!ledger.stage("t".into(), "A".into()), "A confirmed after B");
        ledger.stage("t".into(), "B".into());
        for k in 0..4 {
            ledger.stage(format!("other{k}"), "x".into());
        }
        assert!(
            ledger.stage("t".into(), "A".into()),
            "B was evicted, but disk may hold it"
        );
        let mut ledger = Ledger::default();
        ledger.stage("t".into(), "A".into());
        let [(a, _)] = send(&mut ledger)[..] else {
            panic!()
        };
        ledger.settled(a, true);
        ledger.stage("t".into(), "B".into());
        send(&mut ledger);
        ledger.lost();
        assert!(
            ledger.stage("t".into(), "A".into()),
            "B's answer was lost with the socket"
        );
        let [(_, ref json)] = send(&mut ledger)[..] else {
            panic!()
        };
        assert_eq!(json, "A");
    }

    #[test]
    fn unseen_untyped_append_refreshes_instead_of_rendering_prose() {
        use patterm_protocol::agents::ConversationEvents;
        use patterm_protocol::conversation::{Message, Tool};
        use patterm_protocol::tool_family::ToolFamily;

        let mut app = AppState::demo();
        let process = app.active_agent_process_id().unwrap().to_owned();
        app.attach_net(NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        app.conn = ConnState::Live;

        let prose = Message::new(
            "prose",
            Role::Assistant,
            MessageKind::Text,
            "The grouped tool images are above; Blender is still rendering.",
        );
        let blender = Message {
            title: Some("Bash".into()),
            tool: Some(Tool {
                input: Some(serde_json::json!({ "command": "blender --background scene.blend" })),
                state: Some(serde_json::json!({ "status": "inProgress" })),
                ..Tool::new("commandExecution")
            }),
            ..Message::new(
                "cmd-blender",
                Role::Assistant,
                MessageKind::Tool,
                "Fra:1 Mem:128M | Blender stdout chunk",
            )
        };
        let mut snapshot = ConversationUiState::demo_interactive().snapshot.unwrap();
        snapshot.revision = 10;
        snapshot.status = DeliveryStatus::Working;
        snapshot.history_cursor = None;
        snapshot.messages = vec![prose.clone()];
        let conversation = |snapshot| AgentConversation {
            process_id: process.clone(),
            epoch: "origin".into(),
            harness: "codex".into(),
            capabilities: None,
            placement: None,
            sandbox: None,
            snapshot,
        };
        app.apply_conversation(conversation(snapshot.clone()));
        assert!(app.messages.iter().all(|row| row.id != "cmd-blender"));

        // The Blender command is older than the subscription's tail, so its
        // tool output delta names an unseen row without a message kind.
        let delta: ConversationEvents = serde_json::from_value(serde_json::json!({
            "processId": process, "epoch": "origin", "resync": false,
            "events": [{
                "revision": 11, "kind": "append", "id": "cmd-blender",
                "delta": "Fra:1 Mem:128M | Blender stdout chunk"
            }]
        }))
        .unwrap();
        app.apply_conversation_events(delta);
        assert!(
            app.messages.iter().all(|row| row.id != "cmd-blender"),
            "unseen tool output is not inserted as an assistant row"
        );
        assert!(
            !app.messages
                .iter()
                .any(|row| row.kind == MessageKind::Text && row.text.contains("Blender stdout")),
            "tool output must never flash as assistant prose"
        );
        assert!(
            app.conversation.reading,
            "an untyped append for an unseen row asks for the authoritative window"
        );

        // A burst during the read is covered by the returned revision.
        let read = app.conversation_read;
        for revision in 12..=43 {
            app.apply_conversation_events(
                serde_json::from_value(serde_json::json!({
                    "processId": process, "epoch": "origin", "resync": false,
                    "events": [{
                        "revision": revision, "kind": "append", "id": "cmd-blender",
                        "delta": "more output"
                    }]
                }))
                .unwrap(),
            );
        }
        assert_eq!(app.conversation_read, read);

        // The authoritative window restores the row with its real kind.
        app.conversation.reading = false;
        let mut restored = snapshot;
        restored.revision = 43;
        restored.messages = vec![prose, blender];
        app.apply_conversation(conversation(restored));
        app.finish_conversation_read();
        assert_eq!(app.conversation_read, read);
        assert!(!app.conversation.reading);
        let row = app
            .messages
            .iter()
            .find(|row| row.id == "cmd-blender")
            .expect("the refreshed tool row is shown");
        assert_eq!(row.kind, MessageKind::Tool);
        assert_eq!(row.text, "Fra:1 Mem:128M | Blender stdout chunk");
        assert_eq!(row.tool_family, Some(ToolFamily::Shell));
        assert!(
            !app.messages
                .iter()
                .any(|row| row.kind == MessageKind::Text && row.text.contains("Blender stdout")),
            "the restored row keeps the output in its tool row"
        );

        // A typed append still creates a genuine streamed row with its kind
        // and parent preserved.
        let typed: ConversationEvents = serde_json::from_value(serde_json::json!({
            "processId": process, "epoch": "origin", "resync": false,
            "events": [{
                "revision": 44, "kind": "append", "id": "child-note",
                "delta": "A genuine streamed reply", "messageKind": "reasoning",
                "parentId": "cmd-blender"
            }]
        }))
        .unwrap();
        app.apply_conversation_events(typed);
        let child = app
            .messages
            .iter()
            .find(|row| row.id == "child-note")
            .expect("typed append is created");
        assert_eq!(child.kind, MessageKind::Reasoning);
        assert_eq!(child.parent_id.as_deref(), Some("cmd-blender"));
        assert!(child.streaming);
    }

    #[test]
    fn correctness_switches_keep_private_drafts() {
        let mut app = AppState::demo();
        let a = app.selected_session_id.clone().unwrap();
        let b = app.sessions.iter().find(|s| s.id != a).unwrap().id.clone();
        app.composer = TextEdit::new("agent A only");
        app.select_session(&b);
        assert!(app.composer.text.is_empty());
        app.composer = TextEdit::new("agent B only");
        app.select_session(&a);
        assert_eq!(app.composer.text, "agent A only");
        app.select_session(&b);
        assert_eq!(app.composer.text, "agent B only");
    }

    #[test]
    fn correctness_bot_draft_belongs_to_recipient() {
        let mut app = AppState::demo();
        app.select_bot("assistant");
        app.bots.composer = TextEdit::new("unsent for assistant");
        app.select_bot("catwalk");
        assert!(app.bots.composer.text.is_empty());
        app.select_bot("assistant");
        assert_eq!(app.bots.composer.text, "unsent for assistant");
    }

    #[test]
    fn a_refused_agent_action_says_so_and_reads_the_thread_again() {
        let mut s = AppState::demo();
        s.attach_net(NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        s.conn = ConnState::Live;
        let claim = format!("agent_claim:{}", s.conversation.subscription);
        for (id, error, shown, reads) in [
            (
                "agent_configure:model",
                Some("Model unavailable"),
                "Model unavailable",
                true,
            ),
            (
                "agent_queue:message",
                None,
                "Could not change the queued message",
                true,
            ),
            ("agent_task_stop:task", None, "Could not stop the task", true),
            ("agent_goal:set", None, "Could not change the goal", true),
            ("agent_interrupt", None, "Could not stop the agent", true),
            ("agent_unsnooze", None, "Could not wake the agent", true),
            ("agent_dismiss_reminder", None, "Could not dismiss the reminder", true),
            (claim.as_str(), None, "Could not take control", false),
            ("term_paste:pty", None, "Could not paste into the terminal", false),
        ] {
            s.shell.feedback = None;
            s.conversation.reading = false;
            s.on_net_event(
                NetEvent::RpcReply {
                    id: id.into(),
                    ok: false,
                    result: None,
                    error: error.map(str::to_owned),
                },
                &mut rune::Tx::default(),
            );
            assert_eq!(
                s.shell.feedback,
                Some((shell::Feedback::ActionFailed(shown.into()), None)),
                "{id}"
            );
            assert_eq!(s.conversation.reading, reads, "{id}");
        }
    }

    #[test]
    fn an_action_taken_offline_says_so_and_changes_nothing() {
        let mut s = AppState::demo();
        s.conn = ConnState::Disconnected;
        let session = s.selected_session_id.clone().unwrap();
        let index = s.sessions.iter().position(|row| row.id == session).unwrap();
        s.sessions[index].status = "exited".into();
        s.sessions[index].snooze = Some(patterm_protocol::snooze::AgentSnooze {
            snoozed_at: Some("2026-12-14T09:00:00Z".into()),
            reminder: Some("Look again".into()),
        });
        s.conversation_status = DeliveryStatus::Working;
        s.demo_failed_send();
        s.select_bot("assistant");
        s.ask_close_session(&session);
        let todo = s.context.todos[0].id.clone();
        let shown = |s: &AppState| {
            format!(
                "{:?} {:?} {:?} {:?} {:?} {:?} {} {} {}",
                s.sessions[index],
                s.conversation.snapshot,
                s.conversation_status,
                s.context.todos,
                s.bots.focus,
                s.bots.messages(),
                s.messages.len(),
                s.conversation.send_failure("m_demo_failed").is_some(),
                s.shell.confirm.is_some()
            )
        };
        let before = shown(&s);
        let actions: [(&str, &dyn Fn(&mut AppState)); 17] = [
            ("wake", &|s| s.wake_agent()),
            ("dismiss", &|s| s.dismiss_snooze_reminder()),
            ("restart", &|s| s.restart_agent(false)),
            ("stop", &|s| s.interrupt_agent()),
            ("queue", &|s| {
                s.update_queue("queued_demo_1", patterm_protocol::agents::QueueAction::Cancel)
            }),
            ("task", &|s| s.stop_task("task_demo_1")),
            ("goal", &|s| s.goal_action("clear")),
            ("todo", &|s| {
                s.set_todo_status(&todo, patterm_protocol::context::TodoStatus::Completed)
            }),
            ("bot message", &|s| s.send_bot_message()),
            ("bot stop", &|s| s.interrupt_bot()),
            ("project", &|s| s.wake_project("proj_patterm")),
            ("message", &|s| s.send_chat_message()),
            ("retry", &|s| s.retry_send("m_demo_failed")),
            ("send again", &|s| s.send_uncertain_again()),
            ("bot retry", &|s| s.retry_bot_message("demo-failed-1")),
            ("close", &|s| s.accept_confirm()),
            ("close request", &|s| {
                s.answer_close_request(patterm_protocol::notifications::CloseRequestDecision::Close)
            }),
        ];
        for (name, action) in actions {
            s.shell.feedback = None;
            action(&mut s);
            assert!(
                matches!(&s.shell.feedback, Some((shell::Feedback::ActionFailed(text), None))
                    if text == "Not connected. Try again once Patterm reconnects."),
                "{name}"
            );
            assert_eq!(shown(&s), before, "{name}");
        }
    }

    #[test]
    fn a_failed_thread_read_is_retried_before_it_is_shown() {
        let mut s = AppState::demo();
        s.attach_net(NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        s.conn = ConnState::Live;
        s.tab = Tab::Conversation;
        let process = s.active_agent_process_id().unwrap().to_owned();
        s.subscribed_agent_process = Some(process.clone());
        s.conversation.reading = false;
        let tx = &mut rune::Tx::default();
        let mut now = 0.0;
        s.refresh_conversation();
        // Each wait is twice the last, and the thread is never left unread.
        for (shown, wait) in [(false, 1.0), (false, 2.0), (true, 4.0), (true, 8.0)] {
            assert!(s.conversation.reading);
            s.on_net_event(
                NetEvent::RpcReply {
                    id: format!("conv:{}:{process}", s.conversation_read),
                    ok: false,
                    result: None,
                    error: Some("Host unavailable".into()),
                },
                tx,
            );
            assert_eq!(s.conversation_error.is_some(), shown);
            s.conversation_read_poll(now, tx);
            s.conversation_read_poll(now + wait - 0.1, tx);
            assert!(!s.conversation.reading);
            now += wait;
            s.conversation_read_poll(now, tx);
        }
        assert!(s.conversation.reading);
        s.on_net_event(
            NetEvent::RpcReply {
                id: format!("conv:{}:{process}", s.conversation_read),
                ok: true,
                result: Some(serde_json::json!(AgentConversation {
                    process_id: process,
                    epoch: "back".into(),
                    harness: "claude".into(),
                    capabilities: None,
                    snapshot: ConversationUiState::demo_interactive().snapshot.unwrap(),
                    placement: None,
                    sandbox: None,
                })),
                error: None,
            },
            tx,
        );
        assert_eq!(s.conversation_error, None);
        assert_eq!(s.conversation.read_failures, 0);
    }

    #[test]
    fn opening_a_thread_recovers_the_empty_window_after_server_restart() {
        for process in ["process_7", "peer:process_7"] {
            let mut s = AppState::demo();
            s.attach_net(NetClient::connect(
                "http://127.0.0.1:9".into(),
                std::sync::Arc::new(|_| {}),
            ));
            s.conn = ConnState::Live;
            s.sessions[0].process_id = process.into();
            let id = s.sessions[0].id.clone();
            s.select_session(&id);
            let mut tx = rune::Tx::default();
            let first = format!("agent_sub:{}", s.conversation.subscription);
            let mut snapshot = ConversationUiState::demo_interactive().snapshot.unwrap();
            snapshot.messages.clear();
            snapshot.revision = 0;
            snapshot.history_cursor = None;
            let mut window = AgentConversation {
                process_id: process.into(),
                epoch: String::new(),
                harness: "codex".into(),
                capabilities: None,
                placement: None,
                sandbox: None,
                snapshot,
            };
            let empty = serde_json::json!({"controlling":true,"conversation":window});
            s.on_net_event(
                NetEvent::RpcReply {
                    id: first.clone(),
                    ok: true,
                    result: Some(empty.clone()),
                    error: None,
                },
                &mut tx,
            );
            assert!(s.conversation.reading, "the sleeping thread needs a live snapshot");
            let wake = format!("agent_sub:{}", s.conversation.subscription);
            assert_ne!(wake, first);
            s.on_net_event(
                NetEvent::RpcReply {
                    id: first,
                    ok: true,
                    result: Some(empty.clone()),
                    error: None,
                },
                &mut tx,
            );
            assert!(s.conversation.reading, "late passive reply ignored");
            window.epoch = "awake".into();
            window.snapshot.messages.push(patterm_protocol::conversation::Message::new(
                "row",
                Role::Assistant,
                MessageKind::Text,
                "restored reply",
            ));
            s.on_net_event(
                NetEvent::RpcReply {
                    id: wake,
                    ok: true,
                    result: Some(serde_json::json!({"controlling":true,"conversation":window})),
                    error: None,
                },
                &mut tx,
            );
            assert_eq!(s.messages[0].text, "restored reply");
            assert!(!s.conversation.reading);

            // A real empty conversation has its own epoch. No second read is needed.
            window.snapshot.messages.clear();
            s.refresh_conversation();
            s.on_net_event(
                NetEvent::RpcReply {
                    id: format!("conv:{}:{process}", s.conversation_read),
                    ok: true,
                    result: Some(serde_json::json!(window)),
                    error: None,
                },
                &mut tx,
            );
            assert!(!s.conversation.reading);
            assert!(s.messages.is_empty());

            // HTTP fallback while another tab is showing must wait for the user.
            s.open_tab(Tab::Settings);
            s.refresh_conversation();
            s.on_net_event(
                NetEvent::RpcReply {
                    id: format!("conv:{}:{process}", s.conversation_read),
                    ok: true,
                    result: Some(empty["conversation"].clone()),
                    error: None,
                },
                &mut tx,
            );
            assert!(!s.conversation.reading);
            s.open_tab(Tab::Conversation);
            assert!(s.conversation.reading);
            s.on_net_event(
                NetEvent::RpcReply {
                    id: format!("agent_sub:{}", s.conversation.subscription),
                    ok: true,
                    result: Some(empty.clone()),
                    error: None,
                },
                &mut tx,
            );
            assert!(!s.conversation.reading);
            assert!(s.conversation_error.is_some());

            // A second restart with an unsuccessful wake must stop after one attempt, and
            // give the server's reason.
            let mut empty = empty;
            empty["wake_error"] = "its folder is missing".into();
            s.unsubscribe_agent();
            s.select_session(&id);
            for _ in 0..2 {
                s.on_net_event(
                    NetEvent::RpcReply {
                        id: format!("agent_sub:{}", s.conversation.subscription),
                        ok: true,
                        result: Some(empty.clone()),
                        error: None,
                    },
                    &mut tx,
                );
            }
            assert!(!s.conversation.reading);
            assert_eq!(s.conversation_error.as_deref(), Some("its folder is missing"));
        }
    }

    #[test]
    fn library_selection_is_passive_and_tablet_layout_binds_only_once() {
        let mut s = AppState::demo();
        s.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        s.conn = ConnState::Live;
        s.workbench_failures = 1;
        s.tab = Tab::Terminal;
        s.selected_pty_id = Some("term".into());
        s.ensure_terminal_subscribed();
        assert!(s.subscribed_pty_process.is_none());
        s.workbench_failures = 0;
        s.workbench_rebind = true;
        s.finish_workbench_rebind();
        assert_eq!(s.subscribed_pty_process.as_deref(), Some("term"));
        s.release_terminal();
        // A failed refresh leaves a workspace that has already loaded usable.
        s.workbench_failures = 1;
        assert!(!s.can_mutate());
        s.held_workbench = Some(HeldWorkbench {
            epoch: "e1".into(),
            version: 1,
            snapshot: patterm_protocol::workbench::WorkbenchSnapshot {
                projects: Vec::new(),
                harnesses: Vec::new(),
                sidebar_state: Default::default(),
                terminal_available: true,
            },
        });
        s.workbench_rebind = true;
        s.workbench_read_failed();
        assert!(s.workbench_retrying() && s.can_mutate());
        assert_eq!(s.subscribed_pty_process.as_deref(), Some("term"));
        s.release_terminal();
        s.held_workbench = None;
        s.workbench_failures = 0;
        s.tab = Tab::Conversation;
        s.release_visible_agent();
        s.startup.ready = true;
        s.startup.phone.set(Some(true));
        s.apply_layout_change();
        let session = s.sessions[0].clone();
        s.select_project(&session.project_id);
        assert!(s.subscribed_agent_process.is_none());
        s.select_session(&session.id);
        assert_eq!(s.subscribed_agent_process.as_ref(), Some(&session.process_id));
        s.open_mobile_home();
        assert!(s.subscribed_agent_process.is_none());
        assert!(s.conversation.subscription.is_empty());
        assert_eq!(s.selected_session_id.as_ref(), Some(&session.id));
        s.select_session(&session.id);
        // The phone's Bots tab hides the thread: release it, and keep rebinds from reclaiming it.
        s.open_mobile_section(MobileSection::Bots);
        assert!(s.subscribed_agent_process.is_none());
        s.rebind_live_subscriptions();
        assert!(s.subscribed_agent_process.is_none());
        s.open_mobile_section(MobileSection::Threads);
        s.select_session(&session.id);
        assert_eq!(s.subscribed_agent_process.as_ref(), Some(&session.process_id));
        s.conversation.observing = false;
        s.open_mention(&conversation::MentionLink::Bot("assistant".into()));
        assert!(s.subscribed_agent_process.is_none());
        assert!(!s.conversation_controlling());
        s.open_mobile_section(MobileSection::Threads);
        s.select_session(&session.id);
        assert_eq!(s.subscribed_agent_process.as_ref(), Some(&session.process_id));
        s.open_tab(Tab::ProjectPages);
        s.open_mobile_section(MobileSection::Projects);
        assert!(s.subscribed_agent_process.is_none());
        s.tab = Tab::Conversation;
        s.startup.phone.set(Some(false));
        s.apply_layout_change();
        assert!(s.subscribed_agent_process.take().is_some());
        // A failed subscribe clears the process. It must not be retried on each frame.
        s.apply_layout_change();
        assert!(s.subscribed_agent_process.is_none());
    }

    #[test]
    fn correctness_thread_selects_owning_project() {
        let mut app = AppState::demo();
        let mut other = app.sessions[0].clone();
        other.project_id = app.projects[1].id.clone();
        other.id = "another-session".into();
        app.sessions.push(other.clone());
        app.select_session(&other.id);
        assert_eq!(app.selected_project_id, Some(other.project_id.clone()));
        assert_eq!(app.context.session_key.as_ref().unwrap().0, other.project_id);
        assert_eq!(app.selected_session_id, Some(other.id));
    }

    #[test]
    fn correctness_disconnected_never_accepts_prompts_or_invents_records() {
        let mut app = AppState::live();
        let (sent, received) = std::sync::mpsc::channel();
        let net = crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(move |event| {
                if let NetEvent::RpcReply { id, ok, error, .. } = event {
                    let _ = sent.send((id, ok, error));
                }
            }),
        );
        app.attach_net(net.clone());
        app.on_net_event(
            NetEvent::Disconnected {
                reason: "offline".into(),
            },
            &mut rune::Tx::default(),
        );
        net.send(NetCommand::HttpPost {
            id: "write".into(),
            path: "/synthetic".into(),
            body: None,
        });
        net.send(NetCommand::Rpc {
            id: "rpc".into(),
            tool: "synthetic".into(),
            arguments: serde_json::json!({}),
        });
        for expected in ["write", "rpc"] {
            let (id, ok, error) = received.try_recv().expect("rejected before dispatch");
            assert_eq!(id, expected);
            assert!(!ok && error.unwrap().starts_with("Not sent"));
        }
        app.selected_project_id = Some("project".into());
        app.selected_session_id = Some("session".into());
        app.composer = TextEdit::new("still mine");
        app.send_chat_message();
        assert_eq!(app.composer.text, "still mine");
        assert!(app.messages.is_empty());
        app.ensure_context_loaded();
        app.ensure_session_context_loaded();
        app.context.todo_draft = TextEdit::new("not submitted");
        app.create_todo(false);
        app.spawn_drawer_terminal();
        assert_eq!(app.context.todo_draft.text, "not submitted");
        assert!(app.processes.is_empty());
        assert!(app.context.todos.is_empty() && app.context.session_worktrees.is_empty());
    }
}
