//! Modular application state, navigation, demo fixtures, and live event dispatch.

pub mod bots;
pub mod chat_row;
pub mod context;
pub mod conversation;
pub mod diff;
pub mod gallery;
pub mod images;
pub mod palette;
pub mod routines;
pub mod settings;
pub mod shell;
pub mod terminal;
pub mod types;
pub mod usage;
pub mod uuid;
mod wire;
#[cfg(target_arch = "wasm32")]
mod preview;
pub mod workbench;

use std::collections::{HashMap, HashSet};

use patterm_protocol::agents::AgentConversation;
use patterm_protocol::conversation::{MessageKind, Role};
use patterm_protocol::diffs::{DiffFileContents, DiffScope, DiffSummary};
use patterm_protocol::projects::ProjectKind;
use patterm_protocol::socket::{ControlChange, TerminalStreamFailed};
use patterm_protocol::status_labels::StatusLabelColor;
use patterm_protocol::terminals::TerminalSubscribed;
use patterm_protocol::workbench::{WorkbenchPatch, WorkbenchRead};
use rune::TextEdit;
use rune_kit::diff::{DiffMode, DiffState, FileDiff};

use crate::figure::FigureHost;
use crate::net::{NetClient, NetCommand, NetEvent, default_server_url};
use crate::terminal::TerminalGrid;

pub use self::bots::BotsState;
pub use self::shell::MobileSection;
pub use self::types::{
    BotEntry, BotItem, BotSessionEntry, ChatRow, ConnState, MobileScreen, ProcessEntry,
    ProjectEntry, SessionEntry, SidebarMode, StatusLabelEntry, Tab, WorktreeEntry,
};
use self::conversation::ConversationUiState;
use self::workbench::{HeldWorkbench, PatchOutcome};

pub struct AppState {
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
    pub selected_session_id: Option<String>,
    pub selected_pty_id: Option<String>,
    pub selected_worktree_id: Option<String>,

    pub bots: BotsState,
    pub gallery: gallery::Gallery,
    pub context: context::ContextState,
    /// Command palette, hero launcher, sidebar view toggles and ContextHeader popovers.
    pub nav: palette::NavUiState,
    pub settings: settings::SettingsUiState,
    pub routines: routines::RoutinesUiState,
    pub usage: usage::UsageUiState,

    pub messages: Vec<ChatRow>,
    pub expanded_rows: HashSet<String>,
    pub conversation_status: String,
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
    drafts: HashMap<String, conversation::SessionDraft>,
    supplemental_files: HashMap<conversation::UploadOwner, Vec<conversation::ComposerAttachment>>,
    pub password: TextEdit,

    pub terminal_grid: TerminalGrid,
    pub terminal_controlling: bool,
    terminal_control_seen: bool,
    pub terminal_subscribe_seq: u32,
    pub(crate) conversation_read: u64,
    pub terminal_resize_seq: u32,
    pub terminal_cols_rows: (u16, u16),

    pub diff_state: DiffState,
    pub diff_scope: DiffScope,
    pub diff_mode: DiffMode,
    pub diff_summary_label: String,
    pub diff_file_diffs: Vec<(String, FileDiff)>,
    pub diff_loading: bool,
    pub diff_error: Option<String>,
    /// The changed-file tree, filters and open file.
    pub diff_review: diff::DiffReview,

    pub figure: FigureHost,
    /// Decoded project logos, bot pictures and faces, shared by content.
    pub images: rune::ImageCache,
    pub media: images::MediaStore,
    pub net: Option<NetClient>,
    pub next_msg_seq: u64,
    pub pending_reconnect_after_s: Option<f64>,
    pub pending_reconnect_at: Option<f64>,
    pub(crate) subscribed_agent_process: Option<String>,
    pub(crate) subscribed_pty_process: Option<String>,
    pub(crate) diff_loaded_for: Option<(String, DiffScope)>,
    held_workbench: Option<HeldWorkbench>,
    workbench_generation: u64,
    workbench_fetch_in_flight: bool,
    workbench_fetch_dirty: bool,
    live_hydrated: bool,
}

/// A small SVG data URL standing in for a project's uploaded logo in the offline demo.
const DEMO_RUNE_LOGO: &str = "data:image/svg+xml;utf8,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'%3E%3Crect width='24' height='24' rx='5' fill='%237c3aed'/%3E%3Cpath d='M7 18V6h6a3.5 3.5 0 0 1 0 7H7m6 0 4 5' fill='none' stroke='white' stroke-width='2.2' stroke-linecap='round' stroke-linejoin='round'/%3E%3C/svg%3E";

