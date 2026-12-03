//! Text, reasoning, image and tool rows from session updates, and the user's
//! prompt once agy confirms it.

use serde_json::{Map, Value, json};

use super::{AcpProjection, Echo, diff};
use crate::acp::ToolEnd;
use crate::projection::{Change, Message, MessageKind, Role, Tool, now_iso};

// Tool inputs, outputs and text past this many bytes are cut, so one tool
// cannot flood the channel.
const TOOL_FIELD_BYTES: usize = 96 * 1024;
const TRUNCATED_TOOL: &str = "\n[Antigravity tool data truncated in Patterm]";

impl AcpProjection {
    pub(super) fn update(&mut self, update: &Value) {
        let field = |key: &str| update.get(key).and_then(Value::as_str);
        match field("sessionUpdate") {
            Some(kind @ ("agent_message_chunk" | "agent_thought_chunk" | "user_message_chunk")) => {
                let message_kind = if kind == "agent_thought_chunk" {
                    MessageKind::Reasoning
                } else {
                    MessageKind::Text
                };
                let role = if kind == "user_message_chunk" {
                    Role::User
                } else {
                    Role::Assistant
                };
                self.content_chunk(
                    update.get("content").unwrap_or(&Value::Null),
                    message_kind,
                    role,
                    field("messageId"),
                );
            }
            Some("tool_call" | "tool_call_update") => self.tool_update(update),
            _ => {}
        }
    }

    fn content_chunk(
        &mut self,
        content: &Value,
        kind: MessageKind,
        role: Role,
        native_id: Option<&str>,
    ) {
        let key =
            native_id.map(|id| serde_json::to_string(&json!([role, kind, id])).unwrap_or_default());
        match content.get("type").and_then(Value::as_str) {
            Some("text") => {
                let text = content
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let current = match &key {
                    Some(key) => self.native_blocks.get(key).cloned(),
                    None => self.block.clone(),
                };
                let current = current.filter(|id| {
                    self.transcript
                        .get(id)
                        .is_some_and(|row| row.kind == kind && row.role == role)
                });
                let id = match current {
                    Some(id) => id,
                    None => {
                        let id = uuid::Uuid::new_v4().to_string();
                        self.replace(Message::new(id.clone(), role, kind, ""), false);
                        if let Some(key) = &key {
                            self.remember_block(key.clone(), id.clone());
                        }
                        id
                    }
                };
                self.block = key.is_none().then(|| id.clone());
                self.transcript.append(&id, text);
            }
            Some("image") => {
                let Some(data) = content.get("data").and_then(Value::as_str) else {
                    return;
                };
                let stored = self
                    .images
                    .as_mut()
                    .and_then(|images| images.from_base64(data, None));
                let existing = key
                    .as_ref()
                    .and_then(|key| self.native_blocks.get(key))
                    .and_then(|id| self.transcript.get(id))
                    .cloned();
                let mut row = existing.unwrap_or_else(|| {
                    Message::new(uuid::Uuid::new_v4().to_string(), role, kind, "")
                });
                let mut attachment = Map::new();
                attachment.insert("type".into(), json!("image"));
                if let Some(mime) = content.get("mimeType") {
                    attachment.insert("mime".into(), mime.clone());
                }
                if let Some(stored) = stored {
                    attachment.insert("sha256".into(), json!(stored.sha256));
                }
                row.attachments.push(attachment);
                if let Some(key) = key {
                    self.remember_block(key, row.id.clone());
                }
                self.replace(row, false);
                self.block = None;
            }
            _ => {}
        }
    }

