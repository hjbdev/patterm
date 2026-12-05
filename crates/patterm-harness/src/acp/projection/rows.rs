//! Text, reasoning, image and tool rows from session updates, and the user's
//! prompt once agy confirms it.

use agent_client_protocol_schema::v1::{
    ContentBlock, SessionUpdate, ToolCallContent, ToolCallStatus, ToolKind,
};
use serde_json::{Map, Value, json};

use super::{AcpProjection, Echo, diff};
use crate::acp::{ToolEnd, tool_kind_str, tool_status_str};
use crate::projection::{Change, Message, MessageKind, Role, Tool, now_iso};

// Tool inputs, outputs and text past this many bytes are cut, so one tool
// cannot flood the channel.
const TOOL_FIELD_BYTES: usize = 96 * 1024;
const TRUNCATED_TOOL: &str = "\n[Antigravity tool data truncated in Patterm]";

struct ToolPatch<'a> {
    kind: Option<ToolKind>,
    status: Option<ToolCallStatus>,
    name: Option<&'a str>,
    content: Option<&'a [ToolCallContent]>,
    raw_input: Option<&'a Value>,
    raw_output: Option<&'a Value>,
}

impl AcpProjection {
    pub(super) fn update(&mut self, update: &SessionUpdate) {
        match update {
            SessionUpdate::AgentMessageChunk(chunk) => self.content_chunk(
                &chunk.content,
                MessageKind::Text,
                Role::Assistant,
                chunk.message_id.as_ref().map(|id| id.0.as_ref()),
            ),
            SessionUpdate::AgentThoughtChunk(chunk) => self.content_chunk(
                &chunk.content,
                MessageKind::Reasoning,
                Role::Assistant,
                chunk.message_id.as_ref().map(|id| id.0.as_ref()),
            ),
            SessionUpdate::UserMessageChunk(chunk) => self.content_chunk(
                &chunk.content,
                MessageKind::Text,
                Role::User,
                chunk.message_id.as_ref().map(|id| id.0.as_ref()),
            ),
            SessionUpdate::ToolCall(call) => self.tool_update(
                call.tool_call_id.0.as_ref(),
                ToolPatch {
                    kind: (call.kind != ToolKind::default()).then_some(call.kind),
                    status: (call.status != ToolCallStatus::default()).then_some(call.status),
                    name: call.name.as_deref(),
                    content: (!call.content.is_empty()).then_some(call.content.as_slice()),
                    raw_input: call.raw_input.as_ref(),
                    raw_output: call.raw_output.as_ref(),
                },
            ),
            SessionUpdate::ToolCallUpdate(update) => self.tool_update(
                update.tool_call_id.0.as_ref(),
                ToolPatch {
                    kind: update.fields.kind,
                    status: update.fields.status,
                    name: update.fields.name.as_deref(),
                    content: update.fields.content.as_deref(),
                    raw_input: update.fields.raw_input.as_ref(),
                    raw_output: update.fields.raw_output.as_ref(),
                },
            ),
            _ => {}
        }
    }

    fn content_chunk(
        &mut self,
        content: &ContentBlock,
        kind: MessageKind,
        role: Role,
        native_id: Option<&str>,
    ) {
        let key = native_id.map(|id| (role, kind, id.to_owned()));
        match content {
            ContentBlock::Text(text) => {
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
                self.transcript.append(&id, &text.text);
            }
            ContentBlock::Image(image) => {
                let stored = self
                    .images
                    .as_mut()
                    .and_then(|images| images.from_base64(&image.data, None));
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
                attachment.insert("mime".into(), json!(image.mime_type));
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
    fn tool_update(&mut self, call_id: &str, patch: ToolPatch<'_>) {
        self.block = None;
        let id = format!("tool:{call_id}");
        let previous = self.transcript.get(&id).cloned();
        let previous_tool = previous.as_ref().and_then(|row| row.tool.as_ref());
        // A diff part is shown through input.patch; its full file text stays out.
        let output = patch
            .content
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(|part| match part {
                        ToolCallContent::Content(part) => match &part.content {
                            ContentBlock::Text(text) => Some(text.text.as_str()),
                            _ => None,
                        },
                        ToolCallContent::Diff(diff) => diff.path.to_str(),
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
        let raw_input = patch.raw_input.filter(|value| !value.is_null());
        let empty = Map::new();
        let raw = raw_input.and_then(Value::as_object).unwrap_or(&empty);
        let diff_patch = match patch.content {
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
        if let Some(patch) = diff_patch {
            input.insert("patch".into(), patch);
        }
        let mut state = previous_tool
            .and_then(|tool| tool.state.as_ref())
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let status_str = patch
            .status
            .map(tool_status_str)
            .or_else(|| state.get("status").and_then(Value::as_str))
            .unwrap_or("pending")
            .to_owned();
        state.insert("status".into(), Value::String(status_str.clone()));
        if let Some(raw_output) = patch.raw_output {
            state.insert("output".into(), tool_output(raw_output));
        }
        let terminal = matches!(status_str.as_str(), "completed" | "failed");
        let replaces_content = patch.content.is_some();
        let previous_text = previous
            .as_ref()
            .map(|row| row.text.as_str())
            .unwrap_or_default();
        let raw_text = match patch.raw_output {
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
        let name = patch
            .name
            .map(str::to_owned)
            .or_else(|| previous_tool.map(|tool| tool.name.clone()))
            .or_else(|| patch.kind.map(|kind| tool_kind_str(kind).to_owned()))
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
        let later_main = rows[insert_at..].iter().any(|row| row.parent_id.is_none());
        if !later_main {
            self.replace(row, false);
            return;
        }
        // A reply that streamed before the receipt stays after the prompt it
        // answers. Subscribers refresh to see the row placed before it.
        let id = row.id.clone();
        let before = self.main_rows().count();
        self.transcript.insert_after(echo.anchor.as_deref(), row);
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
