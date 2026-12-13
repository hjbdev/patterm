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
use patterm_protocol::projects::{LogoCandidate, Project};
use patterm_protocol::snooze::{ProjectSnoozed, ProjectWoke, SnoozeProject};
use rune::TextEdit;
use rune_kit::ComboboxState;
use serde_json::{Value, json};

use std::collections::HashMap;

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

/// The one project dialog a menu has open (`ProjectActionDialogs.vue`).
pub enum ProjectAction {
    Rename(ProjectRenameUi),
    Logo(ProjectLogoUi),
    Snooze(ProjectSnoozeUi),
    Remove(ProjectRemoveUi),
}

impl ProjectAction {
    pub fn project_id(&self) -> &str {
        match self {
            Self::Rename(form) => &form.project_id,
            Self::Logo(form) => &form.project_id,
            Self::Snooze(form) => &form.project_id,
            Self::Remove(form) => &form.project_id,
        }
    }
}

/// `Rename project`: changes the name Patterm shows, never the folder.
pub struct ProjectRenameUi {
    pub project_id: String,
    pub name: TextEdit,
    pub busy: bool,
    pub error: Option<String>,
}

/// `Project logo`: pick a file already in the project, or go back to the monogram.
pub struct ProjectLogoUi {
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

    /// The open project action dialog (`ProjectActionDialogs.vue`).
    pub project_action: Option<ProjectAction>,
    /// Projects snoozed until a time, keyed by project id. The server holds the canonical
    /// value; `ProjectEntry` stays free of presentation state.
    pub project_snoozes: HashMap<String, String>,
    /// Identifies one opening of a dialog, even if the same project is reopened.
    project_dialog_id: String,
    pub(super) waking: std::collections::HashSet<String>,
    pub wake_error: Option<String>,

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
            project_action: None,
            project_snoozes: HashMap::new(),
            project_dialog_id: String::new(),
            waking: Default::default(),
            wake_error: None,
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
            project_action: None,
            project_snoozes: HashMap::new(),
            project_dialog_id: String::new(),
            waking: Default::default(),
            wake_error: None,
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
        self.project_action = None;
        self.project_snoozes.clear();
        self.project_dialog_id.clear();
        self.waking.clear();
        self.wake_error = None;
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
        self.normalise_launch_harness();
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
        }
        if !self.launch_harnesses().contains(&self.shell.launch_harness) {
            self.shell.launch_error = Some("Select an available harness before launching.".into());
            return;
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
        let selection = self.launch_selection();
        let model = selection.model;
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
                preset: selection.preset_id,
                model,
                reasoning: selection.reasoning,
                service_tier: selection.service_tier,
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

    /// `openProjectRename`: the project menu closes, then the rename dialog opens.
    pub fn open_project_rename(&mut self, project_id: &str) {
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
        let Some(project) = self.projects.iter().find(|p| p.id == project_id) else {
            return;
        };
        let form = ProjectLogoUi {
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
        if self.conn == ConnState::Live {
            if let Some(net) = &self.net {
                net.send(NetCommand::HttpGet {
                    id: format!("project_logo_candidates:{}", self.shell.project_dialog_id),
                    path: format!(
                        "/api/projects/{}/logo-candidates",
                        super::url_encode_component(project_id)
                    ),
                });
            }
        }
    }

    /// `openProjectSnooze`.
    pub fn open_project_snooze(&mut self, project_id: &str) {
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
        let Some(project) = self.projects.iter().find(|p| p.id == project_id) else {
            return;
        };
        let live_agents = self
            .sessions
            .iter()
            .filter(|s| {
                s.project_id == project_id
                    && !s.process_id.is_empty()
                    && !matches!(s.status.as_str(), "closed" | "exited")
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

    /// Dismiss whichever project dialog is open.
    pub fn close_project_action(&mut self) {
        self.shell.project_action = None;
    }

    /// `submitRename`: trims the name, and leaves the folder's name alone.
    pub fn submit_project_rename(&mut self) {
        if !self.can_mutate() {
            return;
        }
        let Some(ProjectAction::Rename(form)) = self.shell.project_action.as_mut() else {
            return;
        };
        if form.busy {
            return;
        }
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
        let project_id = form.project_id.clone();
        if self.conn == ConnState::Live {
            let Some(net) = self.net.clone() else {
                form.error = Some("No connection to the server.".into());
                return;
            };
            form.busy = true;
            net.send(NetCommand::HttpPut {
                id: format!("project_rename:{}", self.shell.project_dialog_id),
                path: format!(
                    "/api/projects/{}/name",
                    super::url_encode_component(&project_id)
                ),
                body: Some(json!({ "name": name })),
            });
            return;
        }
        self.shell.project_action = None;
        if let Some(project) = self.projects.iter_mut().find(|p| p.id == project_id) {
            project.name = name;
        }
    }

    /// `ProjectLogoDialog.save`: a candidate or uploaded data URL, or `None` for the monogram.
    pub fn select_project_logo(&mut self, data: String) {
        #[cfg(target_arch = "wasm32")]
        self.prepare_logo(crate::net::LogoSource::Candidate(data));
        #[cfg(not(target_arch = "wasm32"))]
        self.submit_project_logo(Some(data));
    }

    #[cfg(target_arch = "wasm32")]
    pub fn pick_project_logo(&mut self, tx: &mut rune::Tx) {
        let dialog = self.shell.project_dialog_id.clone();
        let options = rune::FileDialogOptions {
            title: "Project logo".into(),
            ..Default::default()
        };
        tx.pick_files(options, move |st: &mut AppState, files, _| {
            if st.shell.project_dialog_id == dialog
                && let Ok(Some(files)) = files
                && let Some(file) = files.into_iter().next()
            {
                st.prepare_logo(crate::net::LogoSource::Upload(file));
            }
        });
    }

    #[cfg(target_arch = "wasm32")]
    fn prepare_logo(&mut self, source: crate::net::LogoSource) {
        if !self.can_mutate() {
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
            net.prepare_logo(
                format!("project_raster:{}", self.shell.project_dialog_id),
                source,
            );
        }
    }

    pub fn submit_project_logo(&mut self, logo: Option<String>) {
        if !self.can_mutate() {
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
                path: format!(
                    "/api/projects/{}/logo",
                    super::url_encode_component(&project_id)
                ),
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
        if !self.can_mutate() {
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
                path: format!(
                    "/api/projects/{}/snooze",
                    super::url_encode_component(&project_id)
                ),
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
            &self.settings.notifications.workday_start,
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
        if !self.can_mutate() {
            return;
        }
        if self.conn == ConnState::Live {
            if let Some(net) = &self.net {
                if !self.shell.waking.insert(project_id.to_owned()) {
                    return;
                }
                self.shell.wake_error = None;
                net.send(NetCommand::HttpDelete {
                    id: format!("project_wake:{project_id}"),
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
        if !self.can_mutate() {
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

    /// Mirror a typed `Project` from a rename or logo response.
    fn apply_project_update(&mut self, project: &Project) {
        if let Some(entry) = self.projects.iter_mut().find(|p| p.id == project.id) {
            entry.name = project.name.clone();
            entry.path = project.path.clone();
            entry.logo = project.logo.clone();
            entry.kind = project.kind;
            entry.host = project.host.clone();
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
            None => {}
        }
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
        let current = self
            .selected_session_id
            .as_deref()
            .map(|id| self.family_root_id(id));
        self.sidebar_scope().into_iter().find(|sess| {
            matches!(sess.activity.as_str(), "permission" | "question")
                && !super::conversation::session_ended(&sess.status)
                && current
                    .as_ref()
                    .is_none_or(|id| self.family_root_id(&sess.id) != *id)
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
            "project_rename" => {
                if ok {
                    if let Some(project) = result
                        .as_ref()
                        .cloned()
                        .and_then(|v| serde_json::from_value::<Project>(v).ok())
                    {
                        self.apply_project_update(&project);
                        self.shell.project_action = None;
                        self.request_workbench_sync(false);
                    } else {
                        self.project_action_error(
                            "Rename saved, but the project changed unexpectedly".into(),
                        );
                    }
                } else {
                    self.project_action_error(
                        error.unwrap_or_else(|| "Could not rename the project".into()),
                    );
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
                        self.apply_project_update(&project);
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
                        if let Some(id) = self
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
                    self.shell.project_snoozes.remove(tag);
                }
                if ok && woke.is_some_and(|w| w.woke) {
                    self.request_workbench_sync(false);
                    // Waking returns the notifications the project held to the tray.
                    self.request_notifications();
                }
                true
            }
            "project_remove" => {
                if ok {
                    if let Some(id) = self
                        .shell
                        .project_action
                        .as_ref()
                        .map(|a| a.project_id().to_owned())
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
        zone.to_ambiguous_timestamp(date.at(hour, minute, 0, 0))
            .compatible()
            .ok()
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
        assert!(
            state
                .projects
                .iter()
                .any(|project| project.id == "proj_rune")
        );
        assert!(matches!(
            state.shell.project_action,
            Some(ProjectAction::Rename(_))
        ));
    }

    #[test]
    fn failed_wake_leaves_the_snooze_in_place() {
        let mut state = AppState::demo();
        state.open_project_snooze("proj_patterm");
        state.snooze_project_for(1);
        state.nav.sidebar.all_agents = true;
        state.apply_shell_rpc(
            "project_wake:proj_patterm",
            false,
            None,
            Some("offline".into()),
        );
        assert!(state.project_snoozed("proj_patterm"));
        assert!(
            state
                .sidebar_scope()
                .iter()
                .all(|s| s.project_id != "proj_patterm")
        );
        state.apply_shell_rpc(
            "project_wake:proj_patterm",
            true,
            Some(json!({"woke":true,"held":0})),
            None,
        );
        assert!(
            state
                .sidebar_scope()
                .iter()
                .any(|s| s.project_id == "proj_patterm")
        );
    }
}
