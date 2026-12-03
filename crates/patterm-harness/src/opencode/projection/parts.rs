//! What the stream says about one session's message parts, so each event
//! updates only its row.
//!
//! A row's id is `<message>-<part index>`, as a native read projects it. v2
//! events name text and reasoning parts by an ordinal within their family,
//! not by index, so a seed read records the index of each part already
//! stored; later parts take the next index of their message. v1
//! `message.part.*` events carry part ids and map onto the same rows.

use std::collections::HashMap;

use serde_json::{Map, Value};

use super::rows::{content_text, tool_identity};

mod legacy;
use crate::projection::{ImageRef, ImageStore, Message, MessageKind, Role, Tool, iso_millis};

// A long session streams thousands of parts; the oldest are forgotten, and
// an event for one later makes a fresh row.
const ROW_LIMIT: usize = 5_000;

#[derive(Debug, Default)]
pub(super) struct Parts {
    next_index: HashMap<String, usize>,
    // Event key (`<message>:<family>:<ordinal>`, `<message>:tool:<id>` or
    // `v1:<part>`) -> row. A v1 key can alias a seeded row.
    keys: HashMap<String, u64>,
    tools: HashMap<String, u64>,
    rows: HashMap<u64, Row>,
    sequence: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Text,
    Reasoning,
    Tool,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Reasoning => "reasoning",
            Self::Tool => "tool",
        }
    }

    fn message_kind(self) -> MessageKind {
        match self {
            Self::Text => MessageKind::Text,
            Self::Reasoning => MessageKind::Reasoning,
            Self::Tool => MessageKind::Tool,
        }
    }
}

#[derive(Debug)]
struct Row {
    id: String,
    message_id: String,
    index: usize,
    kind: Kind,
    v1: bool,
    tool_id: Option<String>,
    text: String,
    // Streamed input text, until a call gives the parsed input.
    input: String,
    input_value: Option<Value>,
    state: Value,
    name: Option<String>,
    images: Vec<ImageRef>,
    created_at: Option<String>,
    completed_at: Option<String>,
}

/// Streamed text a read may not hold yet: OpenCode stores a part's text only
/// when it ends.
#[derive(Debug, Clone)]
pub(super) struct LivePart {
    pub index: usize,
    pub kind: &'static str,
    pub text: String,
}

/// What an event changed.
pub(super) enum Update {
    Replace(Box<Message>),
    Append {
        id: String,
        delta: String,
        kind: MessageKind,
    },
    /// The event names no part the projection can place: read a snapshot.
    Unplaced,
    None,
}

