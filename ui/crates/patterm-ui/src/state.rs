//! Application state, deterministic demo fixtures, and live server event sync.

use std::collections::HashSet;

use patterm_protocol::agents::AgentConversation;
use patterm_protocol::conversation::{Change, Message, MessageKind, Role, Tool};
use patterm_protocol::diffs::{DiffFileContents, DiffFileStatus, DiffScope, DiffSummary};
use patterm_protocol::processes::ProcessKind;
use patterm_protocol::socket::{ControlChange, TerminalStreamFailed};
use patterm_protocol::terminals::TerminalSubscribed;
use patterm_protocol::workbench::{ProjectWorkbench, WorkbenchRead};
use rune::TextEdit;
use rune_kit::diff::{DiffMode, DiffState, FileDiff};
use serde_json::Value;

use crate::figure::FigureHost;
use crate::net::{NetClient, NetCommand, NetEvent, default_server_url};
use crate::terminal::{TerminalGrid, TerminalProvider};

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

pub struct AppState {
    pub server_url: String,
    pub conn: ConnState,
    pub conn_detail: String,
    pub auth_error: Option<String>,
    pub tab: Tab,
    pub mobile_screen: MobileScreen,
    pub drawer_open: bool,
    pub project_menu_open: bool,

    pub projects: Vec<ProjectEntry>,
    pub sessions: Vec<SessionEntry>,
    pub processes: Vec<ProcessEntry>,
    pub worktrees: Vec<WorktreeEntry>,

    pub selected_project_id: Option<String>,
    pub selected_session_id: Option<String>,
    pub selected_pty_id: Option<String>,
    pub selected_worktree_id: Option<String>,

    pub messages: Vec<ChatRow>,
    pub expanded_rows: HashSet<String>,
    pub conversation_status: String,
    pub conversation_loading: bool,
    pub conversation_error: Option<String>,
    pub inline_figure_open: bool,
    pub composer: TextEdit,
    pub password: TextEdit,

    pub terminal_grid: TerminalGrid,
    pub terminal_controlling: bool,
    pub terminal_subscribe_seq: u32,
    pub terminal_resize_seq: u32,
    pub terminal_cols_rows: (u16, u16),

    pub diff_state: DiffState,
    pub diff_scope: DiffScope,
    pub diff_mode: DiffMode,
    pub diff_summary_label: String,
    pub diff_file_diffs: Vec<(String, FileDiff)>,
    pub diff_loading: bool,

    pub figure: FigureHost,
    pub net: Option<NetClient>,
    pub next_msg_seq: u64,
    pub pending_reconnect_after_s: Option<f64>,
    pub pending_reconnect_at: Option<f64>,
    subscribed_agent_process: Option<String>,
    subscribed_pty_process: Option<String>,
    diff_loaded_for: Option<(String, DiffScope)>,
    workbench_fetch_in_flight: bool,
    workbench_fetch_dirty: bool,
    live_hydrated: bool,
}

impl TerminalProvider for AppState {
    fn terminal_grid_for_compositor(&self) -> Option<&TerminalGrid> {
        if self.tab == Tab::Terminal && !self.show_sign_in() {
            Some(&self.terminal_grid)
        } else {
            None
        }
    }
}

