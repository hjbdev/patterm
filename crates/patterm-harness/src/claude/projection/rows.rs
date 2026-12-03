//! Assistant text, reasoning and tool rows, from final frames and the partial
//! stream, and the tool results that settle them.
//!
//! Final assistant frames repeat the streamed blocks one at a time (or as one
//! cumulative array without streaming). Rows are keyed by the native message
//! id and the block's stream index, or by the native tool id, so the final
//! frame replaces a streamed row instead of adding a duplicate.

use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{ClaudeProjection, Stream, TEXT_LIMIT, bound_text};
use crate::claude::{
    AssistantMessage, Block, ContentBlock, Delta, DeltaKind, MessageContent, StreamEvent,
    StreamEventKind, UserFrame,
};
use crate::projection::{ImageRef, Message, MessageKind, Role, Tool, now_iso};

impl ClaudeProjection {
    pub(super) fn assistant(&mut self, message: &AssistantMessage, parent: Option<&str>) {
        let message_id = message
            .id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let cumulative = message.content.len() > 1;
        for (position, block) in message.content.iter().enumerate() {
            let ContentBlock::Known(block) = block else {
                continue;
            };
            let (kind, text) = match block {
                Block::Text { text } => (MessageKind::Text, text.clone()),
                Block::Thinking { thinking } => (MessageKind::Reasoning, thinking.clone()),
                Block::RedactedThinking {} => (MessageKind::Reasoning, String::new()),
                Block::ToolUse { id, name, input } => {
                    if !cumulative {
                        self.take_block_index(&message_id, parent);
                    }
                    self.tool_use(id, name, input, parent);
                    continue;
                }
                Block::ToolResult { .. } | Block::Image { .. } => continue,
            };
            let index = if cumulative {
                u32::try_from(position).unwrap_or(u32::MAX)
            } else {
                self.take_block_index(&message_id, parent)
            };
            let mut row =
                Message::new(format!("{message_id}_{index}"), Role::Assistant, kind, text);
            row.parent_id = parent.map(str::to_owned);
            self.transcript.upsert(row, true, true);
        }
    }

    // A settled tool keeps its state and result; anything else runs.
    fn tool_use(&mut self, id: &str, name: &str, input: &Value, parent: Option<&str>) {
        let existing = self.transcript.get(id);
        let previous = existing.and_then(|row| row.tool.as_ref());
        let state = previous
            .and_then(|tool| tool.state.clone())
            .filter(|state| {
                matches!(
                    state.get("status").and_then(Value::as_str),
                    Some("completed" | "error")
                )
            })
            .unwrap_or_else(running);
        let mut row = Message::new(
            id,
            Role::Assistant,
            MessageKind::Tool,
            existing.map(|row| row.text.clone()).unwrap_or_default(),
        );
        row.title = Some(name.to_owned());
        row.tool = Some(Tool {
            input: Some(Value::Object(
                input.as_object().cloned().unwrap_or_default(),
            )),
            state: Some(state),
            result: previous.and_then(|tool| tool.result.clone()),
            ..Tool::new(name)
        });
        row.parent_id = parent.map(str::to_owned);
        self.transcript.upsert(row, true, false);
    }

    // Prefers the stream index of the block that just stopped, else the
    // next free index for the message, so a frame without stream events
    // still gets a stable identity that never collides.
    fn take_block_index(&mut self, message_id: &str, parent: Option<&str>) -> u32 {
        let streamed = self
            .streams
            .get_mut(parent.unwrap_or_default())
            .filter(|stream| stream.message_id == message_id)
            .and_then(|stream| stream.stopped.pop_front());
        self.block_indices.take(message_id, streamed)
    }

