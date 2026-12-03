//! Codex thread items, deltas and notices as transcript rows.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::projection::{
    ImageStore, Message, MessageKind, NoticeLevel, Role, Tool, iso_millis, now_iso,
};

/// Title of a row holding a plan Codex proposed in Plan mode.
pub(super) const PLAN_TITLE: &str = "Plan";

/// One thread item, with image parts and viewed images stored when there
/// is a store.
pub(super) fn item(item: &Value, mut images: Option<&mut ImageStore>) -> Option<Message> {
    let kind = text(&item["type"]);
    let id = item["id"]
        .as_str()
        .map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned);
    let assistant =
        |kind: MessageKind, body: String| Message::new(id.clone(), Role::Assistant, kind, body);
    let tool_row = |title: String, body: String, tool: Tool| Message {
        title: Some(title),
        tool: Some(tool),
        ..assistant(MessageKind::Tool, body)
    };
    let message = match kind {
        "" => return None,
        "userMessage" => {
            let parts: Vec<&Value> = item["content"].as_array().into_iter().flatten().collect();
            let body = parts
                .iter()
                .filter(|part| part["type"] == "text")
                .map(|part| display(&part["text"]))
                .collect::<Vec<_>>()
                .join("\n");
            Message {
                client_message_id: item["clientId"].as_str().map(str::to_owned),
                attachments: parts
                    .iter()
                    .filter_map(|part| attachment(part, images.as_deref_mut()))
                    .collect(),
                ..Message::new(id, Role::User, MessageKind::Text, body)
            }
        }
        "agentMessage" => assistant(MessageKind::Text, text(&item["text"]).into()),
        // The title marks a proposed plan for the approval card; text rows
        // show no titles.
        "plan" => Message {
            title: Some(PLAN_TITLE.into()),
            ..assistant(MessageKind::Text, text(&item["text"]).into())
        },
        "reasoning" => {
            let parts: Vec<String> = strings(&item["summary"])
                .chain(strings(&item["content"]))
                .filter(|part| !part.is_empty())
                .collect();
            assistant(MessageKind::Reasoning, parts.join("\n\n"))
        }
        "commandExecution" => tool_row(
            non_empty(text(&item["command"]), "Command"),
            text(&item["aggregatedOutput"]).into(),
            Tool {
                input: Some(pick(
                    item,
                    &[
                        "command",
                        "cwd",
                        "processId",
                        "source",
                        "exitCode",
                        "durationMs",
                    ],
                )),
                state: item.get("status").cloned(),
                ..Tool::new("commandExecution")
            },
        ),
        "fileChange" => {
            let (body, tool) = file_change(item, item.get("status").cloned());
            tool_row("File changes".into(), body, tool)
        }
        "mcpToolCall" => {
            let server = text(&item["server"]);
            let tool = non_empty(text(&item["tool"]), "MCP tool");
            let title = if server.is_empty() {
                tool
            } else {
                format!("{server}: {tool}")
            };
            tool_row(
                title,
                tool_result_text(&item["result"], &item["error"]),
                Tool {
                    input: Some(pick(item, &["server", "tool", "arguments", "durationMs"])),
                    state: item.get("status").cloned(),
                    ..Tool::new("mcpToolCall")
                },
            )
        }
        "dynamicToolCall" => {
            let namespace = text(&item["namespace"]);
            let tool = non_empty(text(&item["tool"]), "Tool");
            let title = if namespace.is_empty() {
                tool
            } else {
                format!("{namespace}/{tool}")
            };
            tool_row(
                title,
                output_body(&item["contentItems"]),
                Tool {
                    input: Some(pick(
                        item,
                        &["namespace", "tool", "arguments", "success", "durationMs"],
                    )),
                    state: item.get("status").cloned(),
                    ..Tool::new("dynamicToolCall")
                },
            )
        }
        "functionCallOutput" => tool_row(
            non_empty(text(&item["name"]), "Function output"),
            output_body(&item["output"]),
            Tool {
                input: Some(pick(item, &["name", "namespace"])),
                ..Tool::new("functionCallOutput")
            },
        ),
        "contextCompaction" => Message::notice(id, NoticeLevel::Info, "Context compacted"),
        "collabAgentToolCall" => collab(item, id),
        "subAgentActivity" => {
            let kind = non_empty(text(&item["kind"]), "activity");
            let mut input = Map::new();
            insert(&mut input, "path", item.get("agentPath"));
            input.insert(
                "description".into(),
                json!(format!("{} {kind}", subagent_label(&item["agentPath"]))),
            );
            insert(&mut input, "agentThreadId", item.get("agentThreadId"));
            input.insert("kind".into(), json!(kind));
            let state = if kind == "interrupted" {
                "failed"
            } else {
                "completed"
            };
            tool_row(
                format!("Agent {kind}"),
                String::new(),
                Tool {
                    input: Some(Value::Object(input)),
                    state: Some(json!(state)),
                    ..Tool::new("subAgentActivity")
                },
            )
        }
        "webSearch" => {
            let action = &item["action"];
            let query = [text(&item["query"]), text(&action["query"])]
                .into_iter()
                .find(|query| !query.is_empty());
            let mut input = Map::new();
            insert(&mut input, "query", query.map(Value::from).as_ref());
            let url = Some(text(&action["url"])).filter(|url| !url.is_empty());
            insert(&mut input, "url", url.map(Value::from).as_ref());
            insert(&mut input, "action", item.get("action"));
            tool_row(
                "Web search".into(),
                String::new(),
                Tool {
                    input: Some(Value::Object(input)),
                    state: Some(json!("completed")),
                    ..Tool::new("webSearch")
                },
            )
        }
        "imageView" => {
            let image = images.and_then(|images| stored_file(images, &item["path"]));
            tool_row(
                "View image".into(),
                String::new(),
                Tool {
                    input: Some(pick(item, &["path"])),
                    state: Some(json!("completed")),
                    images: image.into_iter().collect(),
                    ..Tool::new("read")
                },
            )
        }
        "enteredReviewMode" => {
            let review = non_empty(text(&item["review"]), "changes");
            assistant(MessageKind::Text, format!("Reviewing {review}"))
        }
        "exitedReviewMode" => assistant(
            MessageKind::Text,
            non_empty(text(&item["review"]), "Review finished"),
        ),
        // Unknown and uncommon items stay inspectable rather than dropped or
        // shown as prose.
        other => Message {
            title: Some(other.into()),
            ..assistant(MessageKind::Tool, pretty(item))
        },
    };
    Some(message)
}