impl AppState {
    /// Clean empty state for live desktop/browser startup: zero demo messages, composer text,
    /// bots, notifications, diffs, or context fixtures are ever constructed in live mode.
    pub fn live() -> Self {
        let mut diff_state = DiffState::new(Vec::new());
        diff_state.set_mode(DiffMode::Split);
        Self {
            server_url: default_server_url(),
            conn: ConnState::Connecting,
            conn_detail: "Connecting...".into(),
            auth_error: None,
            tab: Tab::Conversation,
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
            selected_session_id: None,
            selected_pty_id: None,
            selected_worktree_id: None,
            bots: BotsState::live(),
            gallery: gallery::Gallery::default(),
            context: context::ContextState::live(),
            nav: palette::NavUiState::live(),
            settings: settings::SettingsUiState::live(),
            routines: routines::RoutinesUiState::live(),
            usage: usage::UsageUiState::live(),
            messages: Vec::new(),
            expanded_rows: HashSet::new(),
            conversation_status: "idle".into(),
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
            terminal_grid: TerminalGrid::empty(92, 26),
            terminal_controlling: false,
            terminal_control_seen: false,
            terminal_subscribe_seq: 0,
            conversation_read: 0,
            terminal_resize_seq: 1,
            terminal_cols_rows: (92, 26),
            diff_state,
            diff_scope: DiffScope::Branch,
            diff_mode: DiffMode::Split,
            diff_summary_label: "No changes".into(),
            diff_file_diffs: Vec::new(),
            diff_loading: false,
            diff_error: None,
            diff_review: diff::DiffReview::default(),
            figure: FigureHost::demo(),
            images: rune::ImageCache::new(std::sync::Arc::new(|| {})),
            media: images::MediaStore::default(),
            net: None,
            next_msg_seq: 1,
            pending_reconnect_after_s: None,
            pending_reconnect_at: None,
            subscribed_agent_process: None,
            subscribed_pty_process: None,
            diff_loaded_for: None,
            held_workbench: None,
            workbench_generation: 0,
            workbench_fetch_in_flight: false,
            workbench_fetch_dirty: false,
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
                logo: None,
            },
            ProjectEntry {
                id: "proj_rune".into(),
                name: "rune-ui".into(),
                path: "~/Dev/rune".into(),
                kind: ProjectKind::Workspace,
                host: Some("mac-studio".into()),
                // A saved logo, so the offline demo exercises `ProjectLogo.vue`'s image path.
                logo: Some(DEMO_RUNE_LOGO.into()),
            },
        ];

        let sessions = vec![
            SessionEntry {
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
            },
            SessionEntry {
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
            },
            SessionEntry {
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
            },
            SessionEntry {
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
            },
            SessionEntry {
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
            },
            SessionEntry {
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
            server_url: default_server_url(),
            conn: ConnState::Demo,
            conn_detail: "Offline Demo".into(),
            auth_error: None,
            tab: Tab::Conversation,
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
            context: context::ContextState::demo("proj_patterm", "sess_rune_spike"),
            nav: palette::NavUiState::demo(),
            settings: settings::SettingsUiState::demo(),
            routines: routines::RoutinesUiState::demo(),
            usage: usage::UsageUiState::demo(),
            messages,
            expanded_rows: HashSet::new(),
            conversation_status: "streaming".into(),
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
            terminal_grid: TerminalGrid::sample_demo(),
            terminal_controlling: true,
            terminal_control_seen: false,
            terminal_subscribe_seq: 0,
            conversation_read: 0,
            terminal_resize_seq: 1,
            terminal_cols_rows: (92, 26),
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
            figure: FigureHost::demo(),
            images: rune::ImageCache::new(std::sync::Arc::new(|| {})),
            media: images::MediaStore::default(),
            net: None,
            next_msg_seq: 1,
            pending_reconnect_after_s: None,
            pending_reconnect_at: None,
            subscribed_agent_process: None,
            subscribed_pty_process: None,
            diff_loaded_for: None,
            held_workbench: None,
            workbench_generation: 0,
            workbench_fetch_in_flight: false,
            workbench_fetch_dirty: false,
            live_hydrated: false,
        }
    }

