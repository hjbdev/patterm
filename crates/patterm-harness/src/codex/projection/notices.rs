//! Turn-level updates that are rows of their own: the plan checklist, errors
//! and retries, warnings, reroutes and compaction.

use serde_json::{Value, json};

use super::items::{non_empty, text};
use crate::projection::{Message, MessageKind, NoticeLevel, Role, Tool};

/// `update_plan`'s checklist as the shared todo shape: one row per turn,
/// which the next update replaces.
pub(super) fn plan(params: &Value) -> Option<Message> {
    let steps = params["plan"].as_array()?;
    let todos: Vec<Value> = steps
        .iter()
        .map(|step| json!({ "content": text(&step["step"]), "status": text(&step["status"]) }))
        .collect();
    let turn = text(&params["turnId"]);
    let id = if turn.is_empty() {
        format!("plan_{}", uuid::Uuid::new_v4())
    } else {
        format!("plan_{turn}")
    };
    Some(Message {
        title: Some("Plan".into()),
        tool: Some(Tool {
            input: Some(json!({ "todos": todos })),
            state: Some(json!("completed")),
            ..Tool::new("todowrite")
        }),
        ..Message::new(
            id,
            Role::Assistant,
            MessageKind::Tool,
            text(&params["explanation"]),
        )
    })
}

/// A turn error is a notice. One Codex will retry is a warning the next
/// attempt replaces, not a failed turn.
pub(super) fn error(params: &Value) -> Option<Message> {
    let message = text(&params["error"]["message"]).trim();
    if message.is_empty() {
        return None;
    }
    let turn = params["turnId"]
        .as_str()
        .map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned);
    if params["willRetry"] == true {
        return Some(Message::notice(
            format!("retry_{turn}"),
            NoticeLevel::Warning,
            format!("{message}; retrying"),
        ));
    }
    let details = text(&params["error"]["additionalDetails"]).trim();
    let body = if details.is_empty() {
        message.to_owned()
    } else {
        format!("{message}\n{details}")
    };
    Some(Message::notice(
        format!("error_{turn}"),
        NoticeLevel::Error,
        body,
    ))
}

/// Warnings and reroutes not tied to one item.
pub(super) fn notice(method: &str, params: &Value) -> Option<Message> {
    let random = || uuid::Uuid::new_v4().to_string();
    match method {
        "warning" => {
            let message = text(&params["message"]);
            (!message.is_empty()).then(|| {
                Message::notice(
                    format!("warning_{}", random()),
                    NoticeLevel::Warning,
                    message,
                )
            })
        }
        "configWarning" | "deprecationNotice" => {
            let summary = text(&params["summary"]);
            if summary.is_empty() {
                return None;
            }
            let detail = [text(&params["details"]), text(&params["path"])]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            let body = if detail.is_empty() {
                summary.to_owned()
            } else {
                format!("{summary}\n{detail}")
            };
            Some(Message::notice(
                format!("{method}_{}", random()),
                NoticeLevel::Warning,
                body,
            ))
        }
        "model/rerouted" => {
            let to = text(&params["toModel"]);
            if to.is_empty() {
                return None;
            }
            let from = non_empty(text(&params["fromModel"]), "the selected model");
            let reason = match text(&params["reason"]) {
                "" => String::new(),
                reason => format!(" ({reason})"),
            };
            let turn = non_empty(text(&params["turnId"]), &random());
            Some(Message::notice(
                format!("reroute_{turn}"),
                NoticeLevel::Info,
                format!("Switched from {from} to {to}{reason}"),
            ))
        }
        _ => None,
    }
}
