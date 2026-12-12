//! Shell state shared by the desktop sidebar and the mobile F5 shell.
//!
//! Holds the notification tray records, the New Agent / New Project flows,
//! the mobile section tab, and the last selected bot. Keeping it in one
//! `ShellUiState` on `AppState` leaves `state/mod.rs` changes to the field
//! itself and a couple of event hooks.

use patterm_protocol::agents::LaunchAgent;
use patterm_protocol::harnesses::HarnessId;
use patterm_protocol::notifications::{
    NotificationChange, NotificationPage, NotificationRecord, NotificationUrgency,
};
use patterm_protocol::projects::Project;
use rune::TextEdit;
use rune_kit::ComboboxState;
use serde_json::{Value, json};

use super::types::{BotEntry, ProjectEntry, SessionEntry, SidebarMode};
use super::{AppState, ConnState, MobileScreen, Tab};
use crate::net::NetCommand;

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
    pub urgency: NotificationUrgency,
    pub read: bool,
    pub created_at: String,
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
            urgency: record.urgency,
            read: record.read_at.is_some(),
            created_at: record.created_at.clone(),
            host: record.host.clone(),
        }
    }
}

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
        label: String,
    },
    CloseProcess {
        process_id: String,
        label: String,
    },
}

/// Shell-owned UI state.
pub struct ShellUiState {
    pub notification_tray_open: bool,
    pub notifications: Vec<NotificationItem>,
    /// Desktop sidebar project switcher combobox state.
    pub project_combo: ComboboxState,

    pub mobile_section: MobileSection,
    pub bots: Vec<BotEntry>,
    pub last_bot_id: Option<String>,
    pub bot_picker_open: bool,

    pub new_agent_open: bool,
    pub launch_harness: HarnessId,
    pub launch_preset: usize,
    pub launch_worktree: Option<String>,
    pub launch_worktree_combo: ComboboxState,
    pub launch_prompt: TextEdit,
    pub launch_error: Option<String>,
    pub launch_pending: bool,
    pub(super) launch_drafts: std::collections::HashMap<String, TextEdit>,
    pub(super) launch_origin: Option<(String, String, Vec<String>)>,

    pub new_project_open: bool,
    pub project_path: TextEdit,
    pub project_name: TextEdit,
    pub project_create_dir: bool,
    pub project_error: Option<String>,
    pub project_pending: bool,

    pub confirm: Option<ConfirmDialog>,

    /// The desktop sidebar's rail mode. Threads and Projects follow `nav.sidebar.all_agents`
    /// (see [`AppState::sidebar_mode`]); Bots is held here.
    pub sidebar_mode: SidebarMode,
    /// The desktop sidebar is folded away to the rail.
    pub sidebar_collapsed: bool,
    /// The bottom terminal drawer inside the workspace card (`useTerminalDrawer`).
    pub terminal_drawer_open: bool,
    /// The workbench tab a standalone page (Settings, Usage, Routines) returns to.
    pub last_workbench_tab: Tab,
    /// A shell the drawer just asked for, opened once the workbench lists it.
    pub pending_drawer_process: Option<String>,
}