    // A tool row's input keeps the patch of its latest diff, its output is
    // the text of its content, and its state follows agy's status.
    fn tool_update(&mut self, update: &Value) {
        self.block = None;
        let Some(call_id) = update.get("toolCallId").and_then(Value::as_str) else {
            return;
        };
        let id = format!("tool:{call_id}");
        let previous = self.transcript.get(&id).cloned();
        let previous_tool = previous.as_ref().and_then(|row| row.tool.as_ref());
        let content = update.get("content").and_then(Value::as_array);
        // A diff part is shown through input.patch; its full file text stays out.
        let output = content
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(|part| match part.get("type").and_then(Value::as_str) {
                        Some("content") => part
                            .pointer("/content/text")
                            .and_then(Value::as_str)
                            .filter(|_| part.pointer("/content/type") == Some(&json!("text"))),
                        Some("diff") => part.get("path").and_then(Value::as_str),
                        _ => None,
                    })
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        let mut prior = previous_tool
            .and_then(|tool| tool.input.as_ref())
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let prior_patch = prior.shift_remove("patch");
        let raw_input = update.get("rawInput").filter(|value| !value.is_null());
        let empty = Map::new();
        let raw = raw_input.and_then(Value::as_object).unwrap_or(&empty);
        let patch = match content {
            Some(content) => diff::preview(content).map(Value::String),
            None => prior_patch,
        };
        let input_path = raw.get("Path").or_else(|| raw.get("path"));
        let mut input = match raw_input {
            None => prior,
            Some(value)
                if serde_json::to_string(value).map_or(0, |text| text.len()) > TOOL_FIELD_BYTES =>
            {
                let mut preview = Map::new();
                preview.insert("truncated".into(), json!(true));
                for (key, value) in [
                    ("path", input_path),
                    ("ServerName", raw.get("ServerName")),
                    ("ToolName", raw.get("ToolName")),
                ] {
                    if let Some(text) = value.and_then(Value::as_str) {
                        preview.insert(key.into(), json!(tool_preview(text)));
                    }
                }
                preview
            }
            Some(value) => value.as_object().cloned().unwrap_or_default(),
        };
        if let Some(path) = raw.get("Path").and_then(Value::as_str) {
            input.insert("path".into(), json!(tool_preview(path)));
        }
        if let Some(patch) = patch {
            input.insert("patch".into(), patch);
        }
        let mut state = previous_tool
            .and_then(|tool| tool.state.as_ref())
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let status = update
            .get("status")
            .cloned()
            .or_else(|| state.get("status").cloned())
            .unwrap_or_else(|| json!("pending"));
        state.insert("status".into(), status.clone());
        if let Some(raw_output) = update.get("rawOutput") {
            state.insert("output".into(), tool_output(raw_output));
        }
        let terminal = matches!(status.as_str(), Some("completed" | "failed"));
        let replaces_content = content.is_some();
        let previous_text = previous
            .as_ref()
            .map(|row| row.text.as_str())
            .unwrap_or_default();
        let raw_text = match update.get("rawOutput") {
            Some(raw_output)
                if output.is_empty() && (replaces_content || previous_text.is_empty()) =>
            {
                crate::acp::updates::raw_output_text(raw_output)
            }
            _ => String::new(),
        };
        let text = if replaces_content {
            if !output.is_empty() {
                tool_preview(&output)
            } else if !raw_text.is_empty() {
                tool_preview(&raw_text)
            } else {
                String::new()
            }
        } else if !previous_text.is_empty() {
            previous_text.to_owned()
        } else if !raw_text.is_empty() {
            tool_preview(&raw_text)
        } else {
            String::new()
        };
        let name = update
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| previous_tool.map(|tool| tool.name.clone()))
            .or_else(|| {
                update
                    .get("kind")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "Tool".into());
        let mcp = self.mcp_parts(&name);
        let mut row = Message::new(id, Role::Assistant, MessageKind::Tool, text);
        row.created_at = previous.as_ref().and_then(|row| row.created_at.clone());
        row.completed_at = if terminal {
            previous.as_ref().and_then(|row| row.completed_at.clone())
        } else {
            None
        };
        row.tool = Some(Tool {
            input: Some(Value::Object(input)),
            state: Some(Value::Object(state)),
            server: mcp.as_ref().map(|(server, _)| server.clone()),
            tool: mcp.map(|(_, tool)| tool),
            ..Tool::new(name)
        });
        // A row that is no longer terminal loses its completion time.
        if !terminal
            && previous
                .as_ref()
                .is_some_and(|row| row.completed_at.is_some())
        {
            self.transcript
                .patch(&row.id, false, |existing| existing.completed_at = None);
        }
        self.replace(row, terminal);
    }

    /// The server and tool of agy's `mcp_<server>_<tool>` names, by the
    /// longest configured server name that matches.
    fn mcp_parts(&self, name: &str) -> Option<(String, String)> {
        let lower = name.to_lowercase();
        let normalized = lower.replace('-', "_");
        let mut best: Option<(String, String, usize)> = None;
        for server in self.mcp_servers.iter().filter(|server| !server.is_empty()) {
            let expected = server.to_lowercase();
            for (prefix, target) in [
                (format!("mcp_{expected}_"), &lower),
                (format!("mcp_{}_", expected.replace('-', "_")), &normalized),
            ] {
                if target.starts_with(&prefix)
                    && name.len() > prefix.len()
                    && best
                        .as_ref()
                        .is_none_or(|(_, _, length)| prefix.len() > *length)
                {
                    best = Some((
                        server.clone(),
                        name.get(prefix.len()..).unwrap_or_default().to_owned(),
                        prefix.len(),
                    ));
                }
            }
        }
        best.map(|(server, tool, _)| (server, tool))
    }