impl AppState {
    pub fn demo() -> Self {
        let mut composer = TextEdit::new("@patterm-ui inspect WebGPU & WASM bundles cleanly.");
        composer.replace_with_pill(0..11, "pkg:patterm-ui", "@patterm-ui");

        let demo_diffs = build_demo_diffs();
        let mut diff_state = DiffState::new(demo_diffs);
        diff_state.set_mode(DiffMode::Split);

        let projects = vec![
            ProjectEntry {
                id: "proj_patterm".into(),
                name: "patterm-desktop".into(),
                path: "~/Dev/patterm-desktop".into(),
                host: None,
            },
            ProjectEntry {
                id: "proj_rune".into(),
                name: "rune-ui".into(),
                path: "~/Dev/rune".into(),
                host: Some("mac-studio".into()),
            },
        ];

        let sessions = vec![
            SessionEntry {
                id: "sess_rune_spike".into(),
                project_id: "proj_patterm".into(),
                title: "Rune Frontend Spike".into(),
                process_id: "agent_1".into(),
                status: "running".into(),
                activity: "working".into(),
                harness: "codex".into(),
                model: Some("gpt-5.4".into()),
                host: None,
            },
            SessionEntry {
                id: "sess_protocol".into(),
                project_id: "proj_patterm".into(),
                title: "Protocol Serde Parity".into(),
                process_id: "agent_2".into(),
                status: "running".into(),
                activity: "idle".into(),
                harness: "claude".into(),
                model: Some("claude-opus-4-6".into()),
                host: None,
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
            },
        ];

        let processes = vec![
            ProcessEntry {
                id: "proc_watch".into(),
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
            mobile_screen: MobileScreen::Home,
            drawer_open: false,
            project_menu_open: false,
            projects,
            sessions,
            processes,
            worktrees,
            selected_project_id: Some("proj_patterm".into()),
            selected_session_id: Some("sess_rune_spike".into()),
            selected_pty_id: Some("pty_1".into()),
            selected_worktree_id: Some("wt_spike".into()),
            messages,
            expanded_rows: HashSet::new(),
            conversation_status: "streaming".into(),
            conversation_loading: false,
            conversation_error: None,
            inline_figure_open: false,
            composer,
            password: TextEdit::new(""),
            terminal_grid: TerminalGrid::sample_demo(),
            terminal_controlling: true,
            terminal_subscribe_seq: 1,
            terminal_resize_seq: 1,
            terminal_cols_rows: (92, 26),
            diff_state,
            diff_scope: DiffScope::Branch,
            diff_mode: DiffMode::Split,
            diff_summary_label: "2 files  +19  -6".into(),
            diff_file_diffs: Vec::new(),
            diff_loading: false,
            figure: FigureHost::demo(),
            net: None,
            next_msg_seq: 1,
            pending_reconnect_after_s: None,
            pending_reconnect_at: None,
            subscribed_agent_process: None,
            subscribed_pty_process: None,
            diff_loaded_for: None,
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

    pub fn show_sign_in(&self) -> bool {
        self.conn == ConnState::AuthRequired
    }

    pub fn poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        let mut changed = self.figure.poll(now, tx);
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
                tx.wake_after(std::time::Duration::from_secs_f64((deadline - now).max(0.05)));
            }
        }
        changed
    }

    pub fn open_mobile_home(&mut self) {
        self.mobile_screen = MobileScreen::Home;
        self.drawer_open = false;
        self.project_menu_open = false;
        crate::history::sync_home();
    }

    pub fn handle_browser_popstate(&mut self) {
        if self.project_menu_open {
            self.project_menu_open = false;
        } else if self.mobile_screen == MobileScreen::Detail {
            self.mobile_screen = MobileScreen::Home;
            self.drawer_open = false;
            self.project_menu_open = false;
        }
    }

    fn enter_mobile_detail(&mut self) {
        if self.mobile_screen == MobileScreen::Home {
            self.mobile_screen = MobileScreen::Detail;
            crate::history::push_detail();
        }
    }

    pub fn open_tab(&mut self, tab: Tab) {
        self.tab = tab;
        match tab {
            Tab::Diff => self.ensure_diff_loaded(),
            Tab::Terminal => self.ensure_terminal_subscribed(),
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
        self.selected_project_id = Some(project_id.to_owned());
        self.drawer_open = false;
        self.project_menu_open = false;

        if let Some(sess_id) = self
            .sessions
            .iter()
            .find(|s| s.project_id == project_id)
            .map(|s| s.id.clone())
        {
            if self.tab == Tab::Conversation {
                self.bind_session(&sess_id);
            } else if self.selected_session_id.as_deref() != Some(sess_id.as_str()) {
                self.selected_session_id = Some(sess_id);
                self.subscribed_agent_process = None;
                self.messages.clear();
                self.expanded_rows.clear();
                self.conversation_loading = false;
                self.conversation_error = None;
            }
        } else {
            self.selected_session_id = None;
            self.subscribed_agent_process = None;
            self.messages.clear();
            self.expanded_rows.clear();
            self.conversation_loading = false;
            self.conversation_error = None;
        }
        if let Some(pty_id) = self
            .processes
            .iter()
            .find(|p| p.project_id == project_id && !p.pty_process_id.is_empty())
            .map(|p| p.pty_process_id.clone())
        {
            self.bind_pty(&pty_id);
        } else {
            self.selected_pty_id = None;
            self.subscribed_pty_process = None;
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
            self.diff_loaded_for = None;
            self.diff_file_diffs.clear();
            self.diff_summary_label = "No changes".into();
            self.diff_state.set_files(Vec::new());
        }
    }

    pub fn select_session(&mut self, session_id: &str) {
        self.drawer_open = false;
        self.project_menu_open = false;
        self.tab = Tab::Conversation;
        self.bind_session(session_id);
        self.enter_mobile_detail();
    }

    fn bind_session(&mut self, session_id: &str) {
        let changed = self.selected_session_id.as_deref() != Some(session_id);
        self.selected_session_id = Some(session_id.to_owned());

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
        if changed && self.live_hydrated {
            self.messages.clear();
            self.expanded_rows.clear();
            self.conversation_loading = false;
            self.conversation_error = None;
        }
    }

    pub fn select_pty(&mut self, pty_id: &str) {
        self.drawer_open = false;
        self.project_menu_open = false;
        self.tab = Tab::Terminal;
        self.bind_pty(pty_id);
        self.enter_mobile_detail();
    }

    fn bind_pty(&mut self, pty_id: &str) {
        let changed = self.selected_pty_id.as_deref() != Some(pty_id);
        self.selected_pty_id = Some(pty_id.to_owned());
        if changed {
            self.subscribed_pty_process = None;
            self.terminal_grid.clear_for_process(pty_id);
        }
        if self.tab == Tab::Terminal {
            self.ensure_terminal_subscribed();
        }
    }

    pub fn ensure_terminal_subscribed(&mut self) {
        let Some(net) = self.net.clone() else { return };
        if self.conn != ConnState::Live {
            return;
        }
        let Some(pty_id) = self.selected_pty_id.clone() else {
            return;
        };
        if self.subscribed_pty_process.as_deref() == Some(&pty_id) {
            return;
        }
        self.subscribed_pty_process = Some(pty_id.clone());
        self.terminal_grid.clear_for_process(&pty_id);
        self.terminal_subscribe_seq = self.terminal_subscribe_seq.wrapping_add(1).max(1);
        let (cols, rows) = self.terminal_cols_rows;
        net.send(NetCommand::TerminalSubscribe {
            process_id: pty_id,
            cols: cols.max(20),
            rows: rows.max(8),
            subscribe_seq: self.terminal_subscribe_seq,
        });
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
            self.diff_loaded_for = None;
            self.diff_file_diffs.clear();
            self.diff_summary_label = "No changes".into();
            self.diff_state.set_files(Vec::new());
        }
        if self.tab == Tab::Diff {
            self.ensure_diff_loaded();
        }
    }