fn collab(item: &Value, id: String) -> Message {
    let tool = non_empty(text(&item["tool"]), "agent");
    let states: Vec<String> = item["agentsStates"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(thread, state)| {
            [
                thread.as_str(),
                text(&state["status"]),
                text(&state["message"]),
            ]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
        })
        .collect();
    let title = match tool.as_str() {
        "spawnAgent" => "Spawn agent",
        "sendInput" | "sendMessage" => "Message agent",
        "resumeAgent" => "Resume agent",
        "wait" => "Wait for agents",
        "closeAgent" => "Close agent",
        "followupTask" => "Follow-up task",
        "interruptAgent" => "Interrupt agent",
        "listAgents" => "List agents",
        other => other,
    }
    .to_owned();
    let mut input = Map::new();
    input.insert("tool".into(), json!(tool));
    // `?? undefined`: a null prompt or model is left out.
    insert(
        &mut input,
        "description",
        item.get("prompt").filter(|value| !value.is_null()),
    );
    insert(
        &mut input,
        "subagent_type",
        item.get("model").filter(|value| !value.is_null()),
    );
    for key in ["reasoningEffort", "receiverThreadIds", "agentsStates"] {
        insert(&mut input, key, item.get(key));
    }
    Message {
        title: Some(title),
        tool: Some(Tool {
            input: Some(Value::Object(input)),
            state: item.get("status").cloned(),
            ..Tool::new("agent")
        }),
        ..Message::new(id, Role::Assistant, MessageKind::Tool, states.join("\n"))
    }
}

