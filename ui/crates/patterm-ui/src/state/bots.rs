//! Bots & Assistant state: the bot list, per-bot conversations, optimistic
//! sends with retry, and live `assistant-event` reconciliation.
//!
//! A bot is an agent conversation with a face: it runs one process, so its
//! transcript is read from the ordinary agent conversation endpoints and its
//! turns are sent with `patterm:agent:send`. Bot settings come from
//! `GET /api/settings/bots`; live state arrives as `assistant-event` pushes.

use std::collections::{HashMap, HashSet};

use patterm_protocol::agents::{AgentConversation, ConversationEvents};
use patterm_protocol::bots::{
    ASSISTANT_BOT_ID, Bot, BotAvatar, BotAvatarKind, BotPurview, BotRelayState, BotState,
    default_assistant_look,
};
use patterm_protocol::conversation::{Change, DeliveryStatus, Message, MessageKind, Role};
use patterm_protocol::harnesses::{
    FaceColor, FaceEyes, FaceFinish, FaceHat, FaceIdle, FaceMarking, FaceMouth, FaceShape,
    ProfileLook,
};
use rune::TextEdit;
use serde_json::Value;

use super::types::{BotItem, BotSessionEntry, ChatRow, ConnState};
use super::{AppState, Tab, url_encode_component, uuid};
use crate::net::NetCommand;

/// How an optimistic user turn stands against the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendState {
    Sent,
    Pending,
    Failed,
}

/// One transcript row in a bot's conversation, with the send state of the
/// optimistic user turn that may still be waiting on the server.
#[derive(Clone, Debug)]
pub struct BotMessage {
    pub row: ChatRow,
    pub send: SendState,
    pub error: Option<String>,
}

impl BotMessage {
    fn sent(row: ChatRow) -> Self {
        Self {
            row,
            send: SendState::Sent,
            error: None,
        }
    }
}

/// Bots & Assistant state held on `AppState`.
pub struct BotsState {
    pub bots: Vec<BotItem>,
    pub selected_bot_id: Option<String>,
    /// Conversations keyed by bot ID, so switching back is instant.
    pub conversations: HashMap<String, Vec<BotMessage>>,
    pub loading: bool,
    pub error: Option<String>,
    pub composer: TextEdit,
    pub expanded_rows: HashSet<String>,
    /// The mobile picker is showing instead of a conversation.
    pub picker_open: bool,
    /// Each bot's avatar (`BotAvatar.vue`), keyed by bot ID. `BotItem` keeps only the
    /// monogram, so the face, emoji or mark lives here.
    pub avatars: HashMap<String, BotAvatar>,
    /// Focus mode per bot, from its relay state (`relay.focus`): `(allowed, enabled)`.
    pub focus: HashMap<String, (bool, bool)>,
    /// The header's `⋯` actions menu is open.
    pub menu_open: bool,
    /// A start or restart is in flight (`BotPage.vue` `busy`).
    pub busy: bool,
    pub(crate) subscribed_process: Option<String>,
    loaded: bool,
    pub(crate) settings_in_flight: bool,
}

impl BotsState {
    /// Clean empty bot state for live server connections (zero demo fixtures).
    pub fn live() -> Self {
        Self {
            bots: Vec::new(),
            selected_bot_id: None,
            conversations: HashMap::new(),
            loading: false,
            error: None,
            composer: TextEdit::new(""),
            expanded_rows: HashSet::new(),
            picker_open: false,
            avatars: HashMap::new(),
            focus: HashMap::new(),
            menu_open: false,
            busy: false,
            subscribed_process: None,
            loaded: false,
            settings_in_flight: false,
        }
    }

    /// Wipe demo fixtures so live hydration starts completely clean.
    pub fn reset_for_live(&mut self) {
        self.bots.clear();
        self.selected_bot_id = None;
        self.conversations.clear();
        self.loading = false;
        self.error = None;
        self.composer = TextEdit::new("");
        self.expanded_rows.clear();
        self.picker_open = false;
        self.avatars.clear();
        self.focus.clear();
        self.menu_open = false;
        self.busy = false;
        self.subscribed_process = None;
        self.loaded = false;
        self.settings_in_flight = false;
    }

    pub fn selected(&self) -> Option<&BotItem> {
        self.selected_bot_id
            .as_ref()
            .and_then(|id| self.bots.iter().find(|b| &b.id == id))
            .or_else(|| self.bots.first())
    }

