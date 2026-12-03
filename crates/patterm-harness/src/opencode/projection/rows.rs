//! OpenCode's native message rows as transcript rows, as
//! `OpenCodeProjection.ts` projects them.
//!
//! An assistant message holds parts; each text, reasoning or tool part is
//! its own row, `<message>-<part index>`, the id live events use too.

use std::collections::HashMap;

use serde_json::{Map, Value};

use super::parts::LivePart;
use crate::projection::{
    ImageRef, ImageStore, Message, MessageKind, NoticeLevel, Role, Tool, iso_millis,
};

/// Native rows, oldest first, as transcript rows.
pub(super) fn project(rows: &[Value]) -> Vec<Message> {
    let mut result = Vec::new();
    for (row_index, row) in rows.iter().enumerate() {
        let id = string(&row["id"]).map_or_else(|| format!("message-{row_index}"), str::to_owned);
        if let Some(message) = projected(row) {
            result.push(message);
            continue;
        }
        let kind = row["type"].as_str().unwrap_or_default();
        if kind == "system" {
            if row["level"] == "error" || row["is_error"] == true {
                result.push(Message::new(
                    id,
                    Role::Assistant,
                    MessageKind::Text,
                    js_string(&row["text"]),
                ));
            }
            continue;
        }
        if matches!(
            kind,
            "synthetic" | "agent-switched" | "model-switched" | "idle"
        ) {
            continue;
        }
        let parent = string(&row["parentId"]).map(str::to_owned);
        let time = &row["time"];
        let nested = |mut message: Message, (created, completed): Times| {
            message.parent_id.clone_from(&parent);
            message.created_at = created;
            message.completed_at = completed;
            message
        };
        if kind == "assistant"
            && let Some(content) = row["content"].as_array()
        {
            for (index, part) in content.iter().enumerate() {
                let part_time = &part["time"];
                let last = index + 1 == content.len();
                let times = times(
                    first(&[&part_time["created"], &part_time["start"], &time["created"]]),
                    first(&[
                        &part_time["completed"],
                        &part_time["end"],
                        if last {
                            &time["completed"]
                        } else {
                            &Value::Null
                        },
                    ]),
                );
                let part_id = format!("{id}-{index}");
                let message = match (part["type"].as_str(), part["text"].as_str()) {
                    (Some("text"), Some(text)) => {
                        Message::new(part_id, Role::Assistant, MessageKind::Text, text)
                    }
                    (Some("reasoning"), Some(text)) => {
                        Message::new(part_id, Role::Assistant, MessageKind::Reasoning, text)
                    }
                    (Some("tool"), _) => tool_part(part_id, part),
                    _ => continue,
                };
                result.push(nested(message, times));
            }
            let meta = times(
                first(&[&time["completed"], &time["created"]]),
                &time["completed"],
            );
            result.extend(
                notices(row, &id)
                    .into_iter()
                    .map(|notice| nested(notice, meta.clone())),
            );
            continue;
        }
        if kind == "compaction" {
            let failed = row["status"] == "failed";
            let text = if row["status"] == "running" {
                "Compacting the conversation…".to_owned()
            } else if failed {
                let reason = string(&row["error"]["message"]).unwrap_or("unknown error");
                format!("Compaction failed: {reason}")
            } else {
                "Conversation compacted".to_owned()
            };
            let level = if failed {
                NoticeLevel::Error
            } else {
                NoticeLevel::Info
            };
            result.push(nested(
                Message::notice(id, level, text),
                times(&time["created"], &time["completed"]),
            ));
            continue;
        }
        if kind == "user"
            && let Some(content) = row["content"].as_array()
        {
            let text: Vec<&str> = content
                .iter()
                .filter_map(|part| part["text"].as_str())
                .collect();
            let message = Message {
                client_message_id: client_message_id(&id),
                attachments: attachments(row),
                ..Message::new(id, Role::User, MessageKind::Text, text.join("\n"))
            };
            result.push(nested(message, times(&time["created"], &time["completed"])));
            continue;
        }
        if kind == "shell" || row["command"].is_string() || row["output"].is_string() {
            let name = string(&row["name"])
                .or_else(|| string(&row["command"]))
                .unwrap_or("Shell");
            let output = row["output"].as_str().unwrap_or_default();
            let mut state = Map::new();
            state.insert(
                "status".into(),
                string(&row["status"]).unwrap_or("completed").into(),
            );
            state.insert("output".into(), output.into());
            let input = match row.get("command") {
                Some(command) => Some(Value::Object(Map::from_iter([(
                    "command".to_owned(),
                    command.clone(),
                )]))),
                None => row.get("input").cloned(),
            };
            let message = Message {
                title: Some(name.to_owned()),
                tool: Some(Tool {
                    input,
                    state: Some(Value::Object(state)),
                    ..Tool::new(name)
                }),
                ..Message::new(id, Role::Assistant, MessageKind::Tool, output)
            };
            result.push(nested(message, times(&time["created"], &time["completed"])));
            continue;
        }
        if let Some(text) = row["text"].as_str() {
            let user = kind == "user";
            let message = Message {
                client_message_id: if user { client_message_id(&id) } else { None },
                attachments: attachments(row),
                ..Message::new(
                    id,
                    if user { Role::User } else { Role::Assistant },
                    MessageKind::Text,
                    text,
                )
            };
            result.push(nested(message, times(&time["created"], &time["completed"])));
        }
    }
    result
}