impl Parts {
    /// Records the parts of stored assistant messages, newest first.
    pub(super) fn seed<'a>(&mut self, rows: impl Iterator<Item = &'a Value>) {
        for message in rows {
            let Some(message_id) = message["id"].as_str().filter(|id| !id.is_empty()) else {
                continue;
            };
            if message["type"] != "assistant" {
                continue;
            }
            let content = message["content"].as_array().map_or(&[][..], Vec::as_slice);
            let time = &message["time"];
            let (mut texts, mut reasonings) = (0, 0);
            for (index, block) in content.iter().enumerate() {
                let last = index + 1 == content.len();
                let created = or(&block["time"]["created"], &time["created"]);
                let completed = or(
                    &block["time"]["completed"],
                    if last {
                        &time["completed"]
                    } else {
                        &Value::Null
                    },
                );
                let seed_times = |row: &mut Row| {
                    row.created_at = row.created_at.take().or_else(|| millis(created));
                    row.completed_at = row.completed_at.take().or_else(|| millis(completed));
                };
                let kind = match block["type"].as_str() {
                    Some("text") => Kind::Text,
                    Some("reasoning") => Kind::Reasoning,
                    Some("tool") => {
                        let Some(tool_id) = block["id"].as_str().filter(|id| !id.is_empty()) else {
                            continue;
                        };
                        let key = format!("{message_id}:tool:{tool_id}");
                        let row = self.row(message_id, key, Kind::Tool, Some(tool_id), Some(index));
                        if let Some(name) = block["name"].as_str() {
                            row.name = Some(name.to_owned());
                        }
                        let state = &block["state"];
                        if row.text.is_empty() {
                            row.text = content_text(state);
                        }
                        if row.input.is_empty()
                            && let Some(input) = state.get("input")
                        {
                            row.input_value = Some(input.clone());
                        }
                        if row.state.as_object().is_none_or(Map::is_empty) {
                            row.state = if state.is_object() {
                                state.clone()
                            } else {
                                Value::Object(Map::new())
                            };
                        }
                        seed_times(row);
                        continue;
                    }
                    _ => continue,
                };
                let counter = if kind == Kind::Text {
                    &mut texts
                } else {
                    &mut reasonings
                };
                let ordinal = *counter;
                *counter += 1;
                let key = format!("{message_id}:{}:{ordinal}", kind.name());
                let row = self.row(message_id, key, kind, None, Some(index));
                // Stored text is final; a row left short by a missed end
                // takes it.
                if let Some(text) = block["text"].as_str()
                    && text.len() > row.text.len()
                {
                    row.text = text.to_owned();
                }
                seed_times(row);
            }
            let next = self.next_index.entry(message_id.to_owned()).or_default();
            *next = (*next).max(content.len());
        }
    }

    /// `session.text.*` and `session.reasoning.*`.
    pub(super) fn family(&mut self, kind: &str, data: &Map<String, Value>, at: &str) -> Update {
        let family = if kind.starts_with("session.reasoning.") {
            Kind::Reasoning
        } else {
            Kind::Text
        };
        let Some(message_id) = field(data, "assistantMessageID") else {
            return Update::None;
        };
        let ordinal = data.get("ordinal").and_then(Value::as_f64).unwrap_or(0.0);
        let key = format!("{message_id}:{}:{}", family.name(), number(ordinal));
        let row = self.row(message_id, key, family, None, None);
        row.created_at.get_or_insert_with(|| at.to_owned());
        if kind.ends_with(".started") {
            return Update::Replace(Box::new(row.message()));
        }
        if kind.ends_with(".delta") {
            let delta = data
                .get("delta")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if delta.is_empty() {
                return Update::None;
            }
            row.text.push_str(delta);
            return Update::Append {
                id: row.id.clone(),
                delta: delta.to_owned(),
                kind: family.message_kind(),
            };
        }
        if kind.ends_with(".ended") {
            if let Some(text) = data.get("text").and_then(Value::as_str) {
                row.text = text.to_owned();
            }
            row.completed_at.get_or_insert_with(|| at.to_owned());
            return Update::Replace(Box::new(row.message()));
        }
        Update::None
    }

    /// `session.tool.*`.
    pub(super) fn tool(
        &mut self,
        kind: &str,
        data: &Map<String, Value>,
        at: &str,
        images: Option<&mut ImageStore>,
    ) -> Update {
        let (Some(message_id), Some(tool_id)) =
            (field(data, "assistantMessageID"), field(data, "id"))
        else {
            return Update::None;
        };
        let key = format!("{message_id}:tool:{tool_id}");
        let row = self.row(message_id, key, Kind::Tool, Some(tool_id), None);
        row.created_at.get_or_insert_with(|| at.to_owned());
        if let Some(name) = data.get("name").and_then(Value::as_str) {
            row.name = Some(name.to_owned());
        }
        let with_metadata = |status: &str| {
            let mut state = Map::from_iter([("status".to_owned(), Value::from(status))]);
            if let Some(metadata) = data.get("metadata") {
                state.insert("metadata".into(), metadata.clone());
            }
            Value::Object(state)
        };
        let content = data.get("content").cloned().unwrap_or(Value::Null);
        let output = content_text(&Value::Object(Map::from_iter([(
            "content".to_owned(),
            content.clone(),
        )])));
        match kind {
            "session.tool.input.started" => {}
            "session.tool.input.ended" => {
                if let Some(text) = data.get("text").and_then(Value::as_str) {
                    row.input = text.to_owned();
                }
            }
            "session.tool.called" => {
                if let Some(input) = data.get("input") {
                    row.input_value = Some(input.clone());
                }
            }
            "session.tool.progress" => row.state = with_metadata("running"),
            "session.tool.success" => {
                row.text = output;
                row.images = content_images(&content, images);
                row.state = with_metadata("completed");
                row.completed_at.get_or_insert_with(|| at.to_owned());
            }
            _ if kind.ends_with(".failed")
                || kind.ends_with(".error")
                || kind.ends_with(".rejected") =>
            {
                if !output.is_empty() {
                    row.text = output;
                }
                row.images = content_images(&content, images);
                let present =
                    |value: Option<&Value>| value.filter(|value| !value.is_null()).cloned();
                let message = present(data.get("error").and_then(|error| error.get("message")))
                    .or_else(|| present(data.get("message")))
                    .map_or_else(|| row.text.clone(), |value| js_string(&value));
                let error = Map::from_iter([("message".to_owned(), Value::from(message))]);
                row.state = Value::Object(Map::from_iter([
                    ("status".to_owned(), Value::from("error")),
                    ("error".to_owned(), Value::Object(error)),
                ]));
                row.completed_at.get_or_insert_with(|| at.to_owned());
            }
            // Output streaming, where a build sends it, accumulates; other
            // tool events change nothing shown.
            _ if kind.ends_with(".delta") || kind.ends_with(".output") => {
                let delta = data
                    .get("delta")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if delta.is_empty() {
                    return Update::None;
                }
                row.text.push_str(delta);
            }
            _ => return Update::None,
        }
        Update::Replace(Box::new(row.message()))
    }

    /// The row a tool call made, for nesting its subagent.
    pub(super) fn tool_row(&self, tool_id: &str) -> Option<&str> {
        let key = self.tools.get(tool_id)?;
        self.rows.get(key).map(|row| row.id.as_str())
    }

    /// Streamed text and reasoning not yet ended, by native message id.
    pub(super) fn live(&self, into: &mut HashMap<String, Vec<LivePart>>) {
        for row in self.rows.values() {
            if row.kind == Kind::Tool || row.completed_at.is_some() || row.text.is_empty() {
                continue;
            }
            into.entry(row.message_id.clone())
                .or_default()
                .push(LivePart {
                    index: row.index,
                    kind: row.kind.name(),
                    text: row.text.clone(),
                });
        }
    }

    // The row for an event key, made at `index` or the message's next one.
    fn row(
        &mut self,
        message_id: &str,
        key: String,
        kind: Kind,
        tool_id: Option<&str>,
        index: Option<usize>,
    ) -> &mut Row {
        let known = self
            .keys
            .get(&key)
            .copied()
            .filter(|known| self.rows.contains_key(known));
        let id = match known {
            Some(known) => known,
            None => {
                let next = self.next_index.get(message_id).copied().unwrap_or(0);
                let index = index.unwrap_or(next);
                if index >= next {
                    self.next_index.insert(message_id.to_owned(), index + 1);
                }
                self.forget_oldest();
                self.sequence += 1;
                self.keys.insert(key, self.sequence);
                if let Some(tool_id) = tool_id.filter(|_| kind == Kind::Tool) {
                    self.tools.insert(tool_id.to_owned(), self.sequence);
                }
                self.rows
                    .insert(self.sequence, Row::new(message_id, index, kind, tool_id));
                self.sequence
            }
        };
        self.rows
            .entry(id)
            .or_insert_with(|| Row::new(message_id, 0, kind, tool_id))
    }

    fn forget_oldest(&mut self) {
        if self.rows.len() < ROW_LIMIT {
            return;
        }
        let Some(&oldest) = self.rows.keys().min() else {
            return;
        };
        self.rows.remove(&oldest);
        self.keys.retain(|_, row| *row != oldest);
        self.tools.retain(|_, row| *row != oldest);
    }
}

