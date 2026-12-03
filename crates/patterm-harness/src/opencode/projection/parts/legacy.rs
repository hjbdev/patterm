//! v1 `message.part.*` events. They carry stable part ids, so they map onto
//! the same rows as v2 events without a snapshot read.

use serde_json::{Map, Value};

use super::super::rows::content_text;
use super::{Kind, Parts, Update, millis, or};

impl Parts {
    /// v1 `message.part.updated`.
    pub(in crate::opencode::projection) fn legacy_part(
        &mut self,
        data: &Map<String, Value>,
        at: &str,
    ) -> Update {
        let part = data.get("part").unwrap_or(&Value::Null);
        let message_id = part["messageID"]
            .as_str()
            .or_else(|| data.get("messageID").and_then(Value::as_str))
            .unwrap_or_default();
        let part_id = part["id"].as_str().unwrap_or_default();
        let kind = match part["type"].as_str() {
            Some("text") => Kind::Text,
            Some("reasoning") => Kind::Reasoning,
            Some("tool") => Kind::Tool,
            _ => return Update::Unplaced,
        };
        if message_id.is_empty() || part_id.is_empty() {
            return Update::Unplaced;
        }
        let Some(key) = self.legacy_row(message_id, part_id, kind, part) else {
            return Update::Unplaced;
        };
        let Some(row) = self.rows.get_mut(&key) else {
            return Update::Unplaced;
        };
        // v1 parts carry `time.start` and `time.end`; a tool keeps them in
        // its state.
        let time = or(&part["time"], &part["state"]["time"]);
        row.created_at = row
            .created_at
            .take()
            .or_else(|| millis(&time["start"]))
            .or_else(|| Some(at.to_owned()));
        row.completed_at = row.completed_at.take().or_else(|| millis(&time["end"]));
        if row.kind == Kind::Tool {
            let state = &part["state"];
            row.state = if state.is_object() {
                state.clone()
            } else {
                Value::Object(Map::new())
            };
            row.text = content_text(state);
            if let Some(input) = state.get("input") {
                row.input_value = Some(input.clone());
            }
            if row.completed_at.is_none()
                && matches!(state["status"].as_str(), Some("completed" | "error"))
            {
                row.completed_at = Some(at.to_owned());
            }
        } else if let Some(text) = part["text"].as_str() {
            row.text = text.to_owned();
        }
        Update::Replace(Box::new(row.message()))
    }

    /// v1 `message.part.delta`.
    pub(in crate::opencode::projection) fn legacy_delta(
        &mut self,
        data: &Map<String, Value>,
    ) -> Update {
        let part_id = data
            .get("partID")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let delta = data
            .get("delta")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if part_id.is_empty() || delta.is_empty() {
            return Update::None;
        }
        let Some(row) = self
            .keys
            .get(&format!("v1:{part_id}"))
            .and_then(|key| self.rows.get_mut(key))
        else {
            return Update::Unplaced;
        };
        let field = data
            .get("field")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if row.kind == Kind::Tool {
            if field == "input" {
                row.input_value = None;
                row.input.push_str(delta);
            } else {
                row.text.push_str(delta);
            }
            return Update::Replace(Box::new(row.message()));
        }
        if field != "text" {
            return Update::None;
        }
        row.text.push_str(delta);
        Update::Append {
            id: row.id.clone(),
            delta: delta.to_owned(),
            kind: row.kind.message_kind(),
        }
    }

    // A v1 part takes over a seeded row with its tool id, or the one whose
    // text it extends. More than one candidate is ambiguous.
    fn legacy_row(
        &mut self,
        message_id: &str,
        part_id: &str,
        kind: Kind,
        part: &Value,
    ) -> Option<u64> {
        let key = format!("v1:{part_id}");
        let name = part["name"].as_str().filter(|_| kind == Kind::Tool);
        if let Some(&existing) = self.keys.get(&key) {
            if let (Some(name), Some(row)) = (name, self.rows.get_mut(&existing)) {
                row.name = Some(name.to_owned());
            }
            return Some(existing);
        }
        let tool_id = part["id"].as_str().filter(|_| kind == Kind::Tool);
        let text = part["text"].as_str();
        let prefix = format!("{message_id}-");
        let matches: Vec<u64> = self
            .rows
            .iter()
            .filter(|(_, row)| row.id.starts_with(&prefix) && row.kind == kind && !row.v1)
            .filter(|(_, row)| match (tool_id, text) {
                (Some(tool_id), _) => row.tool_id.as_deref() == Some(tool_id),
                (None, Some(text)) => {
                    !row.text.is_empty()
                        && (text.starts_with(&row.text) || row.text.starts_with(text))
                }
                (None, None) => false,
            })
            .map(|(key, _)| *key)
            .collect();
        match matches[..] {
            [_, _, ..] => return None,
            [found] => {
                self.keys.insert(key, found);
                if let (Some(name), Some(row)) = (name, self.rows.get_mut(&found)) {
                    row.name = Some(name.to_owned());
                }
                return Some(found);
            }
            [] => {}
        }
        let row = self.row(message_id, key, kind, tool_id, None);
        row.v1 = true;
        if kind == Kind::Tool {
            if let Some(name) = name {
                row.name = Some(name.to_owned());
            }
            let state = &part["state"];
            row.text = content_text(state);
            if let Some(input) = state.get("input") {
                row.input_value = Some(input.clone());
            }
        } else if let Some(text) = text {
            row.text = text.to_owned();
        }
        // The key was new, so the row is the newest.
        Some(self.sequence)
    }
}