    pub fn ensure_diff_loaded(&mut self) {
        let Some(net) = self.net.clone() else { return };
        if self.conn != ConnState::Live {
            return;
        }
        let Some(wt_id) = self.selected_worktree_id.clone() else {
            return;
        };
        if self.diff_loaded_for.as_ref() == Some(&(wt_id.clone(), self.diff_scope)) {
            return;
        }
        self.diff_loaded_for = Some((wt_id.clone(), self.diff_scope));
        self.diff_loading = true;
        fetch_diff(&net, &wt_id, self.diff_scope);
    }

    pub fn toggle_diff_scope(&mut self, scope: DiffScope) {
        if self.diff_scope == scope {
            return;
        }
        self.diff_scope = scope;
        self.diff_loaded_for = None;
        if let (Some(net), Some(wt)) = (&self.net, &self.selected_worktree_id) {
            if self.conn == ConnState::Live {
                self.diff_loaded_for = Some((wt.clone(), scope));
                fetch_diff(net, wt, scope);
                self.diff_loading = true;
            }
        }
    }

    pub fn toggle_diff_mode(&mut self, mode: DiffMode) {
        self.diff_mode = mode;
        self.diff_state.set_mode(mode);
    }

    pub fn refresh_diff(&mut self) {
        if let (Some(net), Some(wt)) = (&self.net, &self.selected_worktree_id) {
            if self.conn == ConnState::Live {
                self.diff_loaded_for = Some((wt.clone(), self.diff_scope));
                fetch_diff(net, wt, self.diff_scope);
                self.diff_loading = true;
            }
        }
    }

    pub fn insert_mention_pill(&mut self, id: &str, label: &str) {
        let len = self.composer.text.len();
        let needs_space = !self.composer.text.is_empty() && !self.composer.text.ends_with(' ');
        if needs_space {
            self.composer.text.push(' ');
        }
        let start = self.composer.text.len();
        self.composer.text.push_str(label);
        let end = self.composer.text.len();
        self.composer.replace_with_pill(start..end, id, label);
        self.composer.text.push(' ');
        let caret = self.composer.text.len().max(len);
        self.composer.anchor = caret;
        self.composer.focus = caret;
    }