    pub fn load_demo_data(&mut self) {
        let net = self.net.clone();
        let url = self.server_url.clone();
        *self = Self::demo();
        self.net = net;
        self.server_url = url;
        self.conn = ConnState::Demo;
        self.conn_detail = "Demo preview".into();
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
    }

    pub(super) fn can_mutate(&self) -> bool {
        matches!(self.conn, ConnState::Live | ConnState::Demo)
    }

    pub fn reconnecting(&self) -> bool {
        self.conn == ConnState::Disconnected
            || (self.net.is_some() && self.conn == ConnState::Connecting)
    }

    pub fn show_sign_in(&self) -> bool {
        self.conn == ConnState::AuthRequired
    }

    pub fn poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        #[cfg(target_arch = "wasm32")]
        self.poll_intent(tx);
        let mut changed = self.figure.poll(now, tx);
        if let Some(call) = self.bot_voice()
            && (self.tab != Tab::Bots || self.bots.selected_bot_id.as_deref() != Some(&call.bot_id))
        {
            self.end_bot_voice();
            changed = true;
        }
        changed |= self.bots_poll(now, tx);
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
                }
            } else {
                tx.wake_after(std::time::Duration::from_secs_f64(
                    (deadline - now).max(0.05),
                ));
            }
        }
        changed
    }

    pub fn open_mobile_home(&mut self) {
        self.end_bot_voice();
        self.mobile_screen = MobileScreen::Home;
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
        let session = location.session.filter(|id| {
            self.sessions
                .iter()
                .any(|s| s.id == *id && s.project_id == location.project)
        });
        self.tab = Tab::Conversation;
        if self.selected_project_id.as_ref() == Some(&location.project) {
            self.switch_session(session);
            self.ensure_session_context_loaded();
        } else {
            self.bind_project(&location.project, session);
        }
        self.shell.mobile_section = location.section;
        self.mobile_screen = location.screen;
        self.nav.sidebar.all_agents = location.all;
        self.context.page = location.page;
        if let Some(id) = location
            .bot
            .filter(|id| self.bots.bots.iter().any(|b| b.id == *id))
        {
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
            self.worktrees
                .iter()
                .any(|w| w.project_id == location.project && w.id == *id)
        }) {
            self.bind_worktree(&id);
        }
        if location.tab != Tab::Figure {
            self.open_tab(location.tab);
        }
    }

    pub fn handle_browser_popstate(&mut self) {
        if let Some(location) = crate::history::read_location() {
            self.restore_location(location);
            return;
        }
        if self.shell.bot_picker_open {
            self.shell.bot_picker_open = false;
        } else if self.project_menu_open {
            self.project_menu_open = false;
        } else if self.mobile_screen == MobileScreen::Detail {
            self.mobile_screen = MobileScreen::Home;
            self.drawer_open = false;
            self.project_menu_open = false;
            if self.shell.mobile_section != MobileSection::Context {
                self.shell.mobile_section = MobileSection::Threads;
            }
        }
    }

    fn enter_mobile_detail(&mut self) {
        if self.mobile_screen == MobileScreen::Home {
            self.mobile_screen = MobileScreen::Detail;
            crate::history::push_detail();
        }
    }

    pub fn open_tab(&mut self, tab: Tab) {
        if tab.is_standalone() && !self.tab.is_standalone() {
            self.shell.last_workbench_tab = self.tab;
        }
        if tab == Tab::Terminal {
            // One terminal surface at a time: the full page replaces the drawer.
            self.shell.terminal_drawer_open = false;
        }
        self.tab = tab;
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
                if let (Some(net), Some(proc_id)) = (
                    self.net.clone(),
                    self.active_agent_process_id().map(str::to_owned),
                ) {
                    if self.conn == ConnState::Live {
                        self.fetch_and_subscribe_agent(net, &proc_id);
                    }
                }
            }
            Tab::Figure => {}
            Tab::ProjectPages => self.ensure_context_loaded(),
            Tab::NewConversation => {}
            Tab::Settings => self.ensure_settings_loaded(),
            Tab::Routines => self.ensure_routines_loaded(),
            Tab::Usage => self.ensure_usage_loaded(),
        }
    }

    pub fn open_mobile_tab(&mut self, tab: Tab) {
        self.open_tab(tab);
        self.enter_mobile_detail();
        self.drawer_open = false;
        self.project_menu_open = false;
    }

    pub fn toggle_row_expanded(&mut self, key: &str) {
        if !self.expanded_rows.remove(key) {
            self.expanded_rows.insert(key.to_owned());
        }
    }

    pub fn select_project(&mut self, project_id: &str) {
        let session = self
            .sessions
            .iter()
            .find(|s| s.project_id == project_id)
            .map(|s| s.id.clone());
        self.bind_project(project_id, session);
    }

    fn bind_project(&mut self, project_id: &str, session: Option<String>) {
        if self.selected_project_id.as_deref() != Some(project_id) {
            if let Some(previous) = &self.selected_project_id {
                self.shell.launch_drafts.insert(
                    previous.clone(),
                    std::mem::take(&mut self.shell.launch_prompt),
                );
            }
            self.shell.launch_prompt = self
                .shell
                .launch_drafts
                .remove(project_id)
                .unwrap_or_default();
            self.shell.launch_worktree = None;
            self.shell.launch_error = None;
        }
        self.selected_project_id = Some(project_id.to_owned());
        self.drawer_open = false;
        self.project_menu_open = false;
        self.shell.project_combo.close();
        self.switch_session(session);
        if self.tab == Tab::Conversation {
            if let Some(id) = self.selected_session_id.clone() {
                self.bind_session(&id);
            }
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
            self.terminal_grid.clear_for_process("");
        }
        if let Some(wt_id) = self
            .worktrees
            .iter()
            .find(|w| w.project_id == project_id)
            .map(|w| w.id.clone())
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
    }

    pub fn select_session(&mut self, session_id: &str) {
        self.drawer_open = false;
        self.project_menu_open = false;
        self.tab = Tab::Conversation;
        self.sync_gallery();
        let Some(project) = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map(|s| s.project_id.clone())
        else {
            return;
        };
        if self.selected_project_id.as_ref() != Some(&project) {
            self.bind_project(&project, Some(session_id.to_owned()));
        } else {
            self.bind_session(session_id);
        }
        // The conversation header shows worktree/link/todo/scratchpad chips at rest, so load
        // the session context whether or not the sidebar is open (`ContextHeader.vue:161-171`).
        self.ensure_session_context_loaded();
        self.enter_mobile_detail();
    }

    fn bind_session(&mut self, session_id: &str) {
        self.switch_session(Some(session_id.to_owned()));

        let proc_id = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map(|s| s.process_id.clone());

        if let (Some(net), Some(proc_id)) = (self.net.clone(), proc_id) {
            if !proc_id.is_empty() && self.conn == ConnState::Live {
                self.fetch_and_subscribe_agent(net, &proc_id);
                return;
            }
        }
    }

    pub fn select_pty(&mut self, pty_id: &str) {
        self.drawer_open = false;
        self.project_menu_open = false;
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

    fn bind_pty(&mut self, pty_id: &str) {
        let changed = self.selected_pty_id.as_deref() != Some(pty_id);
        self.selected_pty_id = Some(pty_id.to_owned());
        if changed {
            self.release_terminal();
            self.terminal_grid.clear_for_process(pty_id);
        }
        if self.tab == Tab::Terminal {
            self.ensure_terminal_subscribed();
        }
    }

    pub fn select_worktree(&mut self, worktree_id: &str) {
        self.drawer_open = false;
        self.project_menu_open = false;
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

    pub fn reconnect(&mut self) {
        if let Some(net) = &self.net {
            self.conn = ConnState::Connecting;
            self.conn_detail = "Reconnecting...".into();
            net.send(NetCommand::Reconnect);
        }
    }

    pub fn active_project(&self) -> Option<&ProjectEntry> {
        self.selected_project_id
            .as_ref()
            .and_then(|id| self.projects.iter().find(|p| &p.id == id))
            .or_else(|| self.projects.first())
    }

    pub fn project_snoozed(&self, id: &str) -> bool {
        self.shell
            .project_snoozes
            .get(id)
            .and_then(|until| until.parse::<jiff::Timestamp>().ok())
            .is_some_and(|until| until.as_second() > routines::now_secs())
    }

    pub fn active_session(&self) -> Option<&SessionEntry> {
        let id = self.selected_session_id.as_ref()?;
        self.sessions
            .iter()
            .find(|s| &s.id == id && Some(&s.project_id) == self.selected_project_id.as_ref())
    }

    pub fn active_agent_process_id(&self) -> Option<&str> {
        self.active_session()
            .map(|s| s.process_id.as_str())
            .filter(|id| !id.is_empty())
    }

    /// The project's workbench context revision, or 0 before the first snapshot.
    pub(crate) fn workbench_context_revision(&self, project_id: &str) -> u64 {
        self.held_workbench
            .as_ref()
            .and_then(|held| {
                held.snapshot
                    .projects
                    .iter()
                    .find(|pw| pw.project.project.id == project_id)
            })
            .map(|pw| pw.project.context_revision.max(0) as u64)
            .unwrap_or(0)
    }

    fn request_workbench_sync(&mut self, force_full: bool) {
        if self.workbench_fetch_in_flight {
            self.workbench_fetch_dirty = true;
            return;
        }
        let Some(net) = &self.net else { return };
        let path = if force_full {
            "/api/workbench".to_owned()
        } else {
            self.held_workbench
                .as_ref()
                .map(HeldWorkbench::catchup_path)
                .unwrap_or_else(|| "/api/workbench".to_owned())
        };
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
            NetEvent::AuthRequired { detail } => {
                self.end_bot_voice();
                self.close_project_action();
                self.shell.waking.clear();
                self.shell.wake_error = None;
                self.gallery = gallery::Gallery::default();
                self.media = images::MediaStore::default();
                self.conversation.older = Default::default();
                self.mark_delivery_interrupted();
                #[cfg(target_arch = "wasm32")]
                self.clear_tab_previews();
                self.previews.clear();
                self.conversation.snapshot_owner = None;
                self.wire = wire::Windows::default();
                self.context_invalidate();
                self.conn = ConnState::AuthRequired;
                self.conn_detail = if detail.is_empty() {
                    "Sign in required".into()
                } else {
                    detail
                };
            }
            NetEvent::Connected => {
                self.conn = ConnState::Live;
                self.conn_detail = "Connected".into();
                self.auth_error = None;
                self.pending_reconnect_at = None;
                self.pending_reconnect_after_s = None;
                self.subscribed_agent_process = None;
                self.subscribed_pty_process = None;
                self.diff_loaded_for = None;
                self.workbench_fetch_in_flight = false;
                self.workbench_fetch_dirty = false;
                if !self.live_hydrated {
                    self.clear_demo_state_for_live();
                }
                self.terminal_controlling = false;
                self.conversation.observing = true;
                self.context_invalidate();
                self.settings_on_connected();
                self.bots_on_connected();
                self.routines.loaded = false;
                self.usage.loaded_days = None;
                match self.tab {
                    Tab::Routines => self.ensure_routines_loaded(),
                    Tab::Usage => self.ensure_usage_loaded(),
                    _ => {}
                }
                // A "current" reply carries no snapshot, so it cannot rebuild socket subscriptions.
                self.request_workbench_sync(true);
                self.request_notifications();
            }
            NetEvent::Disconnected { reason } => {
                self.end_bot_voice();
                self.close_project_action();
                self.shell.waking.clear();
                self.shell.wake_error = None;
                self.gallery = gallery::Gallery::default();
                self.media = images::MediaStore::default();
                self.conversation.older = Default::default();
                self.mark_delivery_interrupted();
                self.conversation_read = self.conversation_read.wrapping_add(1);
                self.terminal_controlling = false;
                self.conversation.observing = true;
                self.conn = ConnState::Disconnected;
                self.conn_detail = reason;
                self.subscribed_agent_process = None;
                self.subscribed_pty_process = None;
                self.workbench_fetch_in_flight = false;
                self.workbench_fetch_dirty = false;
                #[cfg(target_arch = "wasm32")]
                {
                    self.intent = preview::Intent::default();
                    self.pending_reconnect_after_s = Some(2.5);
                    tx.wake_after(std::time::Duration::from_secs_f64(2.5));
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
                #[cfg(target_arch = "wasm32")]
                if id.starts_with("preview:") {
                    self.complete_intent(&id, result.filter(|_| ok));
                    return;
                }
                if let Some(token) = id.strip_prefix("interaction:") {
                    self.interaction_reply(token, ok, error);
                    return;
                }
                if let Some(request) = id.strip_prefix("older:") {
                    self.older_reply(request, result.filter(|_| ok), error);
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
                        self.apply_conversation(conv);
                    } else {
                        self.conversation_loading = false;
                        self.conversation_error =
                            Some(error.unwrap_or_else(|| "Conversation unavailable".into()));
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
                    if let Some(sub) = sub {
                        if !self.conversation.control_seen {
                            self.conversation.observing = !sub.controlling;
                        }
                        let process = self.active_agent_process_id().map(str::to_owned);
                        if let Some(conv) = process.and_then(|id| self.wire.restore(&id, sub)) {
                            self.apply_conversation(conv);
                            self.finish_conversation_read();
                        } else {
                            // Legacy servers, paired agents, evictions and oversized payloads.
                            self.refresh_conversation();
                        }
                    } else {
                        self.conversation_loading = false;
                        self.subscribed_agent_process = None;
                        self.conversation.observing = true;
                        self.conversation_error =
                            Some(error.unwrap_or_else(|| "Subscription failed".into()));
                    }
                    return;
                }
                if let Some(key) = id.strip_prefix("agent_claim:") {
                    // The server publishes the owner before acknowledging a claim. A later
                    // owner change can already have superseded the acknowledgement.
                    if !ok && key == self.conversation.subscription && self.conn == ConnState::Live
                    {
                        self.conversation_error = error;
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
                        self.previews.clear();
                        self.conn = ConnState::AuthRequired;
                        self.auth_error = Some(error.unwrap_or_else(|| "Sign-in failed".into()));
                    }
                    return;
                }
                if id.starts_with("settings:") {
                    self.settings_on_net_reply(&id, ok, result, error);
                    return;
                }
                if id.starts_with("bot_") || id.starts_with("voice_") {
                    self.bots_on_net_reply(&id, ok, result, error);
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
                    let mut force_resync = false;
                    if ok {
                        if let Some(val) = result {
                            if let Ok(read) = serde_json::from_value::<WorkbenchRead>(val) {
                                let (changed, needs_resync) =
                                    workbench::apply_read(&mut self.held_workbench, read);
                                if changed {
                                    self.sync_from_held_workbench();
                                }
                                force_resync = needs_resync;
                            }
                        }
                    }
                    if force_resync && self.conn == ConnState::Live {
                        self.held_workbench = None;
                        self.request_workbench_sync(true);
                    } else if self.workbench_fetch_dirty && self.conn == ConnState::Live {
                        self.request_workbench_sync(false);
                    }
                    return;
                }
                if id == palette::PALETTE_LIST_ID || id == palette::PALETTE_RUN_ID {
                    self.palette_on_reply(&id, ok, result, error);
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
                if id.starts_with("ctx") {
                    self.on_context_reply(&id, ok, result, error);
                    return;
                }
                if id.starts_with("routines:") {
                    self.on_routines_reply(&id, ok, result, error);
                    return;
                }
                if id.starts_with("usage:") {
                    self.on_usage_reply(&id, ok, result, error);
                    return;
                }
                if matches!(
                    id.as_str(),
                    "notifications"
                        | "launch_agent"
                        | "create_project"
                        | "close_process"
                        | "spawn_terminal"
                ) || id.starts_with("project_")
                {
                    self.apply_shell_rpc(&id, ok, result, error);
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
                    if id == "agent_interrupt" {
                        self.conversation_error =
                            Some(error.unwrap_or_else(|| "Failed to stop agent response".into()));
                        return;
                    }
                    if let Some(err) = error {
                        if let Some(message_id) = id.strip_prefix("agent_send:") {
                            self.on_agent_send_failed(message_id, err);
                        }
                    }
                    return;
                }
                if let Some(message_id) = id.strip_prefix("agent_send:") {
                    self.on_agent_send_reply(message_id, result.as_ref());
                    return;
                }
                let Some(val) = result else { return };

                if let Some(mid) = id.strip_prefix("delivery:") {
                    if val["state"] == "accepted" {
                        self.confirm_delivery(mid);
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
                } else if let Some(seq) = id.strip_prefix("__term_sub:") {
                    if seq.parse().ok() == Some(self.terminal_subscribe_seq)
                        && !self.terminal_control_seen
                        && let Ok(sub) = serde_json::from_value::<TerminalSubscribed>(val)
                        && self.subscribed_pty_process.as_ref() == Some(&sub.process_id)
                    {
                        self.set_terminal_control(sub.ok && sub.controlling);
                    }
                }
            }
            NetEvent::ServerPush { kind, payload } => match kind.as_str() {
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
                        if self.selected_pty_id.as_deref() == Some(&ctrl.process_id) {
                            self.terminal_control_seen = true;
                            self.set_terminal_control(ctrl.controlling);
                        }
                        if self.active_agent_process_id() == Some(&ctrl.process_id) {
                            self.conversation.control_seen = true;
                            self.conversation.observing = !ctrl.controlling;
                        }
                    }
                }
                "terminal-lifecycle" => {
                    if let Ok(failed) = serde_json::from_value::<TerminalStreamFailed>(payload) {
                        self.conn_detail = format!("Terminal stream stopped: {}", failed.message);
                    }
                }
                "notifications-changed" => {
                    self.apply_shell_push(kind.as_str(), payload);
                }
                "data-changed" => {
                    if self.tab == Tab::ProjectPages
                        && self.context.page == context::ProjectPageKind::Media
                        && payload
                            .get("topics")
                            .and_then(|v| v.as_array())
                            .is_some_and(|topics| topics.iter().any(|t| t == "history"))
                    {
                        self.load_gallery(self.gallery.filter, self.gallery.offset);
                    }
                    self.routines_on_data_changed(&payload);
                    self.settings_on_data_changed(&payload);
                    self.bots_on_data_changed(&payload);
                }
                _ => {}
            },
            NetEvent::TerminalFrame(bytes) => {
                if self.conn == ConnState::Live
                    && self.subscribed_pty_process.is_some()
                    && self.subscribed_pty_process == self.selected_pty_id
                {
                    let _ = self.terminal_grid.apply_bytes(&bytes);
                }
            }
        }
    }

    /// True when a modal dialog or confirmation overlay is currently open.
    pub(crate) fn has_blocking_modal(&self) -> bool {
        self.shell.new_project_open
            || self.shell.project_action.is_some()
            || self.shell.wake_error.is_some()
            || self.shell.new_agent_open
            || self.shell.confirm.is_some()
            || self.settings.has_modal_open()
            || self.routines.dialog_open
            || self.routines.confirm_delete.is_some()
    }

    /// Wipe every demo-seeded field once the UI connects to or hydrates from a live server,
    /// guaranteeing zero demo composer text, transcripts, notifications, bots, or context leak.
    fn clear_demo_state_for_live(&mut self) {
        self.live_hydrated = true;
        self.projects.clear();
        self.sessions.clear();
        self.processes.clear();
        self.worktrees.clear();
        self.selected_project_id = None;
        self.selected_session_id = None;
        self.selected_pty_id = None;
        self.selected_worktree_id = None;
        self.messages.clear();
        self.expanded_rows.clear();
        self.conversation_status = "idle".into();
        self.conversation_loading = false;
        self.conversation_error = None;
        self.conversation = ConversationUiState::default();
        self.inline_figure_open = false;
        self.composer = TextEdit::new("");
        self.previews.clear();
        self.wire = wire::Windows::default();
        self.drafts.clear();
        self.supplemental_files.clear();
        self.bots.reset_for_live();
        self.context.reset_for_live();
        self.settings.reset_for_live();
        self.routines.reset_for_live();
        self.usage.reset_for_live();
        self.shell.reset_for_live();
        self.nav.reset_for_live();
        self.terminal_grid.clear_for_process("");
        self.reset_diff();
        self.diff_review = diff::DiffReview::default();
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

        let (projects, sessions, processes, worktrees) =
            workbench::project_snapshot(&held.snapshot);
        let bot_sessions = workbench::project_bot_sessions(&held.snapshot);
        let shell_bots = workbench::project_bots(&held.snapshot);
        self.shell.project_snoozes = held
            .snapshot
            .projects
            .iter()
            .filter_map(|pw| {
                let project = &pw.project.project;
                Some((project.id.clone(), project.snoozed_until.clone()?))
            })
            .collect();
        self.projects = projects;
        self.sessions = sessions;
        self.processes = processes;
        self.worktrees = worktrees;
        self.bots_sync_sessions(bot_sessions);
        self.shell.sync_bots(shell_bots);
        // Avatars and every bot's face come from bot settings, which every sidebar mode shows.
        self.ensure_bots_loaded();

        if self
            .selected_project_id
            .as_ref()
            .is_none_or(|id| !self.projects.iter().any(|p| &p.id == id))
        {
            if self.selected_project_id.is_some() {
                self.context.reset_for_live();
                self.context.seq = self.context.seq.wrapping_add(1);
                self.shell.launch_prompt = TextEdit::new("");
                self.shell.launch_worktree = None;
            }
            self.selected_project_id = self.projects.first().map(|p| p.id.clone());
        }
        if self.selected_session_id.as_ref().is_none_or(|id| {
            !self
                .sessions
                .iter()
                .any(|s| &s.id == id && Some(&s.project_id) == self.selected_project_id.as_ref())
        }) {
            let session = self
                .sessions
                .iter()
                .find(|s| {
                    Some(&s.project_id) == self.selected_project_id.as_ref()
                        && s.status == "running"
                })
                .or_else(|| {
                    self.sessions
                        .iter()
                        .find(|s| Some(&s.project_id) == self.selected_project_id.as_ref())
                })
                .map(|s| s.id.clone());
            self.switch_session(session);
        }
        if self.selected_pty_id.as_ref().is_none_or(|id| {
            !self.processes.iter().any(|p| {
                &p.pty_process_id == id && Some(&p.project_id) == self.selected_project_id.as_ref()
            })
        }) {
            let replacement = self
                .processes
                .iter()
                .find(|p| {
                    Some(&p.project_id) == self.selected_project_id.as_ref()
                        && !p.pty_process_id.is_empty()
                })
                .map(|p| p.pty_process_id.clone());
            if let Some(pty_id) = replacement {
                self.bind_pty(&pty_id);
            } else if self.selected_pty_id.take().is_some() || self.subscribed_pty_process.is_some() {
                self.release_terminal();
                self.terminal_grid.clear_for_process("");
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
        }

        if !self.location_ready {
            self.location_ready = true;
            if let Some(location) = crate::history::read_location() {
                self.restore_location(location);
            }
        }
        if let Some(pending) = self.shell.pending_drawer_process.clone() {
            if let Some(pty) = self
                .processes
                .iter()
                .find(|p| p.id == pending || p.pty_process_id == pending)
                .map(|p| p.pty_process_id.clone())
            {
                self.shell.pending_drawer_process = None;
                self.bind_drawer_pty(&pty);
            }
        }
        if let Some(net) = self.net.clone() {
            if let Some(proc_id) = self.active_agent_process_id().map(str::to_owned) {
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
            }
        }
        self.sync_gallery();
        if self.tab == Tab::ProjectPages {
            self.ensure_context_loaded();
        }
        // Hydrate the header's session chips for the active conversation; keyed, so repeat
        // workbench syncs do not refetch.
        if self.tab == Tab::Conversation && self.selected_session_id.is_some() {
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
        });
        assert_eq!(app.context.todo_draft.text, "not submitted");
        assert_eq!(app.context.history_query.text, "private filter");
    }

    #[test]
    fn warm_switch_shows_only_a_matching_tail_until_the_read_finishes() {
        let mut app = AppState::demo();
        app.conn = ConnState::Live;
        let session = app.active_session().unwrap().clone();
        let mut snapshot = ConversationUiState::demo_interactive().snapshot.unwrap();
        snapshot.messages = (0..40).map(|i| patterm_protocol::conversation::Message::new(
            i.to_string(), Role::Assistant, MessageKind::Text, format!("old {i}"),
        )).collect();
        let mut conv = AgentConversation {
            process_id: session.process_id.clone(),
            epoch: "origin".into(),
            harness: "codex".into(),
            capabilities: None,
            snapshot,
        };
        app.apply_conversation(conv.clone());
        app.switch_session(None);
        app.switch_session(Some(session.id.clone()));
        app.conversation_loading = true;
        assert!(app.messages.is_empty());
        assert!(app.conversation.snapshot.is_none());
        assert!(!app.conversation_controlling());
        assert_eq!(app.transcript_rows().len(), 16);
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
    fn correctness_thread_selects_owning_project() {
        let mut app = AppState::demo();
        let mut other = app.sessions[0].clone();
        other.project_id = app.projects[1].id.clone();
        other.id = "another-session".into();
        app.sessions.push(other.clone());
        app.select_session(&other.id);
        assert_eq!(app.selected_project_id, Some(other.project_id.clone()));
        assert_eq!(
            app.context.session_key.as_ref().unwrap().0,
            other.project_id
        );
        assert_eq!(app.selected_session_id, Some(other.id));
    }

    #[test]
    fn correctness_disconnected_never_accepts_prompts_or_invents_records() {
        let mut app = AppState::live();
        app.conn = ConnState::Disconnected;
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

#[cfg(not(target_arch = "wasm32"))]
impl AppState {
    pub(crate) fn thread_intent(&mut self, _id: &str, _inside: bool, _tx: &mut rune::Tx) {}
}