/// Fills open text and reasoning parts of unfinished assistant messages
/// with the streamed text: OpenCode stores a part's text only when it ends.
/// Stored text is authoritative, so a part the read already completed, or
/// holds at least as much text for, is left alone.
pub(super) fn with_live_parts(
    rows: Vec<Value>,
    live: &HashMap<String, Vec<LivePart>>,
) -> Vec<Value> {
    if live.is_empty() {
        return rows;
    }
    rows.into_iter()
        .map(|mut message| {
            let Some(parts) = message["id"].as_str().and_then(|id| live.get(id)) else {
                return message;
            };
            if message["type"] != "assistant" || message["time"].get("completed").is_some() {
                return message;
            }
            let mut content = message["content"].as_array().cloned().unwrap_or_default();
            let mut changed = false;
            let mut parts: Vec<&LivePart> = parts.iter().collect();
            parts.sort_by_key(|part| part.index);
            for part in parts {
                if let Some(block) = content.get_mut(part.index) {
                    let stored = block["text"].as_str().unwrap_or_default();
                    if block["type"] != part.kind
                        || block["time"].get("completed").is_some()
                        || stored.len() >= part.text.len()
                    {
                        continue;
                    }
                    block["text"] = part.text.clone().into();
                } else if part.index == content.len() {
                    // The read has not stored the part yet.
                    content.push(Value::Object(Map::from_iter([
                        ("type".to_owned(), part.kind.into()),
                        ("text".to_owned(), part.text.clone().into()),
                    ])));
                } else {
                    continue;
                }
                changed = true;
            }
            if changed {
                message["content"] = Value::Array(content);
            }
            message
        })
        .collect()
}

/// Native rows embed images as base64: user files carry `data`, and tool
/// results carry data URIs. The bytes become stored references so they
/// never travel to clients; an image that cannot be stored just loses them.
pub(super) fn with_stored_images(
    mut rows: Vec<Value>,
    mut images: Option<&mut ImageStore>,
) -> Vec<Value> {
    for row in &mut rows {
        if let Some(files) = row.get_mut("files").and_then(Value::as_array_mut) {
            for file in files.iter_mut().filter_map(Value::as_object_mut) {
                let Some(Value::String(data)) = file.remove("data") else {
                    continue;
                };
                let name = file.get("name").and_then(Value::as_str).map(str::to_owned);
                let stored = images
                    .as_deref_mut()
                    .and_then(|store| store.from_base64(&data, name.as_deref()));
                reference(file, stored);
            }
        }
        let Some(content) = row.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in content.iter_mut().filter(|part| part["type"] == "tool") {
            let Some(entries) = part["state"]
                .get_mut("content")
                .and_then(Value::as_array_mut)
            else {
                continue;
            };
            for block in entries.iter_mut().filter_map(Value::as_object_mut) {
                let data_url = block
                    .get("uri")
                    .and_then(Value::as_str)
                    .is_some_and(|uri| uri.starts_with("data:"));
                if block.get("type").and_then(Value::as_str) != Some("file") || !data_url {
                    continue;
                }
                let Some(Value::String(uri)) = block.remove("uri") else {
                    continue;
                };
                let name = block.get("name").and_then(Value::as_str).map(str::to_owned);
                let stored = images
                    .as_deref_mut()
                    .and_then(|store| store.from_data_url(&uri, name.as_deref()));
                reference(block, stored);
            }
        }
    }
    rows
}

fn reference(entry: &mut Map<String, Value>, image: Option<ImageRef>) {
    if let Some(image) = image {
        entry.insert("sha256".into(), image.sha256.into());
        entry.insert("mime".into(), image.mime.into());
        entry.insert("size".into(), image.size.into());
    }
}

/// Patterm's own MCP bridge registers its tools as `patterm_<hash>_<tool>`.
pub(super) fn tool_identity(name: &str) -> (Option<String>, Option<String>) {
    let tool = name.strip_prefix("patterm_").and_then(|rest| {
        let (hash, tool) = rest.split_at_checked(12)?;
        let tool = tool.strip_prefix('_').filter(|tool| !tool.is_empty())?;
        hash.bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            .then_some(tool)
    });
    match tool {
        Some(tool) => (Some("patterm".into()), Some(tool.to_owned())),
        None => (None, None),
    }
}

/// OpenCode admits a prompt as `msg_<client id>`.
pub(super) fn client_message_id(id: &str) -> Option<String> {
    id.strip_prefix("msg_")
        .filter(|rest| !rest.is_empty())
        .map(str::to_owned)
}