impl ShellUiState {
    /// Clean empty shell state for live server connections (zero demo fixtures).
    pub fn live() -> Self {
        Self {
            notification_tray_open: false,
            notifications: Vec::new(),
            project_combo: ComboboxState::default(),
            mobile_section: MobileSection::Threads,
            bots: Vec::new(),
            last_bot_id: None,
            bot_picker_open: false,
            new_agent_open: false,
            launch_harness: HarnessId::Claude,
            launch_preset: 0,
            launch_worktree: None,
            launch_worktree_combo: ComboboxState::default(),
            launch_prompt: TextEdit::new(""),
            launch_error: None,
            launch_pending: false,
            launch_drafts: Default::default(),
            launch_origin: None,
            new_project_open: false,
            project_path: TextEdit::new(""),
            project_name: TextEdit::new(""),
            project_create_dir: true,
            project_error: None,
            project_pending: false,
            confirm: None,
            sidebar_mode: SidebarMode::Projects,
            sidebar_collapsed: false,
            terminal_drawer_open: false,
            last_workbench_tab: Tab::Conversation,
            pending_drawer_process: None,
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
                    urgency: NotificationUrgency::High,
                    read: false,
                    created_at: "just now".into(),
                    host: None,
                },
                NotificationItem {
                    id: "notif_turn".into(),
                    title: "Turn finished".into(),
                    body: "Rune spike summary is ready.".into(),
                    process_id: Some("agent_1".into()),
                    project_id: Some("proj_patterm".into()),
                    urgency: NotificationUrgency::Normal,
                    read: false,
                    created_at: "2m".into(),
                    host: None,
                },
                NotificationItem {
                    id: "notif_fail".into(),
                    title: "Agent failed".into(),
                    body: "cargo check exited 1.".into(),
                    process_id: Some("agent_2".into()),
                    project_id: Some("proj_patterm".into()),
                    urgency: NotificationUrgency::Normal,
                    read: true,
                    created_at: "9m".into(),
                    host: None,
                },
            ],
            project_combo: ComboboxState::default(),
            mobile_section: MobileSection::Threads,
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
            launch_prompt: TextEdit::new(""),
            launch_error: None,
            launch_pending: false,
            launch_drafts: Default::default(),
            launch_origin: None,
            new_project_open: false,
            project_path: TextEdit::new(""),
            project_name: TextEdit::new(""),
            project_create_dir: true,
            project_error: None,
            project_pending: false,
            confirm: None,
            sidebar_mode: SidebarMode::Projects,
            sidebar_collapsed: false,
            terminal_drawer_open: false,
            last_workbench_tab: Tab::Conversation,
            pending_drawer_process: None,
        }
    }

    /// Clear all demo fixtures and transient overlay state when hydrating from a live server.
    pub fn reset_for_live(&mut self) {
        self.notification_tray_open = false;
        self.notifications.clear();
        self.project_combo.close();
        self.bots.clear();
        self.last_bot_id = None;
        self.bot_picker_open = false;
        self.new_agent_open = false;
        self.launch_worktree_combo.close();
        self.launch_prompt = TextEdit::new("");
        self.launch_error = None;
        self.launch_pending = false;
        self.new_project_open = false;
        self.project_path = TextEdit::new("");
        self.project_name = TextEdit::new("");
        self.project_error = None;
        self.project_pending = false;
        self.confirm = None;
        self.terminal_drawer_open = false;
        self.last_workbench_tab = Tab::Conversation;
        self.pending_drawer_process = None;
    }

    pub fn unread_for(&self, process_id: &str) -> u32 {
        self.notifications
            .iter()
            .filter(|n| !n.read && n.process_id.as_deref() == Some(process_id))
            .count() as u32
    }

    pub fn unread_total(&self) -> u32 {
        self.notifications.iter().filter(|n| !n.read).count() as u32
    }

    pub fn highest_urgency(&self) -> Option<NotificationUrgency> {
        self.notifications
            .iter()
            .filter(|n| !n.read)
            .map(|n| n.urgency)
            .max()
    }

    pub fn mark_all_read(&mut self) {
        for item in &mut self.notifications {
            item.read = true;
        }
    }

    pub fn mark_read(&mut self, id: &str) {
        if let Some(item) = self.notifications.iter_mut().find(|n| n.id == id) {
            item.read = true;
        }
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

    pub fn apply_notification_page(&mut self, page: NotificationPage) {
        self.notifications = page
            .items
            .iter()
            .map(NotificationItem::from_record)
            .collect();
    }

    /// Apply a `notifications-changed` change. Returns true when the tray
    /// should refetch, which the caller does with the current connection.
    pub fn apply_notification_change(&mut self, change: NotificationChange) -> bool {
        match change {
            NotificationChange::Raised { notification }
            | NotificationChange::Updated { notification } => {
                let item = NotificationItem::from_record(&notification);
                if let Some(existing) = self.notifications.iter_mut().find(|n| n.id == item.id) {
                    *existing = item;
                } else {
                    self.notifications.insert(0, item);
                }
                false
            }
            NotificationChange::Read { ids } => {
                for item in &mut self.notifications {
                    if ids.contains(&item.id) {
                        item.read = true;
                    }
                }
                false
            }
            NotificationChange::Resolved { ids } => {
                self.notifications.retain(|n| !ids.contains(&n.id));
                false
            }
            NotificationChange::Counts | NotificationChange::Reset => true,
        }
    }
}