    pub fn send_chat_message(&mut self) {
        let raw = self.composer.text.trim().to_owned();
        if raw.is_empty() {
            return;
        }
        self.composer = TextEdit::new("");

        self.next_msg_seq += 1;
        let client_id = format!("rune-msg-{}", self.next_msg_seq);

        if self.conn == ConnState::Live {
            if let (Some(net), Some(proc_id)) = (
                &self.net,
                self.active_agent_process_id().map(str::to_owned),
            ) {
                net.send(NetCommand::Rpc {
                    id: format!("agent_send:{client_id}"),
                    tool: "patterm:agent:send".into(),
                    arguments: serde_json::json!({
                        "process_id": proc_id,
                        "message_id": client_id,
                        "text": raw,
                        "references": [],
                        "attachments": [],
                    }),
                });
                return;
            }
        }

        // Demo mode local echo
        self.messages.push(ChatRow {
            id: client_id,
            role: Role::User,
            kind: MessageKind::Text,
            title: None,
            text: raw,
            tool_name: None,
            tool_target: None,
            tool_command: None,
            tool_failed: false,
            streaming: false,
        });
    }

    pub fn update_terminal_layout(&mut self, cols: u16, rows: u16) {
        if cols < 10 || rows < 4 || self.terminal_cols_rows == (cols, rows) {
            return;
        }
        self.terminal_cols_rows = (cols, rows);
        if self.conn == ConnState::Live && self.terminal_controlling {
            if let (Some(net), Some(pty_id)) = (&self.net, &self.selected_pty_id) {
                self.terminal_resize_seq = self.terminal_resize_seq.wrapping_add(1).max(1);
                net.send(NetCommand::TerminalResize {
                    process_id: pty_id.clone(),
                    cols,
                    rows,
                    resize_seq: self.terminal_resize_seq,
                });
            }
        }
    }

    pub fn claim_terminal_control(&mut self) {
        if let (Some(net), Some(pty_id)) = (&self.net, &self.selected_pty_id) {
            if self.conn == ConnState::Live {
                net.send(NetCommand::TerminalControlClaim {
                    process_id: pty_id.clone(),
                });
            }
        }
    }