    // Text and reasoning append to their rows, and tool input accumulates as
    // partial JSON, so the partial state reads before anything completes.
    pub(super) fn stream_event(&mut self, event: &StreamEvent, parent: Option<&str>) {
        let StreamEvent::Known(event) = event else {
            return;
        };
        let key = parent.unwrap_or_default().to_owned();
        let (index, change) = match event {
            StreamEventKind::MessageStart { message } => {
                let message_id = message
                    .id
                    .clone()
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                self.streams.insert(
                    key,
                    Stream {
                        message_id,
                        ..Stream::default()
                    },
                );
                return;
            }
            StreamEventKind::MessageStop {} => {
                self.streams.remove(&key);
                return;
            }
            StreamEventKind::ContentBlockStart {
                index,
                content_block,
            } => {
                self.block_start(&key, *index, content_block, parent);
                return;
            }
            StreamEventKind::ContentBlockDelta { index, delta } => (*index, Some(delta)),
            StreamEventKind::ContentBlockStop { index } => (*index, None),
        };
        let Some(stream) = self.streams.get_mut(&key) else {
            return;
        };
        let Some(id) = stream.blocks.get(&index).cloned() else {
            return;
        };
        let Some(delta) = change else {
            if !stream.stopped.contains(&index) {
                stream.stopped.push_back(index);
            }
            // Text and reasoning finish here; a tool finishes with its result.
            let open = self
                .transcript
                .get(&id)
                .map(|row| row.kind != MessageKind::Tool && row.completed_at.is_none());
            match open {
                Some(true) => self
                    .transcript
                    .patch(&id, true, |row| row.completed_at = Some(now_iso())),
                Some(false) => self.transcript.patch(&id, true, |_| {}),
                None => {}
            }
            return;
        };
        match delta {
            Delta::Known(DeltaKind::TextDelta { text }) => self.transcript.append(&id, text),
            Delta::Known(DeltaKind::ThinkingDelta { thinking }) => {
                self.transcript.append(&id, thinking)
            }
            Delta::Known(DeltaKind::InputJsonDelta { partial_json }) => {
                let partial = stream.tool_input.entry(index).or_default();
                partial.push_str(partial_json);
                let input = Value::String(partial.clone());
                self.transcript.patch(&id, true, |row| {
                    if let Some(tool) = &mut row.tool {
                        tool.input = Some(input);
                        tool.state = Some(running());
                    }
                });
            }
            Delta::Other(_) => {}
        }
    }

    fn block_start(&mut self, key: &str, index: u32, block: &ContentBlock, parent: Option<&str>) {
        let Some(stream) = self.streams.get_mut(key) else {
            return;
        };
        let ContentBlock::Known(block) = block else {
            return;
        };
        let id = format!("{}_{index}", stream.message_id);
        let (id, mut row) = match block {
            Block::Text { text } => (
                id.clone(),
                Message::new(id, Role::Assistant, MessageKind::Text, text.clone()),
            ),
            Block::Thinking { thinking } => (
                id.clone(),
                Message::new(
                    id,
                    Role::Assistant,
                    MessageKind::Reasoning,
                    thinking.clone(),
                ),
            ),
            Block::RedactedThinking {} => (
                id.clone(),
                Message::new(id, Role::Assistant, MessageKind::Reasoning, ""),
            ),
            Block::ToolUse { id, name, .. } => {
                stream.tool_input.insert(index, String::new());
                let mut row = Message::new(id.clone(), Role::Assistant, MessageKind::Tool, "");
                row.title = Some(name.clone());
                row.tool = Some(Tool {
                    input: Some(Value::String(String::new())),
                    state: Some(running()),
                    ..Tool::new(name.clone())
                });
                (id.clone(), row)
            }
            Block::ToolResult { .. } | Block::Image { .. } => return,
        };
        stream.blocks.insert(index, id);
        row.parent_id = parent.map(str::to_owned);
        self.transcript.upsert(row, true, false);
    }