    // The prompt's row, once agy confirms it. A reply that streamed before
    // the receipt stays after the prompt it answers.
    pub(super) fn admit(&mut self, client_message_id: &str, text: &str) {
        let echo = self
            .echoes
            .remove(client_message_id)
            .unwrap_or_else(|| Echo {
                client_message_id: client_message_id.to_owned(),
                attachments: Vec::new(),
                created_at: now_iso(),
                anchor: None,
            });
        let mut row = Message::new(
            echo.client_message_id.clone(),
            Role::User,
            MessageKind::Text,
            text,
        );
        row.client_message_id = Some(echo.client_message_id.clone());
        row.attachments = echo.attachments;
        row.created_at = Some(echo.created_at);
        if self.transcript.get(&row.id).is_some() {
            self.transcript.upsert(row, true, false);
            return;
        }
        let rows = self.transcript.messages();
        let insert_at = echo
            .anchor
            .as_ref()
            .and_then(|anchor| rows.iter().position(|row| row.id == *anchor))
            .map_or(0, |index| index + 1);
        let later_main = rows[insert_at.min(rows.len())..]
            .iter()
            .any(|row| row.parent_id.is_none());
        if !later_main {
            self.replace(row, false);
            return;
        }
        // The transcript only appends, so the rows after the anchor come
        // out and go back after the prompt. Subscribers refresh.
        let id = row.id.clone();
        let later: Vec<Message> = rows[insert_at..].to_vec();
        for moved in &later {
            self.transcript.remove(&moved.id);
        }
        let before =
            self.main_rows().count() + later.iter().filter(|row| row.parent_id.is_none()).count();
        self.transcript.upsert(row, false, false);
        for moved in later {
            let complete = moved.completed_at.is_some();
            self.transcript.upsert(moved, false, complete);
        }
        self.transcript.trim(Some(&id));
        self.dropped += (before + 1).saturating_sub(self.main_rows().count());
        self.floor = Some(id);
        self.transcript.publish(Change::Pending);
    }

    pub(super) fn tools_ended(&mut self, tool_call_ids: &[String], reason: &ToolEnd) {
        let reason = match reason {
            ToolEnd::ResponseStopped => "Response stopped",
            ToolEnd::EndedBeforeStart => "Antigravity ended the turn before this tool started",
            ToolEnd::Stopped => "Stopped",
            ToolEnd::Failed(message) => message,
        };
        for call_id in tool_call_ids {
            let id = format!("tool:{call_id}");
            self.transcript.patch(&id, true, |row| {
                row.completed_at = Some(now_iso());
                if let Some(state) = row
                    .tool
                    .as_mut()
                    .and_then(|tool| tool.state.as_mut())
                    .and_then(Value::as_object_mut)
                {
                    state.insert("status".into(), json!("failed"));
                    state.insert("error".into(), json!(reason));
                }
            });
        }
    }
}

/// Text past the field limit is cut, leaving room for JSON escaping.
fn tool_preview(value: &str) -> String {
    if serde_json::to_string(value).map_or(0, |text| text.len()) <= TOOL_FIELD_BYTES {
        return value.to_owned();
    }
    // JavaScript cut by UTF-16 units; a lone high surrogate at the end is
    // dropped, as cutting by characters never leaves one.
    let end = (TOOL_FIELD_BYTES - TRUNCATED_TOOL.len() - 2) / 6;
    let mut units = 0;
    let mut cut = value.len();
    for (index, character) in value.char_indices() {
        units += character.len_utf16();
        if units > end {
            cut = index;
            break;
        }
    }
    format!("{}{TRUNCATED_TOOL}", &value[..cut])
}

fn tool_output(value: &Value) -> Value {
    let Ok(json) = serde_json::to_string(value) else {
        return value.clone();
    };
    if json.len() <= TOOL_FIELD_BYTES {
        return value.clone();
    }
    let text = value
        .as_str()
        .or_else(|| value.get("output").and_then(Value::as_str))
        .map_or(json.clone(), str::to_owned);
    json!({ "output": tool_preview(&format!("{text}{TRUNCATED_TOOL}")) })
}
