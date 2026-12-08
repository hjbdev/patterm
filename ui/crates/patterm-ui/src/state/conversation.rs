//! Conversation subscription, message sending (UUID v4), streaming events, and tool formatting.

use patterm_protocol::agents::{AgentConversation, ConversationEvents};
use patterm_protocol::conversation::{Change, DeliveryStatus, Message, MessageKind, Role, Tool};
use rune::TextEdit;
use serde_json::Value;

use super::types::{ChatRow, ConnState};
use super::{AppState, url_encode_component, uuid};
use crate::net::{NetClient, NetCommand};

impl AppState {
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
        let message_id = uuid::new_v4();

        if self.conn == ConnState::Live {
            if let (Some(net), Some(proc_id)) = (
                &self.net,
                self.active_agent_process_id().map(str::to_owned),
            ) {
                net.send(NetCommand::Rpc {
                    id: format!("agent_send:{message_id}"),
                    tool: "patterm:agent:send".into(),
                    arguments: serde_json::json!({
                        "process_id": proc_id,
                        "message_id": message_id,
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
            id: message_id,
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

    pub(crate) fn fetch_and_subscribe_agent(&mut self, net: NetClient, proc_id: &str) {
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

    pub(crate) fn apply_conversation(&mut self, conv: AgentConversation) {
        if self.active_agent_process_id() != Some(&conv.process_id) {
            return;
        }
        self.conversation_loading = false;
        self.conversation_error = None;
        self.conversation_status = format!("{:?}", conv.snapshot.status).to_lowercase();
        let streaming = matches!(conv.snapshot.status, DeliveryStatus::Working);
        let len = conv.snapshot.messages.len();
        self.messages = conv
            .snapshot
            .messages
            .into_iter()
            .enumerate()
            .map(|(i, m)| chat_row_from_message(m, streaming && i + 1 == len))
            .collect();
    }

    pub(crate) fn apply_conversation_events(&mut self, events: ConversationEvents) {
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
                    if !matches!(status, DeliveryStatus::Working) {
                        for m in &mut self.messages {
                            m.streaming = false;
                        }
                    }
                }
                _ => {}
            }
        }
    }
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
    let path = json_str(
        input,
        &["path", "Path", "file_path", "filePath", "target_file", "uri"],
    )
    .map(shorten_path);
    let query = json_str(input, &["pattern", "query", "Query", "Pattern"]).map(str::to_owned);

    let title = if lower.contains("run_command") || lower == "bash" || lower.contains("shell") {
        "Run".to_owned()
    } else if lower.contains("read_file") || lower == "read" || lower == "view_file" {
        "Read".to_owned()
    } else if lower.contains("edit_file")
        || lower == "edit"
        || lower.contains("write_file")
        || lower == "write"
    {
        "Edit".to_owned()
    } else if lower.contains("grep")
        || lower.contains("search")
        || lower == "glob"
        || lower.contains("find")
    {
        "Search".to_owned()
    } else if let (Some(srv), Some(t)) = (&tool.server, &tool.tool) {
        format!("{srv}.{t}")
    } else {
        tool.name.clone()
    };

    let target = cmd.clone().or(path).or(query);
    let output = json_str(
        result,
        &["output", "stdout", "stderr", "text", "error", "message"],
    )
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
