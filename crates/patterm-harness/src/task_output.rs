//! A background task's output for the task drawer, in the shapes
//! `IntegratedTaskOutput` gives the client: `missing`, `unchanged`,
//! `messages`, `text`, `workflow` and `board`. Claude and Antigravity read
//! theirs from native files; the helpers here are what they share.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use patterm_history::{ParsedMessage, Provider};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::projection::{Message, MessageKind, Role, Tool};

// Messages per transcript page. The drawer loads earlier pages on request.
const TRANSCRIPT_PAGE: usize = 200;

#[derive(Debug, thiserror::Error)]
pub enum TaskOutputError {
    #[error("Invalid background task id")]
    InvalidTaskId,
    #[error("Invalid task output cursor")]
    InvalidCursor,
    /// The task is not this session's; the message names what it is.
    #[error("{0}")]
    NotOwned(&'static str),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub fn missing() -> Value {
    json!({ "format": "missing", "version": null })
}

fn unchanged(version: &str) -> Value {
    json!({ "format": "unchanged", "version": version })
}

pub fn text(text: &str, truncated: bool, since: Option<&str>) -> Value {
    let version = version(&json!([text, truncated]));
    if since == Some(version.as_str()) {
        return unchanged(&version);
    }
    json!({ "format": "text", "version": version, "text": text, "truncated": truncated })
}

pub fn workflow(workflow: Value, since: Option<&str>) -> Value {
    let version = version(&workflow);
    if since == Some(version.as_str()) {
        return unchanged(&version);
    }
    json!({ "format": "workflow", "version": version, "workflow": workflow })
}

pub fn board(board: Value, since: Option<&str>) -> Value {
    let version = version(&board);
    if since == Some(version.as_str()) {
        return unchanged(&version);
    }
    json!({ "format": "board", "version": version, "board": board })
}

// Only this host compares versions, so any stable digest of the output
// serves; TypeScript used SHA-1.
fn version(value: &Value) -> String {
    let json = serde_json::to_string(value).unwrap_or_default();
    Sha256::digest(json.as_bytes())
        .iter()
        .take(20)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A file's size and modification time, which change whenever it grows.
pub(crate) fn file_version(metadata: &std::fs::Metadata) -> String {
    let millis = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0.0, |elapsed| elapsed.as_secs_f64() * 1000.0);
    format!("{}:{millis}", metadata.len())
}

pub(crate) async fn metadata(path: &Path) -> Option<std::fs::Metadata> {
    tokio::fs::metadata(path).await.ok()
}

/// The cursor of a transcript page: the index of the first message already
/// shown.
fn cursor_index(cursor: Option<&str>) -> Result<Option<usize>, TaskOutputError> {
    match cursor.filter(|cursor| !cursor.is_empty()) {
        None => Ok(None),
        Some(cursor) => cursor
            .trim()
            .parse()
            .map(Some)
            .map_err(|_| TaskOutputError::InvalidCursor),
    }
}

/// A subagent transcript's newest page, or the page before `cursor`. The
/// file only grows at the end, so an index still names the same message on
/// a later read. With `keep_pairs`, a page never starts between a tool call
/// and its result.
pub(crate) async fn transcript(
    provider: Provider,
    path: PathBuf,
    task_id: &str,
    since: Option<&str>,
    cursor: Option<&str>,
    keep_pairs: bool,
) -> Result<Value, TaskOutputError> {
    let Some(stat) = metadata(&path).await.filter(std::fs::Metadata::is_file) else {
        return Ok(missing());
    };
    let version = file_version(&stat);
    if since == Some(version.as_str()) && cursor.is_none_or(str::is_empty) {
        return Ok(unchanged(&version));
    }
    let end = cursor_index(cursor)?;
    let messages = tokio::task::spawn_blocking(move || {
        patterm_history::transcript_messages(provider, &path.to_string_lossy())
    })
    .await
    .map_err(|error| std::io::Error::other(error.to_string()))??;
    let end = end.unwrap_or(messages.len()).min(messages.len());
    let mut start = end.saturating_sub(TRANSCRIPT_PAGE);
    if keep_pairs && start > 0 {
        start = pair_start(&messages, start, end);
    }
    Ok(json!({
        "format": "messages",
        "version": version,
        "cursor": (start > 0).then(|| start.to_string()),
        "messages": history_messages(task_id, &messages[start..end]),
    }))
}

// Moves a page's start back to the call of any result it holds.
fn pair_start(messages: &[ParsedMessage], mut start: usize, end: usize) -> usize {
    let mut calls = std::collections::HashMap::new();
    for (index, message) in messages[..end].iter().enumerate() {
        if let Some(id) = message.metadata.get("callId").and_then(Value::as_str)
            && message.kind == "tool_call"
            && !id.is_empty()
        {
            calls.entry(id).or_insert(index);
        }
    }
    for index in (start..end).rev() {
        let message = &messages[index];
        if message.kind != "tool_result" {
            continue;
        }
        if let Some(&paired) = message
            .metadata
            .get("callId")
            .and_then(Value::as_str)
            .and_then(|id| calls.get(id))
            && paired < start
        {
            start = paired;
        }
    }
    start
}

/// Parsed transcript messages as conversation rows, with each tool result
/// folded into its call, so task output reads like a live transcript.
pub fn history_messages(task_id: &str, messages: &[ParsedMessage]) -> Vec<Message> {
    let mut rows = Vec::new();
    for (message, completed) in combine_tool_results(messages) {
        let id = format!("{task_id}:{}", message.seq);
        let created_at = message
            .provider_created_at
            .as_deref()
            .and_then(patterm_history::iso_time);
        let completed_at = completed.as_deref().and_then(patterm_history::iso_time);
        let present = |value: &Option<String>| value.as_ref().is_some_and(|text| !text.is_empty());
        let is_tool = message.role == "tool"
            || message.kind.contains("tool")
            || present(&message.tool_name)
            || present(&message.tool_input_summary)
            || present(&message.tool_output_summary);
        if is_tool {
            let meta_name = message
                .metadata
                .get("toolName")
                .filter(|value| !value.is_null())
                .or_else(|| message.metadata.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty());
            let name = message
                .tool_name
                .clone()
                .or_else(|| meta_name.map(str::to_owned))
                .unwrap_or_else(|| "tool".into());
            let output = message.tool_output_summary.clone().unwrap_or_default();
            let status = message.tool_status.clone().unwrap_or_else(|| {
                if output.is_empty() {
                    "pending"
                } else {
                    "completed"
                }
                .into()
            });
            let mut state = json!({ "status": status });
            if !output.is_empty() {
                state["output"] = json!(output);
            }
            let mut row = Message::new(id, Role::Assistant, MessageKind::Tool, output);
            row.title = Some(name.clone());
            row.tool = Some(Tool {
                input: tool_input(message.tool_input_summary.as_deref(), &name),
                state: Some(state),
                ..Tool::new(name)
            });
            row.created_at = created_at;
            row.completed_at = completed_at;
            rows.push(row);
            continue;
        }
        let text = message.text.trim();
        if text.is_empty() {
            continue;
        }
        let reasoning = message.metadata.get("type") == Some(&json!("reasoning"))
            || message.metadata.get("contentType") == Some(&json!("thinking"));
        let role = if message.role == "user" {
            Role::User
        } else {
            Role::Assistant
        };
        let kind = if reasoning {
            MessageKind::Reasoning
        } else {
            MessageKind::Text
        };
        let mut row = Message::new(id, role, kind, text);
        row.created_at = created_at;
        row.completed_at = completed_at;
        rows.push(row);
    }
    rows
}

// Each message with when its tool result arrived, if it is a call.
fn combine_tool_results(messages: &[ParsedMessage]) -> Vec<(ParsedMessage, Option<String>)> {
    let mut out: Vec<(ParsedMessage, Option<String>)> = Vec::new();
    let mut calls = std::collections::HashMap::new();
    for message in messages {
        let key = message
            .metadata
            .get("callId")
            .filter(|value| !value.is_null())
            .or_else(|| message.metadata.get("toolUseId"))
            .and_then(Value::as_str)
            .filter(|key| !key.is_empty());
        let index = key.and_then(|key| calls.get(key).copied());
        if let (Some(index), "tool_result") = (index, message.kind) {
            let (call, completed): &mut (ParsedMessage, Option<String>) = &mut out[index];
            let joined = [
                call.tool_output_summary.as_deref(),
                message.tool_output_summary.as_deref(),
            ]
            .into_iter()
            .flatten()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
            call.tool_output_summary = (!joined.is_empty()).then_some(joined);
            if message.tool_status.is_some() {
                call.tool_status.clone_from(&message.tool_status);
            }
            if message.provider_created_at.is_some() {
                completed.clone_from(&message.provider_created_at);
            }
        } else {
            if let (Some(key), "tool_call") = (key, message.kind) {
                calls.insert(key.to_owned(), out.len());
            }
            out.push((message.clone(), None));
        }
    }
    out
}

// A tool's input from its JSON summary; an edit's patch is kept as `patch`
// so the drawer shows it as a diff.
fn tool_input(summary: Option<&str>, name: &str) -> Option<Value> {
    let summary = summary.filter(|summary| !summary.is_empty())?;
    let parsed = serde_json::from_str::<Value>(summary)
        .ok()
        .filter(Value::is_object);
    let lower = name.to_lowercase();
    let fallback = || parsed.clone().unwrap_or_else(|| json!(summary));
    if !["patch", "edit", "write"]
        .iter()
        .any(|word| lower.contains(word))
    {
        return Some(fallback());
    }
    let patch = ["patch", "patchText", "patch_text"]
        .iter()
        .find_map(|key| {
            parsed
                .as_ref()
                .and_then(|value| value.get(*key))
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
        })
        .unwrap_or(summary);
    if !patch.starts_with("*** Begin Patch\n") && !patch.starts_with("diff --git ") {
        return Some(fallback());
    }
    let mut input = parsed
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    input.insert("patch".into(), json!(patch));
    Some(Value::Object(input))
}

/// The typed form of the same shapes, which Codex and OpenCode build.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "format", rename_all = "lowercase")]
pub enum TaskOutput {
    Missing {
        version: Option<String>,
    },
    Unchanged {
        version: String,
    },
    /// A subagent's newest rows, oldest first; `cursor` reads the page
    /// before them.
    Messages {
        version: String,
        messages: Vec<Message>,
        cursor: Option<String>,
    },
    Text {
        version: String,
        text: String,
        truncated: bool,
    },
}

impl TaskOutput {
    pub fn messages(messages: Vec<Message>, cursor: Option<String>, since: Option<&str>) -> Self {
        let version = typed_version(&(&messages, &cursor));
        if since == Some(version.as_str()) {
            Self::Unchanged { version }
        } else {
            Self::Messages {
                version,
                messages,
                cursor,
            }
        }
    }

    pub fn text(text: String, truncated: bool, since: Option<&str>) -> Self {
        let version = typed_version(&(&text, truncated));
        if since == Some(version.as_str()) {
            Self::Unchanged { version }
        } else {
            Self::Text {
                version,
                text,
                truncated,
            }
        }
    }
}

fn typed_version(value: &impl Serialize) -> String {
    let json = serde_json::to_vec(value).unwrap_or_default();
    Sha256::digest(json)
        .iter()
        .take(20)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