    pub fn send_terminal_bytes(&mut self, data: &str) {
        if data.is_empty() {
            return;
        }
        if self.conn == ConnState::Live {
            if let (Some(net), Some(pty_id)) = (&self.net, &self.selected_pty_id) {
                if self.terminal_controlling {
                    net.send(NetCommand::TerminalInput {
                        process_id: pty_id.clone(),
                        data: data.to_owned(),
                    });
                }
            }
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

    pub fn active_session(&self) -> Option<&SessionEntry> {
        self.selected_session_id
            .as_ref()
            .and_then(|id| self.sessions.iter().find(|s| &s.id == id))
            .or_else(|| {
                self.sessions.iter().find(|s| {
                    self.selected_project_id
                        .as_deref()
                        .is_none_or(|pid| s.project_id == pid)
                })
            })
    }

    pub fn active_agent_process_id(&self) -> Option<&str> {
        self.active_session()
            .map(|s| s.process_id.as_str())
            .filter(|id| !id.is_empty())
    }

    fn fetch_and_subscribe_agent(&mut self, net: NetClient, proc_id: &str) {
        if self.subscribed_agent_process.as_deref() == Some(proc_id) {
            return;
        }
        self.messages.clear();
        self.expanded_rows.clear();
        self.conversation_loading = true;
        self.conversation_error = None;
        if let Some(prev) = self.subscribed_agent_process.take() {
            net.send(NetCommand::Rpc {
                id: format!("agent_unsub:{prev}"),
                tool: "patterm:agent:subscribe".into(),
                arguments: serde_json::json!({
                    "process_id": prev,
                    "subscribed": false,
                }),
            });
        }
        self.subscribed_agent_process = Some(proc_id.to_owned());
        net.send(NetCommand::HttpGet {
            id: format!("conv:{proc_id}"),
            path: format!("/api/agents/{}/conversation", url_encode_component(proc_id)),
        });
        net.send(NetCommand::Rpc {
            id: format!("agent_sub:{proc_id}"),
            tool: "patterm:agent:subscribe".into(),
            arguments: serde_json::json!({
                "process_id": proc_id,
                "subscribed": true,
                "snapshot": false,
            }),
        });
    }

    pub fn on_net_event(&mut self, ev: NetEvent, tx: &mut rune::Tx) {
        match ev {
            NetEvent::AuthRequired { detail } => {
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
                self.workbench_fetch_in_flight = true;
                self.workbench_fetch_dirty = false;
                if let Some(net) = &self.net {
                    net.send(NetCommand::HttpGet {
                        id: "workbench".into(),
                        path: "/api/workbench".into(),
                    });
                }
            }
            NetEvent::Disconnected { reason } => {
                self.conn = ConnState::Disconnected;
                self.conn_detail = reason;
                self.subscribed_agent_process = None;
                self.subscribed_pty_process = None;
                self.workbench_fetch_in_flight = false;
                self.workbench_fetch_dirty = false;
                #[cfg(target_arch = "wasm32")]
                {
                    // Schedule wake_after so poll triggers a clean reconnect without tight looping.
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
                if id == "__sign_in" {
                    if ok {
                        self.auth_error = None;
                        self.password = TextEdit::new("");
                        self.conn = ConnState::Connecting;
                        self.conn_detail = "Signed in".into();
                    } else {
                        self.conn = ConnState::AuthRequired;
                        self.auth_error = Some(error.unwrap_or_else(|| "Sign-in failed".into()));
                    }
                    return;
                }
                if id == "workbench" {
                    self.workbench_fetch_in_flight = false;
                    if ok {
                        if let Some(val) = result {
                            if let Ok(read) = serde_json::from_value::<WorkbenchRead>(val) {
                                self.apply_workbench_read(read);
                            }
                        }
                    }
                    if self.workbench_fetch_dirty && self.conn == ConnState::Live {
                        self.workbench_fetch_dirty = false;
                        if let Some(net) = &self.net {
                            self.workbench_fetch_in_flight = true;
                            net.send(NetCommand::HttpGet {
                                id: "workbench".into(),
                                path: "/api/workbench".into(),
                            });
                        }
                    }
                    return;
                }
                if !ok {
                    if let Some(proc_id) = id.strip_prefix("conv:") {
                        if self.active_agent_process_id() == Some(proc_id) {
                            self.conversation_loading = false;
                            self.conversation_error =
                                Some(error.unwrap_or_else(|| "Conversation unavailable".into()));
                        }
                        return;
                    }
                    if id.starts_with("diff:") {
                        self.diff_loading = false;
                        return;
                    }
                    if let Some(err) = error {
                        if id.starts_with("agent_send:") {
                            self.messages.push(ChatRow {
                                id: format!("err-{id}"),
                                role: Role::Assistant,
                                kind: MessageKind::Notice,
                                title: Some("Send failed".into()),
                                text: err,
                                tool_name: None,
                                tool_target: None,
                                tool_command: None,
                                tool_failed: true,
                                streaming: false,
                            });
                        }
                    }
                    return;
                }
                let Some(val) = result else { return };

                if id.starts_with("conv:") {
                    if let Ok(conv) = serde_json::from_value::<AgentConversation>(val) {
                        self.apply_conversation(conv);
                    }
                } else if let Some(rest) = id.strip_prefix("diff:") {
                    if let Ok(summary) = serde_json::from_value::<DiffSummary>(val) {
                        self.apply_diff_summary(rest, summary);
                    }
                } else if id.starts_with("diff_file:") {
                    if let Ok(file) = serde_json::from_value::<DiffFileContents>(val) {
                        self.apply_diff_file(file);
                    }
                } else if id.starts_with("__term_sub:") {
                    if let Ok(sub) = serde_json::from_value::<TerminalSubscribed>(val) {
                        if self.selected_pty_id.as_deref() == Some(&sub.process_id) {
                            self.terminal_controlling = sub.controlling;
                        }
                    }
                } else if id.starts_with("__term_claim:") {
                    self.terminal_controlling = true;
                }
            }
            NetEvent::ServerPush { kind, payload } => match kind.as_str() {
                "workbench-patch" => {
                    if self.workbench_fetch_in_flight {
                        self.workbench_fetch_dirty = true;
                    } else if let Some(net) = &self.net {
                        self.workbench_fetch_in_flight = true;
                        net.send(NetCommand::HttpGet {
                            id: "workbench".into(),
                            path: "/api/workbench".into(),
                        });
                    }
                }
                "conversation-events" => {
                    if let Ok(ev) = serde_json::from_value::<
                        patterm_protocol::agents::ConversationEvents,
                    >(payload)
                    {
                        self.apply_conversation_events(ev);
                    }
                }
                "terminal-control" => {
                    if let Ok(ctrl) = serde_json::from_value::<ControlChange>(payload) {
                        if self.selected_pty_id.as_deref() == Some(&ctrl.process_id) {
                            self.terminal_controlling = ctrl.controlling;
                        }
                    }
                }
                "terminal-lifecycle" => {
                    if let Ok(failed) = serde_json::from_value::<TerminalStreamFailed>(payload) {
                        self.conn_detail = format!("Terminal stream stopped: {}", failed.message);
                    }
                }
                _ => {}
            },
            NetEvent::TerminalFrame(bytes) => {
                let _ = self.terminal_grid.apply_bytes(&bytes);
            }
        }
    }

    fn apply_workbench_read(&mut self, read: WorkbenchRead) {
        let WorkbenchRead::Snapshot { snapshot, .. } = read else {
            return;
        };
        if !self.live_hydrated {
            self.live_hydrated = true;
            self.messages.clear();
            self.expanded_rows.clear();
            self.conversation_loading = false;
            self.conversation_error = None;
            self.diff_file_diffs.clear();
            self.diff_summary_label = "No changes".into();
            self.diff_state.set_files(Vec::new());
            self.diff_loaded_for = None;
        }
        let mut projects = Vec::new();
        let mut sessions = Vec::new();
        let mut processes = Vec::new();
        let mut worktrees = Vec::new();

        for pw in snapshot.projects {
            collect_project_workbench(pw, &mut projects, &mut sessions, &mut processes, &mut worktrees);
        }

        self.projects = projects;
        self.sessions = sessions;
        self.processes = processes;
        self.worktrees = worktrees;

        if self
            .selected_project_id
            .as_ref()
            .is_none_or(|id| !self.projects.iter().any(|p| &p.id == id))
        {
            self.selected_project_id = self.projects.first().map(|p| p.id.clone());
        }
        if self
            .selected_session_id
            .as_ref()
            .is_none_or(|id| !self.sessions.iter().any(|s| &s.id == id))
        {
            self.selected_session_id = self
                .sessions
                .iter()
                .find(|s| Some(&s.project_id) == self.selected_project_id.as_ref() && s.status == "running")
                .or_else(|| self.sessions.iter().find(|s| Some(&s.project_id) == self.selected_project_id.as_ref()))
                .map(|s| s.id.clone());
        }
        if self
            .selected_pty_id
            .as_ref()
            .is_none_or(|id| !self.processes.iter().any(|p| &p.pty_process_id == id))
        {
            self.selected_pty_id = self
                .processes
                .iter()
                .find(|p| Some(&p.project_id) == self.selected_project_id.as_ref() && !p.pty_process_id.is_empty())
                .map(|p| p.pty_process_id.clone());
        }
        if self
            .selected_worktree_id
            .as_ref()
            .is_none_or(|id| !self.worktrees.iter().any(|w| &w.id == id))
        {
            self.selected_worktree_id = self
                .worktrees
                .iter()
                .find(|w| Some(&w.project_id) == self.selected_project_id.as_ref())
                .map(|w| w.id.clone());
        }

        if let Some(net) = self.net.clone() {
            if let Some(proc_id) = self.active_agent_process_id().map(str::to_owned) {
                self.fetch_and_subscribe_agent(net, &proc_id);
            }
            if self.tab == Tab::Terminal {
                self.ensure_terminal_subscribed();
            }
            if self.tab == Tab::Diff {
                self.ensure_diff_loaded();
            }
        }
    }

    fn apply_conversation(&mut self, conv: AgentConversation) {
        if self.active_agent_process_id() != Some(&conv.process_id) {
            return;
        }
        self.conversation_loading = false;
        self.conversation_error = None;
        self.conversation_status = format!("{:?}", conv.snapshot.status).to_lowercase();
        let streaming = matches!(
            conv.snapshot.status,
            patterm_protocol::conversation::DeliveryStatus::Working
        );
        let len = conv.snapshot.messages.len();
        self.messages = conv
            .snapshot
            .messages
            .into_iter()
            .enumerate()
            .map(|(i, m)| chat_row_from_message(m, streaming && i + 1 == len))
            .collect();
    }

    fn apply_conversation_events(
        &mut self,
        events: patterm_protocol::agents::ConversationEvents,
    ) {
        if self.active_agent_process_id() != Some(&events.process_id) {
            return;
        }
        for ev in events.events {
            match ev.change {
                Change::Replace { message } => {
                    let row = chat_row_from_message(*message, false);
                    if let Some(existing) = self.messages.iter_mut().find(|r| r.id == row.id) {
                        *existing = row;
                    } else {
                        self.messages.push(row);
                    }
                }
                Change::Append {
                    id,
                    delta,
                    message_kind,
                    ..
                } => {
                    if let Some(existing) = self.messages.iter_mut().find(|r| r.id == id) {
                        existing.text.push_str(&delta);
                        existing.streaming = true;
                    } else {
                        self.messages.push(ChatRow {
                            id,
                            role: Role::Assistant,
                            kind: message_kind.unwrap_or(MessageKind::Text),
                            title: None,
                            text: delta,
                            tool_name: None,
                            tool_target: None,
                            tool_command: None,
                            tool_failed: false,
                            streaming: true,
                        });
                    }
                }
                Change::Status { status, .. } => {
                    self.conversation_status = format!("{status:?}").to_lowercase();
                    if !matches!(status, patterm_protocol::conversation::DeliveryStatus::Working) {
                        for m in &mut self.messages {
                            m.streaming = false;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn apply_diff_summary(&mut self, rest: &str, summary: DiffSummary) {
        self.diff_loading = false;
        self.diff_summary_label = format!(
            "{} files  +{}  -{}{}",
            summary.totals.files,
            summary.totals.additions,
            summary.totals.deletions,
            if summary.truncated { " (truncated)" } else { "" }
        );
        self.diff_file_diffs.clear();

        let (wt_id, scope_str) = rest.split_once(':').unwrap_or((rest, "branch"));
        let Some(net) = &self.net else { return };

        let text_files: Vec<_> = summary
            .files
            .into_iter()
            .filter(|f| !f.binary)
            .take(12)
            .collect();
        if text_files.is_empty() {
            self.diff_state.set_files(Vec::new());
            self.diff_state.set_mode(self.diff_mode);
            return;
        }
        for f in text_files {
            net.send(NetCommand::HttpGet {
                id: format!("diff_file:{wt_id}:{}", f.path),
                path: format!(
                    "/api/worktrees/{}/diff/file?path={}&scope={scope_str}",
                    url_encode_component(wt_id),
                    url_encode_component(&f.path),
                ),
            });
        }
    }

    fn apply_diff_file(&mut self, file: DiffFileContents) {
        if file.binary || file.too_large {
            return;
        }
        let old = file.old_contents.as_deref().unwrap_or("");
        let new = file.new_contents.as_deref().unwrap_or("");
        let old_path = match file.status {
            DiffFileStatus::Added => None,
            _ => file.previous_path.or_else(|| Some(file.path.clone())),
        };
        let new_path = match file.status {
            DiffFileStatus::Deleted => None,
            _ => Some(file.path.clone()),
        };
        let diff = FileDiff::between(old_path, new_path, old, new);
        self.diff_file_diffs.retain(|(p, _)| p != &file.path);
        self.diff_file_diffs.push((file.path, diff));
        let files: Vec<FileDiff> = self
            .diff_file_diffs
            .iter()
            .map(|(_, d)| d.clone())
            .collect();
        self.diff_state.set_files(files);
        self.diff_state.set_mode(self.diff_mode);
    }
}

fn collect_project_workbench(
    pw: ProjectWorkbench,
    projects: &mut Vec<ProjectEntry>,
    sessions: &mut Vec<SessionEntry>,
    processes: &mut Vec<ProcessEntry>,
    worktrees: &mut Vec<WorktreeEntry>,
) {
    let proj_id = pw.project.project.id.clone();
    projects.push(ProjectEntry {
        id: proj_id.clone(),
        name: pw.project.project.name,
        path: pw.project.project.path,
        host: pw.project.project.host,
    });

    for s in pw.project_sessions {
        if s.exited_at.is_some()
            || s.process_status.as_deref() == Some("closed")
            || s.process_id.as_deref().unwrap_or("").is_empty()
        {
            continue;
        }
        let title = s
            .title
            .or(s.display_name)
            .or(s.last_title)
            .unwrap_or_else(|| s.harness.clone().unwrap_or_else(|| "Agent".into()));
        sessions.push(SessionEntry {
            id: s.id,
            project_id: proj_id.clone(),
            title,
            process_id: s.process_id.unwrap_or_default(),
            status: s.process_status.unwrap_or_else(|| s.resume_status),
            activity: s.activity,
            harness: s.harness.unwrap_or_else(|| "agent".into()),
            model: s.model,
            host: s.host,
        });
    }

    for p in pw.processes {
        if p.kind == ProcessKind::Command && p.status.as_str() == "running" {
            if let Some(pty) = p.pty_process_id {
                processes.push(ProcessEntry {
                    id: p.id,
                    project_id: proj_id.clone(),
                    name: p.name,
                    command: p.command,
                    status: p.status.as_str().to_owned(),
                    activity: format!("{:?}", p.activity).to_lowercase(),
                    pty_process_id: pty,
                    worktree_id: p.worktree_id,
                    host: p.host,
                });
            }
        }
    }

    for w in pw.worktrees {
        worktrees.push(WorktreeEntry {
            id: w.id,
            project_id: proj_id.clone(),
            branch: w.branch.unwrap_or_else(|| "(detached)".into()),
            path: w.worktree_path,
            host: w.host,
        });
    }
}

fn fetch_diff(net: &NetClient, worktree_id: &str, scope: DiffScope) {
    let scope_str = match scope {
        DiffScope::Branch => "branch",
        DiffScope::Uncommitted => "uncommitted",
    };
    net.send(NetCommand::HttpGet {
        id: format!("diff:{worktree_id}:{scope_str}"),
        path: format!(
            "/api/worktrees/{}/diff?scope={scope_str}",
            url_encode_component(worktree_id)
        ),
    });
}

fn url_encode_component(s: &str) -> String {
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

fn chat_row_from_message(m: Message, streaming: bool) -> ChatRow {
    let mut title = m.title;
    let mut text = m.text;
    let mut tool_name = None;
    let mut tool_target = None;
    let mut tool_command = None;
    let mut tool_failed = false;

    if let Some(tool) = m.tool {
        let (label, target, cmd, output, failed) = classify_tool(&tool);
        tool_name = Some(tool.name);
        if title.is_none() {
            title = Some(label);
        }
        tool_target = target;
        tool_command = cmd;
        tool_failed = failed;
        if text.trim().is_empty() {
            if let Some(out) = output {
                text = out;
            }
        }
    }

    ChatRow {
        id: m.id,
        role: m.role,
        kind: m.kind,
        title,
        text,
        tool_name,
        tool_target,
        tool_command,
        tool_failed,
        streaming,
    }
}

fn json_str<'a>(val: &'a Value, keys: &[&str]) -> Option<&'a str> {
    let obj = val.as_object()?;
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(Value::as_str) {
            if !s.trim().is_empty() {
                return Some(s.trim());
            }
        }
    }
    None
}

fn classify_tool(tool: &Tool) -> (String, Option<String>, Option<String>, Option<String>, bool) {
    let lower = tool.name.to_ascii_lowercase();
    let input = tool.input.as_ref().unwrap_or(&Value::Null);
    let state = tool.state.as_ref().unwrap_or(&Value::Null);
    let result = tool.result.as_ref().unwrap_or(&Value::Null);

    let cmd = json_str(input, &["commandLine", "CommandLine", "command", "cmd"]).map(str::to_owned);
    let path = json_str(input, &["path", "Path", "file_path", "filePath", "target_file", "uri"])
        .map(shorten_path);
    let query = json_str(input, &["pattern", "query", "Query", "Pattern"]).map(str::to_owned);

    let title = if lower.contains("run_command") || lower == "bash" || lower.contains("shell") {
        "Run".to_owned()
    } else if lower.contains("read_file") || lower == "read" || lower == "view_file" {
        "Read".to_owned()
    } else if lower.contains("edit_file") || lower == "edit" || lower.contains("write_file") || lower == "write" {
        "Edit".to_owned()
    } else if lower.contains("grep") || lower.contains("search") || lower == "glob" || lower.contains("find") {
        "Search".to_owned()
    } else if let (Some(srv), Some(t)) = (&tool.server, &tool.tool) {
        format!("{srv}.{t}")
    } else {
        tool.name.clone()
    };

    let target = cmd.clone().or(path).or(query);
    let output = json_str(result, &["output", "stdout", "stderr", "text", "error", "message"])
        .or_else(|| json_str(state, &["output", "stdout", "stderr", "error"]))
        .map(str::to_owned);
    let failed = json_str(state, &["status"]) == Some("error")
        || json_str(state, &["status"]) == Some("failed")
        || json_str(result, &["error"]).is_some();

    (title, target, cmd, output, failed)
}

fn shorten_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() <= 3 {
        path.to_owned()
    } else {
        parts[parts.len() - 3..].join("/")
    }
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
        },
    ]
}

fn build_demo_diffs() -> Vec<FileDiff> {
    let old_proto = r#"#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchSnapshot {
    pub projects: Vec<ProjectWorkbench>,
    pub harnesses: Vec<HarnessInstallation>,
    pub sidebar_state: SidebarState,
    pub terminal_available: bool,
}"#;
    let new_proto = r#"#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchSnapshot {
    pub projects: Vec<ProjectWorkbench>,
    pub harnesses: Vec<HarnessInstallation>,
    pub sidebar_state: SidebarState,
    pub terminal_available: bool,
}"#;

    let old_compositor = r#"impl Compositor<AppState> for TerminalCompositor {
    fn animating(&self) -> bool {
        true
    }
}"#;
    let new_compositor = r#"impl<S: TerminalProvider + 'static> Compositor<S> for TerminalCompositor {
    fn animating(&self) -> bool {
        false // 0% idle GPU & CPU when terminal is at rest
    }
    fn draws_own(&self) -> bool {
        self.drew_terminal
    }
}"#;

    vec![
        FileDiff::from_texts("crates/patterm-protocol/src/workbench.rs", old_proto, new_proto),
        FileDiff::from_texts(
            "ui/crates/patterm-ui/src/terminal/compositor.rs",
            old_compositor,
            new_compositor,
        ),
    ]
}