/// "/root/file_summary" names the subagent "file summary".
pub(super) fn subagent_label(path: &Value) -> String {
    let name = path
        .as_str()
        .and_then(|path| path.split('/').rfind(|part| !part.is_empty()));
    let Some(name) = name else {
        return "Subagent".into();
    };
    let mut label = String::new();
    let mut separator = false;
    for character in name.chars() {
        let joins = matches!(character, '_' | '-');
        if !joins {
            label.push(character);
        } else if !separator {
            label.push(' ');
        }
        separator = joins;
    }
    label
}

/// A streamed delta: the row it extends and, for tool output, the tool.
pub(super) struct Delta<'a> {
    pub id: &'a str,
    pub delta: &'a str,
    pub tool: Option<&'static str>,
}

pub(super) fn delta<'a>(method: &str, params: &'a Value) -> Option<Delta<'a>> {
    let id = params["itemId"].as_str()?;
    let delta = params["delta"].as_str()?;
    let tool = match method {
        "item/agentMessage/delta"
        | "item/reasoning/summaryTextDelta"
        | "item/reasoning/textDelta"
        | "item/plan/delta" => None,
        "item/commandExecution/outputDelta" => Some("commandExecution"),
        "item/fileChange/outputDelta" => Some("fileChange"),
        _ => return None,
    };
    Some(Delta { id, delta, tool })
}

/// Tool output that arrives before its item has started is a running tool,
/// never prose; the item's own start or completion replaces it.
pub(super) fn placeholder(id: &str, tool: &str, delta: &str, parent: Option<&str>) -> Message {
    let title = if tool == "fileChange" {
        "File changes"
    } else {
        "Command"
    };
    Message {
        title: Some(title.into()),
        tool: Some(Tool {
            input: Some(json!({})),
            state: Some(json!("inProgress")),
            ..Tool::new(tool)
        }),
        parent_id: parent.map(str::to_owned),
        created_at: Some(now_iso()),
        ..Message::new(id, Role::Assistant, MessageKind::Tool, delta)
    }
}

/// `item/fileChange/patchUpdated` replaces one item's whole change set.
pub(super) fn patch_updated(params: &Value) -> Option<Message> {
    let id = params["itemId"].as_str()?;
    let (body, tool) = file_change(params, None);
    Some(Message {
        title: Some("File changes".into()),
        tool: Some(tool),
        ..Message::new(id, Role::Assistant, MessageKind::Tool, body)
    })
}

fn file_change(item: &Value, state: Option<Value>) -> (String, Tool) {
    let changes: Vec<Value> = item["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|change| {
            if change.is_object() {
                change.clone()
            } else {
                json!({})
            }
        })
        .collect();
    let body = changes
        .iter()
        .map(|change| {
            let header = [text(&change["kind"]), text(&change["path"])]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            match text(&change["diff"]) {
                "" => header,
                diff => format!("{header}\n{diff}"),
            }
        })
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let tool = Tool {
        input: Some(json!({ "changes": changes })),
        state,
        ..Tool::new("fileChange")
    };
    (body, tool)
}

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

/// Native item times in epoch milliseconds. Older items and builds have none.
pub(super) fn times(message: &mut Message, started: &Value, completed: &Value) {
    message.created_at = started.as_f64().and_then(iso_millis);
    message.completed_at = completed.as_f64().and_then(iso_millis);
}

/// `item/started` carries the native start and `item/completed` the native
/// finish; the host's clock stands in when a build omits them. A row first
/// seen at completion began no later than that.
pub(super) fn item_times(method: &str, params: &Value, message: &mut Message) {
    let native = |key: &str| match params.get(key) {
        None | Some(Value::Null) => Some(now_iso()),
        Some(value) => value.as_f64().and_then(iso_millis),
    };
    if method == "item/started" {
        message.created_at = native("startedAtMs");
        message.completed_at = None;
    } else {
        message.completed_at = native("completedAtMs");
        message.created_at.clone_from(&message.completed_at);
    }
}

/// Item text only ever grows, so a read and the deltas in flight around it
/// overlap on one side: join them at the largest suffix/prefix overlap. The
/// scan is capped because deltas are small.
pub(super) fn merge_text(current: &str, incoming: &str) -> String {
    if incoming.is_empty() || current.ends_with(incoming) {
        return current.to_owned();
    }
    if current.is_empty() {
        return incoming.to_owned();
    }
    let max = current.len().min(incoming.len()).min(4096);
    let overlap = (1..=max)
        .rev()
        .filter(|&length| incoming.is_char_boundary(length))
        .find(|&length| current.ends_with(&incoming[..length]))
        .unwrap_or(0);
    format!("{current}{}", &incoming[overlap..])
}

