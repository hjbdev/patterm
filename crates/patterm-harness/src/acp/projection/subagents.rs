//! A subagent's own steps, nested under the tool call that started it.

use serde_json::{Value, json};

use super::AcpProjection;
use crate::acp::{SubagentEvent, SubagentStep};
use crate::projection::{Change, Message, MessageKind, NoticeLevel, Role, Tool, iso};

// A subagent step's text is cut here; the drawer reads the whole output.
const MAX_PREVIEW_CHARS: usize = 8_000;

impl AcpProjection {
    pub(super) fn subagent(&mut self, event: &SubagentEvent) {
        match event {
            SubagentEvent::Step {
                subagent_id,
                parent_tool_call_id,
                step,
            } => self.step(subagent_id, &format!("tool:{parent_tool_call_id}"), step),
            SubagentEvent::Detached { subagent_id } => {
                let prefix = format!("sub:{subagent_id}:");
                let ids: Vec<String> = self
                    .transcript
                    .messages()
                    .iter()
                    .filter(|row| row.id.starts_with(&prefix))
                    .map(|row| row.id.clone())
                    .collect();
                for id in &ids {
                    self.transcript.remove(id);
                }
                if !ids.is_empty() {
                    self.transcript.publish(Change::Pending);
                }
            }
        }
    }

    fn step(&mut self, subagent: &str, parent: &str, step: &SubagentStep) {
        let row = |suffix: String, kind: MessageKind, text: &str| {
            let mut row = Message::new(
                format!("sub:{subagent}:{suffix}"),
                Role::Assistant,
                kind,
                clip(text),
            );
            row.parent_id = Some(parent.to_owned());
            row
        };
        // Times are agy's own; the transcript stamps only rows without one.
        let (row, complete) = match step {
            SubagentStep::Thinking { step, text, at } => (
                timed(
                    row(format!("{step}:thinking"), MessageKind::Reasoning, text),
                    *at,
                    *at,
                ),
                false,
            ),
            SubagentStep::Text { step, text, at } => (
                timed(
                    row(format!("{step}:text"), MessageKind::Text, text),
                    *at,
                    *at,
                ),
                false,
            ),
            SubagentStep::Error { step, text, at } => {
                let mut notice = timed(
                    row(format!("{step}:error"), MessageKind::Notice, text),
                    *at,
                    *at,
                );
                notice.level = Some(NoticeLevel::Error);
                (notice, false)
            }
            SubagentStep::ToolCall {
                step,
                index,
                name,
                input,
                at,
            } => {
                let mut call = timed(
                    row(format!("{step}:tool:{index}"), MessageKind::Tool, ""),
                    *at,
                    None,
                );
                call.tool = Some(Tool {
                    input: Some(Value::Object(input.clone())),
                    state: Some(json!({ "status": "running" })),
                    ..Tool::new(name.clone())
                });
                (call, false)
            }
            SubagentStep::ToolResult {
                step,
                index,
                output,
                failed,
                at,
            } => {
                let id = format!("sub:{subagent}:{step}:tool:{index}");
                let previous = self.transcript.get(&id).cloned();
                let cleaned = strip_step_timestamps(output);
                let mut result = row(format!("{step}:tool:{index}"), MessageKind::Tool, &cleaned);
                result.created_at = previous.as_ref().and_then(|row| row.created_at.clone());
                result.completed_at = at.map(iso);
                let first = first_line(&cleaned);
                let previous_tool = previous.and_then(|row| row.tool);
                result.tool = Some(Tool {
                    input: previous_tool.as_ref().and_then(|tool| tool.input.clone()),
                    state: Some(if *failed {
                        json!({ "status": "failed", "error": if first.is_empty() { "Tool failed".to_owned() } else { first } })
                    } else {
                        json!({ "status": "completed" })
                    }),
                    ..Tool::new(previous_tool.map_or_else(|| "Tool".into(), |tool| tool.name))
                });
                (result, false)
            }
        };
        self.transcript.upsert(row, true, complete);
    }
}

fn timed(
    mut row: Message,
    created: Option<std::time::SystemTime>,
    completed: Option<std::time::SystemTime>,
) -> Message {
    row.created_at = created.map(iso);
    row.completed_at = completed.map(iso);
    row
}

fn clip(text: &str) -> String {
    if text.encode_utf16().count() <= MAX_PREVIEW_CHARS {
        return text.to_owned();
    }
    let mut units = 0;
    let cut: String = text
        .chars()
        .take_while(|character| {
            units += character.len_utf16();
            units <= MAX_PREVIEW_CHARS
        })
        .collect();
    format!("{cut}\n…")
}

// agy prefixes a step's output with its own timestamps.
fn strip_step_timestamps(value: &str) -> String {
    let mut rest = value;
    while let Some((line, after)) = rest.split_once('\n') {
        if line.starts_with("Created At: ") || line.starts_with("Completed At: ") {
            rest = after;
        } else {
            break;
        }
    }
    rest.trim_start().to_owned()
}

/// The first line, cut to 140 characters.
fn first_line(value: &str) -> String {
    let line = value
        .trim()
        .split('\n')
        .next()
        .unwrap_or_default()
        .trim_end_matches('\r')
        .trim();
    if line.encode_utf16().count() > 140 {
        let cut: String = line.chars().take(137).collect();
        format!("{cut}…")
    } else {
        line.to_owned()
    }
}