/// Whether an agent row needs the user.
pub fn session_waiting(sess: &SessionEntry) -> bool {
    sess.close_request.is_some()
        || sess.asking.is_some()
        || matches!(sess.activity.as_str(), "permission" | "question")
}

/// Models offered for a harness in the launch sheet. `None` keeps the
/// harness's own default.
pub fn preset_models(harness: HarnessId) -> &'static [(&'static str, Option<&'static str>)] {
    match harness {
        HarnessId::Claude => &[
            ("Default", None),
            ("Opus", Some("claude-opus-4-6")),
            ("Sonnet", Some("claude-sonnet-4-5")),
        ],
        HarnessId::Codex => &[
            ("Default", None),
            ("GPT-5.4", Some("gpt-5.4")),
            ("GPT-5.4 mini", Some("gpt-5.4-mini")),
        ],
        HarnessId::OpenCode => &[("Default", None), ("Sonnet", Some("sonnet"))],
        HarnessId::Agy => &[("Default", None)],
    }
}

impl AppState {
    pub fn open_new_agent(&mut self) {
        self.shell.new_agent_open = true;
        self.shell.launch_error = None;
        self.shell.launch_harness = HarnessId::Claude;
        self.shell.launch_preset = 0;
        self.shell.launch_worktree = self
            .selected_worktree_id
            .clone()
            .filter(|id| self.worktrees.iter().any(|w| &w.id == id));
        self.shell.launch_prompt = TextEdit::new("");
    }

    pub fn close_new_agent(&mut self) {
        self.shell.new_agent_open = false;
        self.shell.launch_worktree_combo.close();
        self.shell.launch_error = None;
    }

    pub fn launch_agent(&mut self) {
        if !matches!(self.conn, ConnState::Live | ConnState::Demo) {
            return;
        }
        let hero = self.tab == Tab::NewConversation && !self.shell.new_agent_open;
        if hero {
            if self.shell.launch_prompt.text.trim().is_empty()
                || self.attachments_block_send().is_some()
            {
                return;
            }
            let available = self.launch_harnesses();
            let Some(first) = available.first() else {
                return;
            };
            if !available.contains(&self.shell.launch_harness) {
                self.choose_launch_harness(*first);
            }
        }
        if self.shell.launch_pending {
            return;
        }
        let Some(project_id) = self
            .active_project()
            .map(|p| p.id.clone())
            .or_else(|| self.selected_project_id.clone())
        else {
            self.shell.launch_error = Some("Choose a project first.".into());
            return;
        };
        let harness = self.shell.launch_harness;
        let models = preset_models(harness);
        let model = models
            .get(self.shell.launch_preset)
            .and_then(|(_, model)| *model)
            .map(str::to_owned);
        let prompt = self.shell.launch_prompt.text.trim().to_owned();
        let worktree_id = self.shell.launch_worktree.clone();

        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else {
                self.shell.launch_error = Some("No connection to the server.".into());
                return;
            };
            self.shell.launch_origin = hero.then(|| {
                (
                    project_id.clone(),
                    self.shell.launch_prompt.text.clone(),
                    self.composer_files()
                        .iter()
                        .map(|file| file.id.clone())
                        .collect(),
                )
            });
            let payload = LaunchAgent {
                harness: Some(harness),
                preset: None,
                model,
                reasoning: None,
                service_tier: None,
                project_id: project_id.clone(),
                worktree_id: worktree_id.clone(),
                name: None,
                initial_prompt: (!prompt.is_empty()).then_some(prompt),
                initial_attachments: if hero { self.ready_files() } else { Vec::new() },
            };
            let body = serde_json::to_value(&payload).unwrap_or(Value::Null);
            net.send(NetCommand::HttpPost {
                id: "launch_agent".into(),
                path: "/api/agents".into(),
                body: Some(body),
            });
            self.shell.launch_error = None;
            self.shell.launch_pending = true;
            return;
        }