fn attachment(part: &Value, images: Option<&mut ImageStore>) -> Option<Map<String, Value>> {
    let kind = text(&part["type"]);
    if kind.is_empty() || kind == "text" {
        return None;
    }
    let mut attachment = Map::new();
    attachment.insert("type".into(), json!(kind));
    if kind == "localImage" {
        let path = text(&part["path"]);
        let file = path.rsplit(['/', '\\']).next().unwrap_or_default();
        let file = if file.is_empty() { "Image" } else { file };
        attachment.insert("name".into(), json!(without_upload_prefix(file)));
        if let Some(image) = images.and_then(|images| stored_file(images, &part["path"])) {
            attachment.insert("sha256".into(), json!(image.sha256));
        }
        return Some(attachment);
    }
    for key in ["detail", "path", "name"] {
        if let Some(value) = part[key].as_str() {
            attachment.insert(key.into(), json!(value));
        }
    }
    // Inline data URLs can hold megabytes of base64: the row keeps the
    // descriptor, and a stored copy by hash.
    let url = part["url"].as_str();
    if let Some(url) = url.filter(|url| url.len() <= 4096 && !url.starts_with("data:")) {
        attachment.insert("url".into(), json!(url));
    }
    if kind == "image"
        && let Some(image) = url
            .zip(images)
            .and_then(|(url, images)| images.from_data_url(url, None))
    {
        attachment.insert("sha256".into(), json!(image.sha256));
    }
    Some(attachment)
}

fn stored_file(images: &mut ImageStore, path: &Value) -> Option<crate::projection::ImageRef> {
    let path = path
        .as_str()
        .filter(|path| !path.is_empty() && !path.contains('\0'))?;
    images.from_file(Path::new(path), None)
}

// Uploads are saved as `<uuid>-<name>`; the chip shows the name.
fn without_upload_prefix(name: &str) -> &str {
    let bytes = name.as_bytes();
    let uuid = bytes.len() > 37
        && bytes[..37]
            .iter()
            .enumerate()
            .all(|(index, byte)| match index {
                8 | 13 | 18 | 23 | 36 => *byte == b'-',
                _ => byte.is_ascii_hexdigit(),
            });
    if uuid { &name[37..] } else { name }
}

// A failed call has no result, so its error is the body. An MCP result
// whose only payload is text content shows that text; one with structured
// content shows in full.
fn tool_result_text(result: &Value, error: &Value) -> String {
    let message = [text(&error["message"]), text(error)]
        .into_iter()
        .find(|message| !message.is_empty());
    if let Some(message) = message {
        return message.to_owned();
    }
    let content = &result["content"];
    let text_only = content.as_array().is_some_and(|parts| {
        !parts.is_empty() && parts.iter().all(|part| part["text"].is_string())
    }) && result["structuredContent"].is_null();
    output_body(if text_only { content } else { result })
}

fn output_body(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(items) => {
            let parts: Vec<&str> = items
                .iter()
                .filter_map(|item| item["text"].as_str())
                .collect();
            if parts.is_empty() {
                pretty(value)
            } else {
                parts.join("\n")
            }
        }
        _ => pretty(value),
    }
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

// The object's own values for `keys`; absent ones stay absent, as
// JavaScript leaves out undefined.
fn pick(item: &Value, keys: &[&str]) -> Value {
    let mut picked = Map::new();
    for key in keys {
        insert(&mut picked, key, item.get(*key));
    }
    Value::Object(picked)
}

fn insert(map: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value {
        map.insert(key.into(), value.clone());
    }
}

// JavaScript's String() of each element.
fn strings(value: &Value) -> impl Iterator<Item = String> + '_ {
    value.as_array().into_iter().flatten().map(|value| {
        value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned)
    })
}

// `String(value ?? '')`: strings as they are, other values as JSON.
fn display(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub(super) fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn non_empty(value: &str, fallback: &str) -> String {
    if value.is_empty() { fallback } else { value }.to_owned()
}