/// The text of a tool state's content blocks.
pub(super) fn content_text(state: &Value) -> String {
    let content = state["content"].as_array().map_or(&[][..], Vec::as_slice);
    let texts: Vec<&str> = content
        .iter()
        .filter_map(|item| item["text"].as_str())
        .collect();
    texts.join("\n")
}

fn tool_part(id: String, part: &Value) -> Message {
    let name = string(&part["name"]).unwrap_or("Tool");
    let state = &part["state"];
    let (server, tool) = tool_identity(name);
    // The content went into the row's text and images.
    let projected = match part.get("state") {
        Some(Value::Object(map)) if map.contains_key("content") => {
            let mut map = map.clone();
            map.remove("content");
            Some(Value::Object(map))
        }
        other => other.cloned(),
    };
    let input = part
        .get("input")
        .or_else(|| state.as_object().and_then(|state| state.get("input")));
    Message {
        title: Some(name.to_owned()),
        tool: Some(Tool {
            input: input.cloned(),
            state: projected,
            server,
            tool,
            images: stored_images(state),
            ..Tool::new(name)
        }),
        ..Message::new(id, Role::Assistant, MessageKind::Tool, output_text(state))
    }
}

fn output_text(state: &Value) -> String {
    if let Some(text) = state.as_str() {
        return text.to_owned();
    }
    if let Some(output) = string(&state["output"]) {
        return output.to_owned();
    }
    let content = content_text(state);
    if !content.is_empty() {
        return content;
    }
    string(&state["error"])
        .or_else(|| string(&state["text"]))
        .unwrap_or_default()
        .to_owned()
}

fn stored_images(state: &Value) -> Vec<ImageRef> {
    let content = state["content"].as_array().map_or(&[][..], Vec::as_slice);
    content
        .iter()
        .filter_map(|entry| {
            let sha256 = string(&entry["sha256"])?;
            let mime = string(&entry["mime"]).or_else(|| string(&entry["mimeType"]))?;
            let size = [&entry["size"], &entry["bytes"]]
                .into_iter()
                .find_map(|size| size.as_f64().filter(|size| size.is_finite()))
                .unwrap_or(0.0);
            Some(ImageRef {
                sha256: sha256.to_owned(),
                mime: mime.to_owned(),
                // A byte count is whole and non-negative.
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "a byte count"
                )]
                size: size as u64,
                name: string(&entry["name"]).map(str::to_owned),
                width: None,
                height: None,
            })
        })
        .collect()
}

fn notices(row: &Value, id: &str) -> Vec<Message> {
    if let Some(message) = string(&row["error"]["message"]) {
        return vec![Message::notice(
            format!("{id}-error"),
            NoticeLevel::Error,
            message,
        )];
    }
    let mut notices = Vec::new();
    let retry = &row["retry"];
    if let Some(attempt) = retry["attempt"].as_number() {
        let error = string(&retry["error"]["message"]).unwrap_or("Request failed");
        notices.push(Message::notice(
            format!("{id}-retry"),
            NoticeLevel::Warning,
            format!("{error}; retried (attempt {attempt})"),
        ));
    }
    let finish = match row["finish"].as_str() {
        Some("length") => Some("The response stopped at the output token limit."),
        Some("content-filter") => Some("The provider filtered the response."),
        _ => None,
    };
    notices.extend(
        finish.map(|text| Message::notice(format!("{id}-finish"), NoticeLevel::Warning, text)),
    );
    notices
}

fn attachments(row: &Value) -> Vec<Map<String, Value>> {
    let files = row["files"].as_array().map_or(&[][..], Vec::as_slice);
    let content = row["content"].as_array().map_or(&[][..], Vec::as_slice);
    files
        .iter()
        .map(|file| file.as_object().cloned().unwrap_or_default())
        .chain(
            content
                .iter()
                .filter(|part| part["type"] == "file")
                .filter_map(|part| part.as_object().cloned()),
        )
        .filter(|file| !file.is_empty())
        .collect()
}

// A row the projection already shaped passes through unchanged.
fn projected(row: &Value) -> Option<Message> {
    let shaped = matches!(row["role"].as_str(), Some("user" | "assistant"))
        && matches!(
            row["kind"].as_str(),
            Some("text" | "tool" | "reasoning" | "notice")
        )
        && row["text"].is_string();
    shaped
        .then(|| serde_json::from_value(row.clone()).ok())
        .flatten()
}

type Times = (Option<String>, Option<String>);

fn times(created: &Value, completed: &Value) -> Times {
    (time(created), time(completed))
}

// OpenCode times are epoch milliseconds.
fn time(value: &Value) -> Option<String> {
    iso_millis(value.as_f64()?)
}

// The first value present, as `??` picks it.
fn first<'a>(values: &[&'a Value]) -> &'a Value {
    values
        .iter()
        .find(|value| !value.is_null())
        .copied()
        .unwrap_or(&Value::Null)
}

pub(super) fn string(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.is_empty())
}

// `String(value ?? '')` as JavaScript writes it, for the values rows hold.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}