        // Demo mode never touches the network: append a local session.
        let short = super::uuid::new_v4();
        let short = &short[..8];
        let id = format!("sess_{short}");
        let process_id = format!("agent_{short}");
        let title = prompt
            .lines()
            .next()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| truncate_label(line, 52))
            .unwrap_or_else(|| format!("New {} agent", harness_label(harness)));
        let project = self.projects.iter().find(|p| p.id == project_id).cloned();
        self.sessions.insert(
            0,
            SessionEntry {
                id: id.clone(),
                project_id: project_id.clone(),
                title,
                process_id,
                status: "running".into(),
                activity: "working".into(),
                harness: harness.as_str().to_owned(),
                model,
                host: project.and_then(|p| p.host),
                status_label: None,
                asking: None,
                close_request: None,
                snooze: None,
                parent_id: None,
                activity_at: None,
                goal: None,
            },
        );
        self.messages.clear();
        self.expanded_rows.clear();
        self.conversation_loading = false;
        self.conversation_error = None;
        self.select_session(&id);
        self.shell.mobile_section = MobileSection::Threads;
        self.close_new_agent();
    }

    pub fn open_new_project(&mut self) {
        self.shell.new_project_open = true;
        self.shell.project_error = None;
        self.shell.project_pending = false;
        self.shell.project_path = TextEdit::new("");
        self.shell.project_name = TextEdit::new("");
    }

    pub fn close_new_project(&mut self) {
        self.shell.new_project_open = false;
        self.shell.project_pending = false;
        self.shell.project_error = None;
    }

    pub fn create_project(&mut self) {
        if !self.can_mutate() {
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
            let Some(net) = self.net.clone() else {
                self.shell.project_error = Some("No connection to the server.".into());
                return;
            };
            let payload = json!({
                "path": path,
                "name": name,
                "createDirectory": create_directory,
            });
            net.send(NetCommand::HttpPost {
                id: "create_project".into(),
                path: "/api/projects".into(),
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
            logo: None,
        });
        self.select_project(&id);
        self.shell.mobile_section = MobileSection::Threads;
        self.close_new_project();
    }

    pub fn ask_close_session(&mut self, session_id: &str) {
        let Some(sess) = self.sessions.iter().find(|s| s.id == session_id) else {
            return;
        };
        self.shell.confirm = Some(ConfirmDialog {
            heading: format!("Close {}?", sess.title),
            body: "This stops the agent and any subagents and processes it started.".into(),
            confirm_label: "Close agent".into(),
            action: ConfirmAction::CloseSession {
                session_id: sess.id.clone(),
                process_id: sess.process_id.clone(),
                label: sess.title.clone(),
            },
        });
    }

    pub fn ask_close_process(&mut self, process_id: &str) {
        let Some(proc) = self.processes.iter().find(|p| p.id == process_id) else {
            return;
        };
        self.shell.confirm = Some(ConfirmDialog {
            heading: format!("Close {}?", proc.name),
            body: "This stops the process.".into(),
            confirm_label: "Close process".into(),
            action: ConfirmAction::CloseProcess {
                process_id: proc.id.clone(),
                label: proc.name.clone(),
            },
        });
    }

    pub fn cancel_confirm(&mut self) {
        self.shell.confirm = None;
    }

    pub fn accept_confirm(&mut self) {
        let Some(dialog) = self.shell.confirm.take() else {
            return;
        };
        if self.conn == ConnState::Demo {
            // Demo fixtures are never closed for real.
            return;
        }
        let process_id = match dialog.action {
            ConfirmAction::CloseSession {
                session_id,
                process_id,
                ..
            } => {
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
                process_id
            }
            ConfirmAction::CloseProcess { process_id, .. } => process_id,
        };
        if let Some(net) = self.net.clone() {
            if !process_id.is_empty() {
                net.send(NetCommand::HttpPost {
                    id: "close_process".into(),
                    path: format!(
                        "/api/processes/{}/close",
                        super::url_encode_component(&process_id)
                    ),
                    body: None,
                });
            }
        }
    }

    pub fn request_notifications(&self) {
        if let Some(net) = &self.net {
            if self.conn == ConnState::Live {
                net.send(NetCommand::HttpGet {
                    id: "notifications".into(),
                    path: "/api/notifications?limit=30".into(),
                });
            }
        }
    }

    pub fn read_notification(&mut self, id: &str) {
        self.shell.mark_read(id);
        if self.conn == ConnState::Live {
            if let Some(net) = &self.net {
                net.send(NetCommand::HttpPost {
                    id: "notification_read".into(),
                    path: "/api/notifications/read".into(),
                    body: Some(json!({ "ids": [id] })),
                });
            }
        }
    }

    pub fn mark_all_notifications_read(&mut self) {
        self.shell.mark_all_read();
        if self.conn == ConnState::Live {
            if let Some(net) = &self.net {
                net.send(NetCommand::HttpPost {
                    id: "notification_read".into(),
                    path: "/api/notifications/read".into(),
                    body: Some(json!({ "all": true })),
                });
            }
        }
    }

    /// Open a notification's target agent, when it names one.
    pub fn open_notification_target(&mut self, process_id: Option<&str>) {
        let Some(process_id) = process_id else {
            return;
        };
        if let Some(session_id) = self
            .sessions
            .iter()
            .find(|s| s.process_id == process_id)
            .map(|s| s.id.clone())
        {
            self.shell.notification_tray_open = false;
            self.shell.mobile_section = MobileSection::Threads;
            self.select_session(&session_id);
        }
    }

    pub fn next_waiting_session(&self) -> Option<&SessionEntry> {
        self.sessions.iter().find(|sess| session_waiting(sess))
    }

    pub fn jump_to_next_waiting(&mut self) -> bool {
        let Some(session_id) = self.next_waiting_session().map(|s| s.id.clone()) else {
            return false;
        };
        self.shell.mobile_section = MobileSection::Threads;
        self.select_session(&session_id);
        true
    }

    /// The mobile bottom navigation. Re-tapping Bots opens the picker;
    /// tapping it from elsewhere opens the last bot directly.
    pub fn open_mobile_section(&mut self, section: MobileSection) {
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
                self.tab = Tab::Bots;
                self.ensure_bots_loaded();
                if already || (self.bots.selected().is_none() && self.shell.active_bot().is_none()) {
                    self.shell.bot_picker_open = true;
                } else {
                    self.bots.picker_open = false;
                    self.enter_mobile_detail();
                }
            }
            MobileSection::Projects => {
                self.shell.mobile_section = section;
                self.mobile_screen = MobileScreen::Home;
            }
            MobileSection::Terminals => {
                self.shell.mobile_section = section;
                if let Some(pty_id) = self.selected_pty_id.clone() {
                    self.select_pty(&pty_id);
                } else {
                    self.tab = Tab::Terminal;
                    self.mobile_screen = MobileScreen::Home;
                }
            }
            MobileSection::Diff => {
                self.shell.mobile_section = section;
                self.open_tab(Tab::Diff);
                self.enter_mobile_detail();
            }
            MobileSection::Context => {
                self.shell.mobile_section = section;
                self.mobile_screen = MobileScreen::Home;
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

    /// Families waiting on the user across every project (the Threads rail badge).
    pub fn threads_waiting_count(&self) -> usize {
        self.sessions
            .iter()
            .filter(|sess| !sess.is_snoozed() && session_waiting(sess))
            .count()
    }

    /// The Bots rail dot: `Some(true)` amber when a bot waits on the user, `Some(false)` for an
    /// unread reply, `None` when quiet.
    pub fn bots_attention(&self) -> Option<bool> {
        let enabled = || self.bots.bots.iter().filter(|b| b.enabled);
        if enabled().any(|b| matches!(b.activity.as_str(), "question" | "permission")) {
            return Some(true);
        }
        enabled()
            .any(|b| {
                b.process_id
                    .as_deref()
                    .is_some_and(|pid| self.shell.unread_for(pid) > 0)
            })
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
            {
                if let Some(first) = self.project_processes().first().map(|p| p.pty_process_id.clone()) {
                    self.bind_drawer_pty(&first);
                    return;
                }
            }
            self.ensure_terminal_subscribed();
        }
    }

    /// Switch the drawer's terminal without leaving the current page.
    pub fn select_drawer_pty(&mut self, pty_id: &str) {
        self.shell.terminal_drawer_open = true;
        self.bind_drawer_pty(pty_id);
    }

    /// The drawer's `+`: open a shell in the active project (`spawnDrawerShell`).
    pub fn spawn_drawer_terminal(&mut self) {
        if !self.can_mutate() {
            return;
        }
        let Some(project_id) = self.active_project().map(|p| p.id.clone()) else {
            return;
        };
        self.shell.terminal_drawer_open = true;
        if self.conn == ConnState::Live {
            if let Some(net) = &self.net {
                net.send(NetCommand::HttpPost {
                    id: "spawn_terminal".into(),
                    path: "/api/processes".into(),
                    body: Some(json!({ "project_id": project_id })),
                });
            }
            return;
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
        self.bind_drawer_pty(&pty);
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
        self.open_tab(if back.is_standalone() { Tab::Conversation } else { back });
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
        match id {
            "notifications" => {
                if ok {
                    if let Some(val) = result {
                        if let Ok(page) = serde_json::from_value::<NotificationPage>(val) {
                            self.shell.apply_notification_page(page);
                        }
                    }
                }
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
                if ok {
                    if let Some(val) = result {
                        if let Some(project) = val
                            .get("project")
                            .cloned()
                            .and_then(|v| serde_json::from_value::<Project>(v).ok())
                        {
                            if !self.projects.iter().any(|p| p.id == project.id) {
                                self.projects.push(ProjectEntry {
                                    id: project.id.clone(),
                                    name: project.name.clone(),
                                    path: project.path.clone(),
                                    kind: project.kind,
                                    host: project.host.clone(),
                                    logo: project.logo.clone(),
                                });
                            }
                            self.select_project(&project.id);
                        }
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
            "close_process" => true,
            "spawn_terminal" => {
                if ok {
                    let pty = result
                        .as_ref()
                        .and_then(|v| v.get("process_id").or_else(|| v.get("processId")))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    self.shell.pending_drawer_process = pty;
                    self.request_workbench_sync(false);
                }
                true
            }
            _ => false,
        }
    }

    /// Handle server pushes owned by the shell. Returns true when consumed.
    pub fn apply_shell_push(&mut self, kind: &str, payload: Value) -> bool {
        if kind != "notifications-changed" {
            return false;
        }
        if let Ok(change) = serde_json::from_value::<NotificationChange>(payload) {
            if self.shell.apply_notification_change(change) {
                self.request_notifications();
            }
        }
        true
    }
}

pub fn harness_label(harness: HarnessId) -> &'static str {
    match harness {
        HarnessId::Claude => "Claude",
        HarnessId::Codex => "Codex",
        HarnessId::OpenCode => "OpenCode",
        HarnessId::Agy => "Antigravity",
    }
}

fn truncate_label(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        out.push('…');
    }
    out
}