impl Row {
    fn new(message_id: &str, index: usize, kind: Kind, tool_id: Option<&str>) -> Self {
        Self {
            id: format!("{message_id}-{index}"),
            message_id: message_id.to_owned(),
            index,
            kind,
            v1: false,
            tool_id: tool_id.map(str::to_owned),
            text: String::new(),
            input: String::new(),
            input_value: None,
            state: Value::Object(Map::new()),
            name: None,
            images: Vec::new(),
            created_at: None,
            completed_at: None,
        }
    }

    fn message(&self) -> Message {
        let mut message = match self.kind {
            Kind::Tool => {
                let name = self.name.as_deref().unwrap_or("Tool");
                let (server, tool) = tool_identity(name);
                Message {
                    title: Some(name.to_owned()),
                    tool: Some(Tool {
                        input: Some(
                            self.input_value
                                .clone()
                                .unwrap_or_else(|| self.input.clone().into()),
                        ),
                        state: Some(self.state.clone()),
                        server,
                        tool,
                        images: self.images.clone(),
                        ..Tool::new(name)
                    }),
                    ..Message::new(
                        self.id.clone(),
                        Role::Assistant,
                        MessageKind::Tool,
                        self.text.clone(),
                    )
                }
            }
            kind => Message::new(
                self.id.clone(),
                Role::Assistant,
                kind.message_kind(),
                self.text.clone(),
            ),
        };
        message.created_at.clone_from(&self.created_at);
        message.completed_at.clone_from(&self.completed_at);
        message
    }
}

fn content_images(content: &Value, images: Option<&mut ImageStore>) -> Vec<ImageRef> {
    let (Some(images), Some(content)) = (images, content.as_array()) else {
        return Vec::new();
    };
    content
        .iter()
        .take(20)
        .filter(|part| part["type"] == "file")
        .filter_map(|part| images.from_data_url(part["uri"].as_str()?, part["name"].as_str()))
        .collect()
}

fn field<'a>(data: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    data.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

fn or<'a>(value: &'a Value, fallback: &'a Value) -> &'a Value {
    if value.is_null() { fallback } else { value }
}

fn millis(value: &Value) -> Option<String> {
    iso_millis(value.as_f64()?)
}

// An ordinal as JavaScript writes a number into a key.
fn number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}