    // Results pair with their tool row by the native id. The structured
    // `tool_use_result` wins when present; content blocks are the fallback.
    // A result frame adds no user row.
    pub(super) fn tool_results(&mut self, user: &UserFrame) {
        let Some(MessageContent::Blocks(content)) =
            user.message.as_ref().map(|message| &message.content)
        else {
            return;
        };
        let results: Vec<_> = content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Known(Block::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                }) => Some((tool_use_id, content, *is_error == Some(true))),
                _ => None,
            })
            .collect();
        // A frame carries one result and its structured twin; pair the twin
        // only when there is exactly one.
        let structured = if results.len() == 1 {
            user.tool_use_result.as_ref()
        } else {
            None
        };
        for (tool_use_id, content, failed) in results {
            if self.transcript.get(tool_use_id).is_none() {
                continue;
            }
            // An image result keeps a stored reference; its base64 never
            // becomes output text or the structured result.
            let images = self.result_images(content, structured);
            let image_result = structured
                .and_then(|value| value.get("type"))
                .and_then(Value::as_str)
                == Some("image");
            let output = if image_result {
                String::new()
            } else {
                let text = structured.map(result_text).filter(|text| !text.is_empty());
                bound_text(&text.unwrap_or_else(|| result_text(content)))
            };
            let result = if image_result {
                None
            } else {
                structured.map(without_image_data).and_then(bound_result)
            };
            let (text, result) = without_original_file(output, result);
            let state = if failed {
                json!({ "status": "error", "error": { "message": if text.is_empty() { "Tool failed" } else { &text } } })
            } else {
                json!({ "status": "completed" })
            };
            self.transcript.patch(tool_use_id, true, |row| {
                row.completed_at.get_or_insert_with(now_iso);
                row.text = text;
                if let Some(tool) = &mut row.tool {
                    if result.is_some() {
                        tool.result = result;
                    }
                    if !images.is_empty() {
                        tool.images = images;
                    }
                    tool.state = Some(state);
                }
            });
            self.workflows.tool_result(
                tool_use_id,
                structured,
                self.transcript
                    .get(tool_use_id)
                    .map(|row| row.text.as_str())
                    .unwrap_or_default(),
            );
        }
        self.transcript.trim(None);
    }

    fn result_images(&mut self, content: &Value, structured: Option<&Value>) -> Vec<ImageRef> {
        let (Some(images), Some(content)) = (&mut self.images, content.as_array()) else {
            return Vec::new();
        };
        let dimensions = structured.and_then(|value| value.pointer("/file/dimensions"));
        let size = |display: &str, original: &str| {
            dimensions
                .and_then(|dimensions| dimensions.get(display).or_else(|| dimensions.get(original)))
                .and_then(Value::as_f64)
                .filter(|size| *size > 0.0)
        };
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "positive pixel sizes"
        )]
        let size = size("displayWidth", "originalWidth")
            .zip(size("displayHeight", "originalHeight"))
            .map(|(width, height)| (width as u32, height as u32));
        content
            .iter()
            .take(20)
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("image"))
            .filter_map(|block| block.get("source"))
            .filter(|source| source.get("type").and_then(Value::as_str) == Some("base64"))
            .filter_map(|source| images.from_base64(source.get("data")?.as_str()?, None))
            .map(|image| match size {
                Some((width, height)) => ImageRef {
                    width: Some(width),
                    height: Some(height),
                    ..image
                },
                None => image,
            })
            .collect()
    }

    // A subagent's opening prompt arrives as a user frame under its Task
    // tool, and shows nested there. Internal frames, such as image
    // coordinate hints, are never shown as prompts.
    pub(super) fn subagent_prompt(&mut self, user: &UserFrame) {
        let Some(parent) = super::parent(user.parent_tool_use_id.as_deref()) else {
            return;
        };
        if user.is_meta {
            return;
        }
        let text = match user.message.as_ref().map(|message| &message.content) {
            Some(MessageContent::Text(text)) => text.clone(),
            Some(MessageContent::Blocks(blocks)) => blocks
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Known(Block::Text { text }) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
            None => String::new(),
        };
        if text.trim().is_empty() {
            return;
        }
        let id = format!(
            "subagent_{}",
            user.uuid
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string())
        );
        let mut row = Message::new(id, Role::User, MessageKind::Text, text);
        row.parent_id = Some(parent.to_owned());
        self.transcript.upsert(row, true, true);
    }

    pub(super) fn settle_running_tools(&mut self, reason: &str, keep_subagents: bool) {
        let running: Vec<String> = self
            .transcript
            .messages()
            .iter()
            .filter(|row| {
                row.kind == MessageKind::Tool
                    && !(keep_subagents && row.parent_id.is_some())
                    && row
                        .tool
                        .as_ref()
                        .and_then(|tool| tool.state.as_ref())
                        .and_then(|state| state.get("status"))
                        .and_then(Value::as_str)
                        == Some("running")
            })
            .map(|row| row.id.clone())
            .collect();
        for id in running {
            self.transcript.patch(&id, true, |row| {
                row.completed_at.get_or_insert_with(now_iso);
                if let Some(tool) = &mut row.tool {
                    tool.state = Some(json!({ "status": "error", "error": { "message": reason } }));
                }
            });
        }
    }
}