    pub fn messages(&self) -> &[BotMessage] {
        self.selected_bot_id
            .as_ref()
            .and_then(|id| self.conversations.get(id))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn is_working(&self, bot: &BotItem) -> bool {
        if bot.activity == "working" {
            return true;
        }
        self.conversations
            .get(&bot.id)
            .is_some_and(|rows| rows.iter().any(|m| m.row.streaming))
    }

    fn selected_id(&self) -> Option<String> {
        self.selected().map(|bot| bot.id.clone())
    }

    fn push_optimistic(&mut self, bot_id: &str, message_id: &str, text: String) {
        let rows = self.conversations.entry(bot_id.to_owned()).or_default();
        rows.retain(|m| m.row.id != message_id);
        rows.push(BotMessage {
            row: ChatRow {
                id: message_id.to_owned(),
                role: Role::User,
                kind: MessageKind::Text,
                text,
                ..ChatRow::default()
            },
            send: SendState::Pending,
            error: None,
        });
    }

    fn mark_sent(&mut self, message_id: &str) {
        for rows in self.conversations.values_mut() {
            if let Some(m) = rows.iter_mut().find(|m| m.row.id == message_id) {
                m.send = SendState::Sent;
                m.error = None;
            }
        }
    }

    fn mark_failed(&mut self, message_id: &str, error: String) {
        for rows in self.conversations.values_mut() {
            if let Some(m) = rows.iter_mut().find(|m| m.row.id == message_id) {
                m.send = SendState::Failed;
                m.error = Some(error.clone());
            }
        }
    }

    /// Replace one bot's transcript with a fetched snapshot, keeping local
    /// turns the server never accepted (pending or failed sends).
    fn apply_conversation(&mut self, bot_id: &str, conv: AgentConversation) {
        let streaming = matches!(conv.snapshot.status, DeliveryStatus::Working);
        let len = conv.snapshot.messages.len();
        let mut next: Vec<BotMessage> = conv
            .snapshot
            .messages
            .into_iter()
            .enumerate()
            .map(|(i, m)| BotMessage::sent(chat_row_from_message(m, streaming && i + 1 == len)))
            .collect();

        if let Some(previous) = self.conversations.get(bot_id) {
            for local in previous {
                if local.send != SendState::Sent && !next.iter().any(|m| m.row.id == local.row.id) {
                    next.push(local.clone());
                }
            }
        }

        self.conversations.insert(bot_id.to_owned(), next);
        if let Some(bot) = self.bots.iter_mut().find(|b| b.id == bot_id) {
            if streaming {
                bot.activity = "working".into();
            }
        }
    }

    fn apply_bot_events(&mut self, events: &ConversationEvents) {
        let Some(bot_id) = self.bot_id_for_process(&events.process_id) else {
            return;
        };
        let rows = self.conversations.entry(bot_id.clone()).or_default();

        for ev in &events.events {
            match &ev.change {
                Change::Replace { message } => {
                    let row = chat_row_from_message((**message).clone(), false);
                    if let Some(existing) = rows.iter_mut().find(|m| m.row.id == row.id) {
                        existing.row = row;
                        existing.send = SendState::Sent;
                        existing.error = None;
                    } else {
                        rows.push(BotMessage::sent(row));
                    }
                }
                Change::Append {
                    id,
                    delta,
                    message_kind,
                    ..
                } => {
                    if let Some(existing) = rows.iter_mut().find(|m| &m.row.id == id) {
                        existing.row.text.push_str(delta);
                        existing.row.streaming = true;
                        existing.send = SendState::Sent;
                    } else {
                        rows.push(BotMessage::sent(ChatRow {
                            id: id.clone(),
                            role: Role::Assistant,
                            kind: message_kind.unwrap_or(MessageKind::Text),
                            text: delta.clone(),
                            streaming: true,
                            ..ChatRow::default()
                        }));
                    }
                }
                Change::Status { status, .. } => {
                    if let Some(bot) = self.bots.iter_mut().find(|b| b.id == bot_id) {
                        bot.activity = if matches!(status, DeliveryStatus::Working) {
                            "working".into()
                        } else {
                            "idle".into()
                        };
                    }
                    if !matches!(status, DeliveryStatus::Working) {
                        for m in rows.iter_mut() {
                            m.row.streaming = false;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn bot_id_for_process(&self, process_id: &str) -> Option<String> {
        self.bots
            .iter()
            .find(|b| b.process_id.as_deref() == Some(process_id))
            .map(|b| b.id.clone())
    }

    fn apply_overview(&mut self, wire: BotsOverviewWire, pinned: &HashMap<String, bool>) {
        let states: HashMap<String, BotState> = wire
            .states
            .into_iter()
            .map(|state| (state.bot_id.clone(), state))
            .collect();

        let previous: HashMap<String, BotItem> = self
            .bots
            .drain(..)
            .map(|item| (item.id.clone(), item))
            .collect();

        let mut items: Vec<BotItem> = Vec::new();
        let avatars = &mut self.avatars;
        let mut add = |bot: Bot, is_remote: bool| {
            avatars.insert(bot.id.clone(), bot.avatar.clone());
            let state = states.get(&bot.id);
            let mut item = item_from_bot(bot, state, is_remote);
            if let Some(&flag) = pinned.get(&item.id) {
                item.pinned = flag;
            } else if let Some(old) = previous.get(&item.id) {
                item.pinned = old.pinned;
            }
            if let Some(old) = previous.get(&item.id) {
                item.activity = old.activity.clone();
                if item.process_id.is_none() {
                    item.process_id = old.process_id.clone();
                }
                if item.session_id.is_none() {
                    item.session_id = old.session_id.clone();
                }
            }
            items.push(item);
        };

        for bot in wire.bots {
            add(bot, false);
        }
        for bot in wire.remote {
            add(bot, true);
        }

        // The assistant first, then this host's bots, then paired hosts'.
        items.sort_by_key(|bot| (!bot.assistant, bot.remote, bot.name.to_ascii_lowercase()));
        self.bots = items;

        if self
            .selected_bot_id
            .as_ref()
            .is_none_or(|id| !self.bots.iter().any(|b| &b.id == id))
        {
            self.selected_bot_id = self.bots.first().map(|b| b.id.clone());
        }
    }

    fn merge_sessions(&mut self, sessions: Vec<BotSessionEntry>) {
        for session in sessions {
            let Some(bot_id) = session.bot_id.clone() else {
                continue;
            };
            let live = !session.exited && !session.process_id.is_empty();
            let item = if let Some(item) = self
                .bots
                .iter_mut()
                .find(|b| b.id == bot_id || bot_ids_match(&b.id, &bot_id))
            {
                item
            } else {
                // A session whose bot is not in settings yet (or whose bot
                // was removed): still show it rather than dropping it.
                self.bots.push(stub_bot_from_session(&session));
                self.bots.last_mut().expect("just pushed")
            };
            if live {
                item.process_id = Some(session.process_id.clone());
                item.session_id = Some(session.id.clone());
                item.activity = if session.activity.is_empty() {
                    "idle".into()
                } else {
                    session.activity.clone()
                };
                if item.harness.is_empty() {
                    item.harness = session.harness.clone();
                }
                if item.model.is_none() {
                    item.model = session.model.clone();
                }
            } else if item.process_id.as_deref() == Some(session.process_id.as_str()) {
                item.process_id = None;
                item.session_id = Some(session.id.clone());
                item.activity = "dead".into();
            }
        }

        if self
            .selected_bot_id
            .as_ref()
            .is_none_or(|id| !self.bots.iter().any(|b| &b.id == id))
        {
            self.selected_bot_id = self.bots.first().map(|b| b.id.clone());
        }
    }

    fn apply_live_state(&mut self, state: BotRelayState) -> bool {
        let Some(item) = self
            .bots
            .iter_mut()
            .find(|b| bot_ids_match(&b.id, &state.bot_id))
        else {
            return false;
        };
        let changed_process = item.process_id != state.process_id;
        self.focus
            .insert(item.id.clone(), (state.focus.allowed, state.focus.enabled));
        item.enabled = state.enabled;
        item.process_id = state.process_id.clone();
        if state.process_id.is_none() && item.activity == "working" {
            item.activity = "idle".into();
        }
        changed_process
    }
}

impl AppState {
    /// Pin a bot to the mode rail, or unpin it (`setBotPinned`). The rail keeps the choice for
    /// this session; bot settings written by this client don't carry it yet.
    pub fn set_bot_pinned(&mut self, bot_id: &str, pinned: bool) {
        if let Some(bot) = self.bots.bots.iter_mut().find(|b| b.id == bot_id) {
            bot.pinned = pinned;
        }
    }

    /// A helper the bot started is waiting on the user (`waitingHelper`).
    pub fn bot_waiting_helper(&self, bot: &BotItem) -> bool {
        let Some(session_id) = bot.session_id.as_deref() else {
            return false;
        };
        self.sessions
            .iter()
            .any(|s| s.parent_id.as_deref() == Some(session_id) && super::shell::session_waiting(s))
    }

    /// The first line of the bot's last reply, as its row previews it.
    pub fn bot_preview(&self, bot_id: &str) -> Option<String> {
        self.bots
            .conversations
            .get(bot_id)?
            .iter()
            .rev()
            .find(|m| m.row.role == Role::Assistant && m.row.kind == MessageKind::Text)
            .and_then(|m| m.row.text.lines().map(str::trim).find(|l| !l.is_empty()))
            .map(str::to_owned)
    }

    /// Read the bot list once a live connection is up.
    pub fn ensure_bots_loaded(&mut self) {
        if self.conn != ConnState::Live || self.bots.loaded || self.bots.settings_in_flight {
            return;
        }
        let Some(net) = self.net.clone() else { return };
        self.bots.settings_in_flight = true;
        if self.bots.bots.is_empty() {
            self.bots.loading = true;
        }
        net.send(NetCommand::HttpGet {
            id: "bot_settings".into(),
            path: "/api/settings/bots".into(),
        });
    }

    /// Open a bot's conversation, switching tabs and subscribing when live.
    pub fn select_bot(&mut self, bot_id: &str) {
        self.drawer_open = false;
        self.project_menu_open = false;
        self.shell.bot_picker_open = false;
        self.shell.select_bot(bot_id);
        self.tab = Tab::Bots;
        let changed = self.bots.selected_bot_id.as_deref() != Some(bot_id);
        self.bots.selected_bot_id = Some(bot_id.to_owned());
        self.bots.picker_open = false;
        if changed {
            self.bots.error = None;
        }
        self.ensure_bots_loaded();
        self.bots_ensure_conversation();
        self.enter_mobile_detail();
    }

    /// Bot settings changed elsewhere: read them again so faces and pictures stay current.
    pub(crate) fn bots_on_data_changed(&mut self, payload: &Value) {
        let settings = payload
            .get("topics")
            .and_then(Value::as_array)
            .is_some_and(|topics| topics.iter().any(|t| t.as_str() == Some("settings")));
        if settings && self.conn == ConnState::Live {
            self.bots.loaded = false;
            self.ensure_bots_loaded();
        }
    }

    /// The selected bot's avatar, when its settings carry one.
    pub fn bot_avatar(&self, bot_id: &str) -> Option<&BotAvatar> {
        self.bots.avatars.get(bot_id)
    }

    /// Open or close the bot header's `⋯` actions menu.
    pub fn toggle_bot_menu(&mut self) {
        self.bots.menu_open = !self.bots.menu_open;
    }

    /// `BotPage.vue` `restart(fresh)`: restart a running bot over the socket, or start one
    /// that isn't running, on a new conversation when `fresh`.
    pub fn restart_bot(&mut self, fresh: bool) {
        self.bots.menu_open = false;
        if self.bots.busy {
            return;
        }
        let Some(bot) = self.bots.selected().cloned() else {
            return;
        };
        self.bots.error = None;
        if self.conn != ConnState::Live {
            // Offline demo: the bot simply comes back, fresh when asked.
            if fresh {
                self.bots.conversations.insert(bot.id.clone(), Vec::new());
            }
            if let Some(item) = self.bots.bots.iter_mut().find(|b| b.id == bot.id) {
                item.activity = "idle".into();
                item.enabled = true;
                if item.process_id.is_none() {
                    item.process_id = Some(format!("bot_proc_{}", item.id));
                }
            }
            return;
        }
        let Some(net) = self.net.clone() else { return };
        self.bots.busy = true;
        match bot.process_id.clone() {
            Some(process_id) => net.send(NetCommand::Rpc {
                id: format!("bot_restart:{}", bot.id),
                tool: "patterm:bot:restart".into(),
                arguments: serde_json::json!({ "process_id": process_id, "fresh": fresh }),
            }),
            None => net.send(NetCommand::HttpPost {
                id: format!("bot_start:{}", bot.id),
                path: format!("/api/bots/{}/start", url_encode_component(&bot.id)),
                body: Some(serde_json::json!({ "fresh": fresh })),
            }),
        }
        if fresh {
            self.bots.conversations.insert(bot.id.clone(), Vec::new());
        }
    }

    /// Turn the selected bot's Focus mode on or off (`setBotFocus`).
    pub fn toggle_bot_focus(&mut self) {
        self.bots.menu_open = false;
        let Some(bot_id) = self.bots.selected_id() else {
            return;
        };
        let (allowed, enabled) = self.bots.focus.get(&bot_id).copied().unwrap_or_default();
        if !allowed {
            return;
        }
        self.bots.focus.insert(bot_id.clone(), (allowed, !enabled));
        if self.conn != ConnState::Live {
            return;
        }
        if let Some(net) = self.net.clone() {
            net.send(NetCommand::HttpPut {
                id: format!("bot_focus:{bot_id}"),
                path: format!("/api/bots/{}/focus", url_encode_component(&bot_id)),
                body: Some(serde_json::json!({ "enabled": !enabled })),
            });
        }
    }

    /// Stop the bot's current turn (`BotChat.vue` `interrupt`).
    pub fn interrupt_bot(&mut self) {
        let Some(bot) = self.bots.selected().cloned() else {
            return;
        };
        if self.conn == ConnState::Live {
            if let (Some(net), Some(process_id)) = (self.net.clone(), bot.process_id.clone()) {
                net.send(NetCommand::Rpc {
                    id: format!("bot_interrupt:{process_id}"),
                    tool: "patterm:agent:interrupt".into(),
                    arguments: serde_json::json!({ "process_id": process_id }),
                });
                return;
            }
        }
        if let Some(item) = self.bots.bots.iter_mut().find(|b| b.id == bot.id) {
            item.activity = "idle".into();
        }
        if let Some(rows) = self.bots.conversations.get_mut(&bot.id) {
            for m in rows.iter_mut() {
                m.row.streaming = false;
            }
        }
    }

    /// Open the session context beside the bot (`openPeek({ kind: 'context' })`).
    pub fn open_bot_context(&mut self) {
        self.bots.menu_open = false;
        self.context.sidebar_open = true;
        self.ensure_context_loaded();
        self.ensure_session_context_loaded();
    }

    /// Open Settings › Bots on the selected bot (`openSettings`).
    pub fn open_bot_settings(&mut self) {
        self.bots.menu_open = false;
        let id = self.bots.selected_id();
        self.open_settings(super::settings::SettingsSection::Bots);
        if let Some(id) = id {
            self.settings_edit_bot(&id);
        }
    }

    /// Pin or unpin the selected bot on the mode rail from its menu.
    pub fn toggle_selected_bot_pinned(&mut self) {
        self.bots.menu_open = false;
        if let Some(bot) = self.bots.selected().cloned() {
            self.set_bot_pinned(&bot.id, !bot.pinned);
        }
    }

    /// Open the helper the bot started that is waiting on the user (`openHelper`).
    pub fn open_bot_waiting_helper(&mut self) {
        let Some(session_id) = self.bots.selected().and_then(|b| b.session_id.clone()) else {
            return;
        };
        let helper = self
            .sessions
            .iter()
            .find(|s| {
                s.parent_id.as_deref() == Some(session_id.as_str())
                    && super::shell::session_waiting(s)
            })
            .map(|s| s.id.clone());
        if let Some(id) = helper {
            self.select_session(&id);
        }
    }

    /// Open the mobile bot picker sheet without leaving the Bots tab.
    pub fn show_bot_picker(&mut self) {
        self.shell.bot_picker_open = true;
    }

    pub(crate) fn bots_ensure_conversation(&mut self) {
        let Some((bot_id, process_id)) = self.bots.selected().and_then(|bot| {
            bot.process_id
                .clone()
                .map(|process_id| (bot.id.clone(), process_id))
        }) else {
            return;
        };
        if self.conn != ConnState::Live {
            return;
        }
        let Some(net) = self.net.clone() else { return };
        if self.bots.subscribed_process.as_deref() == Some(process_id.as_str()) {
            return;
        }
        if let Some(previous) = self.bots.subscribed_process.take() {
            net.send(NetCommand::Rpc {
                id: format!("bot_unsub:{previous}"),
                tool: "patterm:agent:subscribe".into(),
                arguments: serde_json::json!({
                    "process_id": previous,
                    "subscribed": false,
                }),
            });
        }
        self.bots.subscribed_process = Some(process_id.clone());
        if !self.bots.conversations.contains_key(&bot_id) {
            self.bots.loading = true;
        }
        self.bots.error = None;
        net.send(NetCommand::HttpGet {
            id: format!("bot_conv:{process_id}"),
            path: format!(
                "/api/agents/{}/conversation",
                url_encode_component(&process_id)
            ),
        });
        net.send(NetCommand::Rpc {
            id: format!("bot_sub:{process_id}"),
            tool: "patterm:agent:subscribe".into(),
            arguments: serde_json::json!({
                "process_id": process_id,
                "subscribed": true,
                "snapshot": false,
            }),
        });
    }

    /// Send the composer to the selected bot, optimistically.
    pub fn send_bot_message(&mut self) {
        let raw = self.bots.composer.text.trim().to_owned();
        if raw.is_empty() {
            return;
        }
        let Some(bot_id) = self.bots.selected_id() else {
            return;
        };
        let process_id = self.bots.selected().and_then(|bot| bot.process_id.clone());
        if self.conn == ConnState::Live && process_id.is_none() {
            self.bots.error = Some("This bot is not running".into());
            return;
        }
        self.bots.composer = TextEdit::new("");
        self.bots.error = None;

        let message_id = uuid::new_v4();
        self.bots.push_optimistic(&bot_id, &message_id, raw.clone());

        if self.conn == ConnState::Live {
            if let (Some(net), Some(process_id)) = (&self.net, process_id) {
                net.send(NetCommand::Rpc {
                    id: format!("bot_send:{message_id}"),
                    tool: "patterm:agent:send".into(),
                    arguments: serde_json::json!({
                        "process_id": process_id,
                        "message_id": message_id,
                        "text": raw,
                        "references": [],
                        "attachments": [],
                    }),
                });
                return;
            }
        }

        // Offline demo: accept the turn and answer it locally.
        self.bots.mark_sent(&message_id);
        self.demo_bot_reply(&bot_id, &raw);
    }

    /// Retry a failed optimistic send after a connection drop.
    pub fn retry_bot_message(&mut self, message_id: &str) {
        let Some(bot_id) = self.bots.selected_id() else {
            return;
        };
        let Some((text, process_id)) = self
            .bots
            .conversations
            .get(&bot_id)
            .and_then(|rows| rows.iter().find(|m| m.row.id == message_id))
            .filter(|m| m.send == SendState::Failed)
            .map(|m| {
                (
                    m.row.text.clone(),
                    self.bots.selected().and_then(|b| b.process_id.clone()),
                )
            })
        else {
            return;
        };

        if let Some(rows) = self.bots.conversations.get_mut(&bot_id) {
            if let Some(m) = rows.iter_mut().find(|m| m.row.id == message_id) {
                m.send = SendState::Pending;
                m.error = None;
            }
        }
        self.bots.error = None;

        if self.conn == ConnState::Live {
            if let (Some(net), Some(process_id)) = (&self.net, process_id) {
                net.send(NetCommand::Rpc {
                    id: format!("bot_send:{message_id}"),
                    tool: "patterm:agent:send".into(),
                    arguments: serde_json::json!({
                        "process_id": process_id,
                        "message_id": message_id,
                        "text": text,
                        "references": [],
                        "attachments": [],
                    }),
                });
                return;
            }
        }

        self.bots.mark_sent(message_id);
        self.demo_bot_reply(&bot_id, &text);
    }

    pub(crate) fn bots_on_net_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        if id == "bot_settings" {
            self.bots.settings_in_flight = false;
            self.bots.loading = false;
            if ok {
                if let Some(value) = result {
                    let pinned = pinned_flags(&value);
                    if let Some(wire) = parse_overview(&value) {
                        self.bots.apply_overview(wire, &pinned);
                        self.bots.loaded = true;
                        self.bots_ensure_conversation();
                        return;
                    }
                }
                self.bots.error = Some("Bots could not be read".into());
            } else {
                self.bots.error = Some(error.unwrap_or_else(|| "Bots unavailable".into()));
            }
            return;
        }

        if let Some(process_id) = id.strip_prefix("bot_conv:") {
            self.bots.loading = false;
            if ok {
                if let Some(value) = result {
                    if let Ok(conv) = serde_json::from_value::<AgentConversation>(value) {
                        if conv.process_id == process_id {
                            if let Some(bot_id) = self.bots.bot_id_for_process(&conv.process_id) {
                                self.bots.apply_conversation(&bot_id, conv);
                            }
                        }
                    }
                } else {
                    self.bots.error = Some("Conversation unavailable".into());
                }
            } else {
                self.bots.error = Some(error.unwrap_or_else(|| "Conversation unavailable".into()));
            }
            return;
        }

        if let Some(message_id) = id.strip_prefix("bot_send:") {
            if ok {
                self.bots.mark_sent(message_id);
            } else {
                self.bots
                    .mark_failed(message_id, error.unwrap_or_else(|| "Send failed".into()));
            }
            return;
        }
        if let Some(bot_id) = id
            .strip_prefix("bot_restart:")
            .or_else(|| id.strip_prefix("bot_start:"))
        {
            self.bots.busy = false;
            if !ok {
                self.bots.error = Some(error.unwrap_or_else(|| "The bot could not start".into()));
                return;
            }
            let started = result
                .and_then(|value| parse_state(&value))
                .filter(|state| state.process_id.is_some());
            if let Some(state) = started {
                if let Some(item) = self.bots.bots.iter_mut().find(|b| b.id == bot_id) {
                    item.process_id = state.process_id;
                    item.session_id = state.session_id.or(item.session_id.take());
                    item.activity = "idle".into();
                }
                self.bots.subscribed_process = None;
                self.bots_ensure_conversation();
            }
            return;
        }
        if let Some(bot_id) = id.strip_prefix("bot_focus:") {
            if ok {
                if let Some(state) =
                    result.and_then(|value| serde_json::from_value::<BotRelayState>(value).ok())
                {
                    self.bots.apply_live_state(state);
                }
            } else {
                if let Some(entry) = self.bots.focus.get_mut(bot_id) {
                    entry.1 = !entry.1;
                }
                self.bots.error = Some(error.unwrap_or_else(|| "Focus mode unavailable".into()));
            }
            return;
        }
        // bot_sub / bot_unsub / bot_interrupt replies need no work.
    }

    /// Apply a pushed `assistant-event`. Returns true when it was one.
    pub(crate) fn bots_on_server_push(&mut self, kind: &str, payload: Value) -> bool {
        if kind != "assistant-event" {
            return false;
        }
        let Some(event_type) = payload.get("type").and_then(Value::as_str) else {
            return true;
        };
        if event_type == "state" {
            if let Some(state_val) = payload.get("state") {
                if let Ok(state) = serde_json::from_value::<BotRelayState>(state_val.clone()) {
                    let changed_process = self.bots.apply_live_state(state);
                    if changed_process
                        && self
                            .bots
                            .selected()
                            .is_some_and(|bot| bot.process_id.is_some())
                    {
                        self.bots_ensure_conversation();
                    }
                }
            }
        }
        true
    }

    pub(crate) fn bots_on_conversation_events(&mut self, events: &ConversationEvents) {
        self.bots.apply_bot_events(events);
    }

    pub(crate) fn bots_sync_sessions(&mut self, sessions: Vec<BotSessionEntry>) {
        self.bots.merge_sessions(sessions);
    }

    fn demo_bot_reply(&mut self, bot_id: &str, sent: &str) {
        let rows = self
            .bots
            .conversations
            .entry(bot_id.to_owned())
            .or_default();
        let reply_id = format!("demo-reply-{}", rows.len() + 1);
        rows.push(BotMessage::sent(ChatRow {
            id: reply_id,
            role: Role::Assistant,
            kind: MessageKind::Text,
            text: format!(
                "Got it — I'll pick that up now.\n\n> {}\n\nI'll report back when it lands.",
                sent.lines().next().unwrap_or_default()
            ),
            ..ChatRow::default()
        }));
        if let Some(bot) = self.bots.bots.iter_mut().find(|b| b.id == bot_id) {
            bot.activity = "working".into();
        }
    }
}

/// The `GET /api/settings/bots` body, flattened the way `BotsOverview` is.
#[derive(Debug, Default)]
struct BotsOverviewWire {
    bots: Vec<Bot>,
    states: Vec<BotState>,
    remote: Vec<Bot>,
}

/// Read the overview entry by entry, so one odd bot or state never blanks the whole list.
/// `None` only when the body is not an object at all.
fn parse_overview(value: &Value) -> Option<BotsOverviewWire> {
    let object = value.as_object()?;
    let list = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
    };
    Some(BotsOverviewWire {
        bots: list("bots").filter_map(parse_bot).collect(),
        states: list("states").filter_map(parse_state).collect(),
        remote: list("remote").filter_map(parse_bot).collect(),
    })
}

/// A bot, falling back to field-by-field parsing when any optional or newer enum field
/// (such as `voice`, `discord`, `purview`, or a saved face part) doesn't match the strict wire type.
fn parse_bot(value: &Value) -> Option<Bot> {
    if let Ok(bot) = serde_json::from_value::<Bot>(value.clone()) {
        return Some(bot);
    }
    let object = value.as_object()?;
    let id = object.get("id").and_then(Value::as_str)?.to_owned();
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&id)
        .to_owned();
    fn field_or<T: serde::de::DeserializeOwned>(
        object: &serde_json::Map<String, Value>,
        key: &str,
        fallback: T,
    ) -> T {
        object
            .get(key)
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or(fallback)
    }
    let opt_str = |key: &str| object.get(key).and_then(Value::as_str).map(str::to_owned);
    Some(Bot {
        id,
        name,
        host: opt_str("host"),
        harness: field_or(object, "harness", patterm_protocol::harnesses::HarnessId::Codex),
        model: opt_str("model"),
        reasoning: opt_str("reasoning"),
        service_tier: opt_str("serviceTier"),
        avatar: parse_avatar(object.get("avatar")),
        purview: field_or(object, "purview", BotPurview::None),
        instructions: opt_str("instructions").unwrap_or_default(),
        enabled: object.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        memory: object.get("memory").and_then(Value::as_bool).unwrap_or(true),
        memory_budget_tokens: object
            .get("memoryBudgetTokens")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(4000),
        voice: field_or(object, "voice", Default::default()),
        digests: object.get("digests").and_then(Value::as_bool).unwrap_or(false),
        focus: object.get("focus").and_then(Value::as_bool).unwrap_or(false),
        requests: object.get("requests").and_then(Value::as_bool).unwrap_or(false),
        discord: field_or(object, "discord", Default::default()),
        pinned: object.get("pinned").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// `BotAvatar`, with the assistant's face standing in for any missing or unknown part.
fn parse_avatar(value: Option<&Value>) -> BotAvatar {
    let field = |key: &str| value.and_then(|v| v.get(key)).cloned();
    let text = |key: &str| field(key).and_then(|v| v.as_str().map(str::to_owned));
    BotAvatar {
        kind: field("kind")
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        look: parse_look(value.and_then(|v| v.get("look"))),
        emoji: text("emoji"),
        picture: text("picture"),
    }
}

/// `ProfileLook`, part by part over `default_assistant_look()`.
fn parse_look(value: Option<&Value>) -> ProfileLook {
    fn part<T: serde::de::DeserializeOwned>(value: Option<&Value>, key: &str, slot: &mut T) {
        if let Some(parsed) = value
            .and_then(|v| v.get(key))
            .and_then(|v| serde_json::from_value(v.clone()).ok())
        {
            *slot = parsed;
        }
    }
    let mut look = default_assistant_look();
    part(value, "color", &mut look.color);
    part(value, "shape", &mut look.shape);
    part(value, "finish", &mut look.finish);
    part(value, "marking", &mut look.marking);
    part(value, "eyes", &mut look.eyes);
    part(value, "mouth", &mut look.mouth);
    part(value, "cheeks", &mut look.cheeks);
    part(value, "hat", &mut look.hat);
    part(value, "accent", &mut look.accent);
    part(value, "idle", &mut look.idle);
    look
}

/// A bot's live session, in the server's snake_case or a camelCase client's shape.
fn parse_state(value: &Value) -> Option<BotState> {
    let text = |snake: &str, camel: &str| {
        value
            .get(snake)
            .or_else(|| value.get(camel))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    Some(BotState {
        bot_id: text("bot_id", "botId")?,
        process_id: text("process_id", "processId"),
        session_id: text("session_id", "sessionId"),
    })
}

fn item_from_bot(bot: Bot, state: Option<&BotState>, is_remote: bool) -> BotItem {
    let assistant = is_assistant_id(&bot.id);
    let (scope_label, cross_project) = match &bot.purview {
        BotPurview::All => ("All projects".to_owned(), true),
        BotPurview::None => ("No projects".to_owned(), false),
        BotPurview::Projects { project_ids } => {
            let label = match project_ids.len() {
                0 => "No projects".to_owned(),
                1 => "1 project".to_owned(),
                n => format!("{n} projects"),
            };
            (label, false)
        }
    };
    let initial = bot
        .name
        .trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "B".into());

    BotItem {
        id: bot.id.clone(),
        name: bot.name.clone(),
        host: bot
            .host
            .clone()
            .or_else(|| is_remote.then(|| "paired host".into())),
        harness: bot.harness.as_str().to_owned(),
        model: bot.model.clone(),
        reasoning: bot.reasoning.clone(),
        assistant,
        enabled: bot.enabled,
        pinned: assistant,
        remote: is_remote || bot.host.is_some(),
        scope_label,
        cross_project,
        accent: accent_for(&bot.id),
        initial,
        process_id: state.and_then(|s| s.process_id.clone()),
        session_id: state.and_then(|s| s.session_id.clone()),
        activity: if state.and_then(|s| s.process_id.as_ref()).is_some() {
            "idle".into()
        } else {
            "dead".into()
        },
    }
}

fn stub_bot_from_session(session: &BotSessionEntry) -> BotItem {
    let id = session.bot_id.clone().unwrap_or_else(|| "assistant".into());
    let assistant = is_assistant_id(&id);
    BotItem {
        id: id.clone(),
        name: session.title.clone(),
        host: session.host.clone(),
        harness: session.harness.clone(),
        model: session.model.clone(),
        reasoning: None,
        assistant,
        enabled: true,
        pinned: assistant,
        remote: session.host.is_some(),
        scope_label: if assistant {
            "All projects".to_owned()
        } else {
            "Its projects".to_owned()
        },
        cross_project: assistant,
        accent: accent_for(&id),
        initial: session
            .title
            .trim()
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "B".into()),
        process_id: (!session.exited && !session.process_id.is_empty())
            .then(|| session.process_id.clone()),
        session_id: Some(session.id.clone()),
        activity: if session.exited {
            "dead".into()
        } else if session.activity.is_empty() {
            "idle".into()
        } else {
            session.activity.clone()
        },
    }
}

/// `pinned` from each bot in a `GET /api/settings/bots` body, which the protocol `Bot` leaves
/// out, keyed by ID (remote bots by their host-qualified ID as listed).
fn pinned_flags(value: &Value) -> HashMap<String, bool> {
    ["bots", "remote"]
        .iter()
        .filter_map(|list| value.get(*list).and_then(Value::as_array))
        .flatten()
        .filter_map(|bot| {
            let id = bot.get("id")?.as_str()?.to_owned();
            let pinned = bot.get("pinned")?.as_bool()?;
            Some((id, pinned))
        })
        .collect()
}

fn is_assistant_id(id: &str) -> bool {
    id == ASSISTANT_BOT_ID || id.rsplit(':').next() == Some(ASSISTANT_BOT_ID)
}

/// Remote bot IDs are host-qualified (`workstation:assistant`) while a relay
/// state event names the bot as the owning host saved it (`assistant`).
fn bot_ids_match(item_id: &str, state_id: &str) -> bool {
    item_id == state_id || item_id.rsplit(':').next() == Some(state_id)
}

fn accent_for(id: &str) -> usize {
    let hash = id.bytes().fold(0u32, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(byte as u32)
    });
    (hash % 6) as usize
}

fn chat_row_from_message(m: Message, streaming: bool) -> ChatRow {
    super::chat_row::from_message(m, streaming)
}

// ---------------------------------------------------------------------------
// Offline demo fixtures
// ---------------------------------------------------------------------------

impl BotsState {
    pub fn demo() -> Self {
        let bots = vec![
            demo_bot(
                "assistant",
                "Patterm Assistant",
                None,
                "codex",
                Some("gpt-5.4"),
                false,
                "All projects",
                true,
                0,
                "working",
                Some("bot_proc_assistant"),
                Some("bot_sess_assistant"),
            ),
            demo_bot(
                "catwalk",
                "Catwalk",
                None,
                "claude",
                Some("claude-opus-4-6"),
                false,
                "3 projects",
                false,
                2,
                "idle",
                Some("bot_proc_catwalk"),
                Some("bot_sess_catwalk"),
            ),
            demo_bot(
                "workstation:sentinel",
                "Sentinel",
                Some("workstation"),
                "codex",
                Some("gpt-5.4"),
                false,
                "All projects",
                true,
                4,
                "permission",
                Some("bot_proc_sentinel"),
                Some("bot_sess_sentinel"),
            ),
        ];

        let mut conversations = HashMap::new();
        conversations.insert(
            "assistant".into(),
            demo_timed(
                demo_assistant_conversation(),
                &[95, 94, 94, 94, 94, 93, 12, 11, 2],
            ),
        );
        conversations.insert(
            "catwalk".into(),
            demo_timed(demo_catwalk_conversation(), &[40, 39, 39, 38]),
        );
        conversations.insert(
            "workstation:sentinel".into(),
            demo_timed(demo_sentinel_conversation(), &[7, 6]),
        );

        let mut avatars = HashMap::new();
        avatars.insert(
            "assistant".into(),
            BotAvatar {
                kind: BotAvatarKind::Face,
                look: default_assistant_look(),
                emoji: None,
                picture: None,
            },
        );
        avatars.insert(
            "catwalk".into(),
            demo_avatar(BotAvatarKind::Face, FaceColor::Violet),
        );
        avatars.insert(
            "workstation:sentinel".into(),
            demo_avatar(BotAvatarKind::Face, FaceColor::Teal),
        );
        let mut focus = HashMap::new();
        focus.insert("assistant".into(), (true, false));

        Self {
            bots,
            selected_bot_id: Some("assistant".into()),
            conversations,
            loading: false,
            error: None,
            composer: TextEdit::new(""),
            expanded_rows: HashSet::new(),
            picker_open: false,
            avatars,
            focus,
            menu_open: false,
            busy: false,
            subscribed_process: None,
            loaded: true,
            settings_in_flight: false,
        }
    }
}

/// Stamp demo rows `minutes_ago` before now, so the chat shows its runs and times.
fn demo_timed(mut rows: Vec<BotMessage>, minutes_ago: &[i64]) -> Vec<BotMessage> {
    let now = super::routines::now_secs();
    for (row, ago) in rows.iter_mut().zip(minutes_ago) {
        row.row.created_at = Some(super::routines::format_iso(now - ago * 60));
    }
    rows
}

fn demo_avatar(kind: BotAvatarKind, color: FaceColor) -> BotAvatar {
    BotAvatar {
        kind,
        look: ProfileLook {
            color,
            shape: FaceShape::Squircle,
            finish: FaceFinish::Soft,
            marking: FaceMarking::None,
            eyes: FaceEyes::Dots,
            mouth: FaceMouth::Smile,
            cheeks: false,
            hat: FaceHat::None,
            accent: color,
            idle: FaceIdle::Blink,
        },
        emoji: None,
        picture: None,
    }
}

fn demo_bot(
    id: &str,
    name: &str,
    host: Option<&str>,
    harness: &str,
    model: Option<&str>,
    remote: bool,
    scope_label: &str,
    cross_project: bool,
    accent: usize,
    activity: &str,
    process_id: Option<&str>,
    session_id: Option<&str>,
) -> BotItem {
    BotItem {
        id: id.into(),
        name: name.into(),
        host: host.map(str::to_owned),
        harness: harness.into(),
        model: model.map(str::to_owned),
        reasoning: None,
        assistant: is_assistant_id(id),
        enabled: true,
        pinned: matches!(id, "assistant" | "catwalk"),
        remote: remote || host.is_some(),
        scope_label: scope_label.into(),
        cross_project,
        accent,
        initial: name
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "B".into()),
        process_id: process_id.map(str::to_owned),
        session_id: session_id.map(str::to_owned),
        activity: activity.into(),
    }
}

fn demo_user(id: &str, text: &str) -> BotMessage {
    BotMessage::sent(ChatRow {
        id: id.into(),
        role: Role::User,
        kind: MessageKind::Text,
        text: text.into(),
        ..ChatRow::default()
    })
}

fn demo_assistant(id: &str, text: &str, streaming: bool) -> BotMessage {
    BotMessage::sent(ChatRow {
        id: id.into(),
        role: Role::Assistant,
        kind: MessageKind::Text,
        text: text.into(),
        streaming,
        ..ChatRow::default()
    })
}

fn demo_tool(
    id: &str,
    title: &str,
    target: &str,
    command: Option<&str>,
    output: &str,
) -> BotMessage {
    BotMessage::sent(ChatRow {
        id: id.into(),
        role: Role::Assistant,
        kind: MessageKind::Tool,
        title: Some(title.into()),
        text: output.into(),
        tool_name: Some(title.to_ascii_lowercase()),
        tool_target: Some(target.into()),
        tool_command: command.map(str::to_owned),
        ..ChatRow::default()
    })
}

fn demo_reasoning(id: &str, text: &str) -> BotMessage {
    BotMessage::sent(ChatRow {
        id: id.into(),
        role: Role::Assistant,
        kind: MessageKind::Reasoning,
        text: text.into(),
        ..ChatRow::default()
    })
}

fn demo_assistant_conversation() -> Vec<BotMessage> {
    vec![
        demo_user(
            "bot-a1",
            "Morning. Is the release checklist green? Summarise anything still open.",
        ),
        demo_reasoning(
            "bot-a2",
            "The checklist lives in docs, and open PRs answer the rest. Read both before answering.",
        ),
        demo_tool(
            "bot-a3",
            "Read",
            "docs/release-checklist.md",
            None,
            "# Release checklist\n\n- [x] Protocol serde parity\n- [x] WebGL2 terminal pass\n- [ ] Grouped bot chat\n- [ ] Changelog entry",
        ),
        demo_tool(
            "bot-a4",
            "Run",
            "gh pr list --state open",
            Some("gh pr list --state open"),
            "321  fix(ui): bot avatar rings      open\n322  feat(ui): timer suffix filter   open",
        ),
        demo_tool(
            "bot-a5",
            "Read",
            "CHANGELOG.md",
            None,
            "## Unreleased\n\n### Added\n- Bots & Assistant grouped chat (WIP)",
        ),
        demo_assistant(
            "bot-a6",
            "## Release status\n\nTwo items are still open:\n\n1. **Grouped bot chat** — PR #321 is green and waiting on a review.\n2. **Changelog entry** — drafted, not merged.\n\nEverything else on the checklist has landed.",
            false,
        ),
        demo_user("bot-a7", "Nice. Ping me when the last one lands."),
        demo_assistant(
            "bot-a8",
            "Watching PR #322 now — I'll report the moment it merges.",
            true,
        ),
        BotMessage {
            row: ChatRow {
                id: "bot-a9".into(),
                role: Role::User,
                kind: MessageKind::Text,
                text: "Also rebase the bots branch on main.".into(),
                ..ChatRow::default()
            },
            send: SendState::Failed,
            error: Some("Connection dropped before the message was accepted.".into()),
        },
    ]
}

fn demo_catwalk_conversation() -> Vec<BotMessage> {
    vec![
        demo_user(
            "bot-c1",
            "Review the grouped bot chat slice when it lands, then tell me what you'd change.",
        ),
        demo_tool(
            "bot-c2",
            "Read",
            "ui/crates/patterm-ui/src/views/bots.rs",
            None,
            "bot chat view: grouped turns, no avatars, retry row",
        ),
        demo_tool(
            "bot-c3",
            "Run",
            "cargo check --manifest-path ui/Cargo.toml",
            Some("mbx check --manifest-path ui/Cargo.toml --bin patterm-ui"),
            "Finished `dev` profile in 1.84s\n0 warnings",
        ),
        demo_assistant(
            "bot-c4",
            "## Review notes\n\n- Grouped turns read cleanly without avatars.\n- Retry sits under the failed bubble, not in the composer.\n- One nit: keep the tool-group disclosure muted until it is open.\n\nNothing blocking.",
            false,
        ),
    ]
}

fn demo_sentinel_conversation() -> Vec<BotMessage> {
    vec![
        demo_user(
            "bot-s1",
            "Check the deploy window on workstation and wake me if it moves.",
        ),
        demo_assistant(
            "bot-s2",
            "I need permission to read the workstation deploy log before I can confirm the window. Approve it and I'll continue.",
            false,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_has_assistant_and_two_bots() {
        let state = BotsState::demo();
        assert_eq!(state.bots.len(), 3);
        assert_eq!(state.bots[0].id, "assistant");
        assert!(state.bots[0].assistant);
        assert!(state.bots[0].cross_project);
        assert!(state.bots.iter().any(|bot| bot.remote));
    }

    #[test]
    fn selected_conversation_keeps_failed_send() {
        let state = BotsState::demo();
        let messages = state.messages();
        assert!(messages.iter().any(|m| m.send == SendState::Failed));
    }

    #[test]
    fn optimistic_send_is_reconciled_by_id() {
        let mut state = BotsState::demo();
        state.push_optimistic("assistant", "local-1", "hello".into());
        assert!(
            state
                .conversations
                .get("assistant")
                .expect("conversation")
                .iter()
                .any(|m| m.row.id == "local-1" && m.send == SendState::Pending)
        );

        state.mark_sent("local-1");
        assert!(
            state
                .conversations
                .get("assistant")
                .expect("conversation")
                .iter()
                .any(|m| m.row.id == "local-1" && m.send == SendState::Sent)
        );
    }

    #[test]
    fn remote_assistant_matches_unqualified_state() {
        assert!(bot_ids_match("workstation:assistant", "assistant"));
        assert!(!bot_ids_match("workstation:sentinel", "assistant"));
    }

    #[test]
    fn failed_send_is_marked_with_its_error() {
        let mut state = BotsState::demo();
        state.mark_failed("bot-a9", "timed out".into());
        let failed = state
            .messages()
            .iter()
            .find(|m| m.row.id == "bot-a9")
            .expect("failed row");
        assert_eq!(failed.send, SendState::Failed);
        assert_eq!(failed.error.as_deref(), Some("timed out"));
    }
}