fn running() -> Value {
    json!({ "status": "running" })
}

/// What a tool returned, as text: a string, the text of content blocks, a
/// shell's streams, or else the value as indented JSON.
pub(super) fn result_text(value: &Value) -> String {
    let field = |row: &Map<String, Value>, key: &str| {
        row.get(key).and_then(Value::as_str).map(str::to_owned)
    };
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_object)
            .filter_map(|block| field(block, "text").or_else(|| field(block, "content")))
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(row) => field(row, "text")
            .or_else(|| field(row, "content"))
            .unwrap_or_else(|| {
                if row.get("stdout").is_some_and(Value::is_string)
                    || row.get("stderr").is_some_and(Value::is_string)
                {
                    [field(row, "stdout"), field(row, "stderr")]
                        .into_iter()
                        .flatten()
                        .filter(|text| !text.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n")
                } else {
                    pretty(value)
                }
            }),
        _ => pretty(value),
    }
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

// MCP results can embed image blocks whose base64 must not stay in the shown
// result.
fn without_image_data(value: &Value) -> Value {
    fn strip(value: &Value, depth: usize) -> Value {
        if depth > 8 {
            return value.clone();
        }
        match value {
            Value::Array(items) => {
                Value::Array(items.iter().map(|item| strip(item, depth + 1)).collect())
            }
            Value::Object(row) => match row.get("type").and_then(Value::as_str) {
                Some(kind @ ("image" | "base64")) => json!({ "type": kind }),
                _ => Value::Object(
                    row.iter()
                        .filter(|(key, _)| *key != "base64")
                        .map(|(key, item)| (key.clone(), strip(item, depth + 1)))
                        .collect(),
                ),
            },
            _ => value.clone(),
        }
    }
    strip(value, 0)
}

// Structured results, such as an Edit's patch, are kept for real tool and
// diff views, bounded so one result cannot flood the channel.
fn bound_result(value: Value) -> Option<Value> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(Value::String(bound_text(&text))),
        value => {
            let serialised = serde_json::to_string(&value).ok()?;
            if serialised.encode_utf16().count() <= TEXT_LIMIT {
                return Some(value);
            }
            let text: String = result_text(&value).chars().take(TEXT_LIMIT).collect();
            Some(json!({ "truncated": true, "text": text }))
        }
    }
}

// An Edit's result carries the whole file before the edit, which the
// transcript never shows. Leaving it in grew snapshots past what the
// browser connection accepts.
fn without_original_file(text: String, result: Option<Value>) -> (String, Option<Value>) {
    let Some(Value::Object(mut row)) = result else {
        return (text, result);
    };
    if !row.get("originalFile").is_some_and(Value::is_string) {
        return (text, Some(Value::Object(row)));
    }
    let dumped = pretty(&Value::Object(row.clone()));
    row.shift_remove("originalFile");
    let result = Value::Object(row);
    let text = if text == dumped {
        pretty(&result)
    } else {
        text
    };
    (text, Some(result))
}
