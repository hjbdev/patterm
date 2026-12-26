//! What an opened call to one of Patterm's own tools shows: the message, prompt or report it
//! carried, then what came back. Built from the shape of the arguments and the reply, so a
//! tool added later reads as well as the rest.

use serde_json::{Map, Value};

use super::patterm_tools::title;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolSection {
    /// Short values, each with its label. Process IDs in them are drawn as names.
    Fields(Vec<(String, String)>),
    /// Markdown someone wrote.
    Prose {
        label: Option<String>,
        text: String,
    },
    /// Code, terminal output or JSON.
    Code {
        label: Option<String>,
        text: String,
    },
    List {
        label: Option<String>,
        items: Vec<ToolItem>,
        /// Items past the ones listed.
        more: usize,
    },
    Notice(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolItem {
    pub title: String,
    pub detail: Option<String>,
    pub meta: Option<String>,
}

impl ToolSection {
    /// The bytes it holds, for the budget on saved transcripts.
    pub fn bytes(&self) -> usize {
        let label = |label: &Option<String>| label.as_ref().map_or(0, String::len);
        match self {
            Self::Fields(fields) => fields.iter().map(|(l, v)| l.len() + v.len()).sum(),
            Self::Prose { label: l, text } | Self::Code { label: l, text } => label(l) + text.len(),
            Self::List {
                label: l, items, ..
            } => {
                label(l)
                    + items
                        .iter()
                        .map(|i| i.title.len() + label(&i.detail) + label(&i.meta))
                        .sum::<usize>()
            }
            Self::Notice(text) => text.len(),
        }
    }
}

const MAX_ITEMS: usize = 100;

/// Text people and agents write, drawn as Markdown.
const PROSE: &[&str] = &[
    "message",
    "body",
    "prompt",
    "agent_instructions",
    "instructions",
    "notes",
    "summary",
    "reason",
    "text",
    "description",
    "purpose",
    "latest_answer",
    "report",
    "detail",
    "hint",
    "warning",
    "callback",
    "shown",
];
const CODE: &[&str] = &[
    "code",
    "command",
    "script",
    "html",
    "content",
    "output",
    "stdout",
    "stderr",
    "patch",
    "diff",
    "tail",
    "signature",
];
/// Arguments that only steer the call.
const HIDDEN_ARGUMENTS: &[&str] = &["actor_type", "max_bytes", "max_lines"];
/// Bookkeeping in replies that means nothing to a reader.
const HIDDEN: &[&str] = &[
    "ok",
    "id",
    "event_id",
    "timer_id",
    "notification_id",
    "project_id",
    "session_id",
    "kind",
    "parent_process_id",
    "current_process_id",
    "caller",
    "actor_type",
    "revision",
    "created_at",
    "updated_at",
    "external_id",
    "content_bytes",
    "canonicalized",
    "next_before",
    "sources",
    "namespace",
    "created_by",
    "waiting_on",
];
/// Counts and flags worth saying only when they are set.
const QUIET: &[&str] = &["truncated", "has_more", "omitted", "stale", "semantic"];
/// States that only say the call went through.
const ROUTINE: &[&str] = &[
    "ok",
    "pending",
    "running",
    "raised",
    "requested",
    "delivered",
    "sent",
];

/// The sections of a call. `reply` is what came back, or `None` while the call runs or when
/// it failed.
pub fn sections(tool: &str, args: &Map<String, Value>, reply: Option<&str>) -> Vec<ToolSection> {
    let mut out = Vec::new();
    add_object(&mut out, tool, args, None);
    if let Some(reply) = reply.map(str::trim).filter(|reply| !reply.is_empty()) {
        add_reply(&mut out, tool, args, reply);
    }
    out
}

fn add_reply(out: &mut Vec<ToolSection>, tool: &str, args: &Map<String, Value>, reply: &str) {
    match serde_json::from_str::<Value>(reply) {
        Ok(Value::Object(object)) => {
            let before = out.len();
            add_object(out, tool, &object, Some(args));
            let empty_list = |value: &Value| {
                value
                    .as_array()
                    .or_else(|| value.get("items")?.as_array())
                    .is_some_and(Vec::is_empty)
            };
            if out.len() == before && object.values().any(empty_list) {
                out.push(ToolSection::Notice("Nothing found.".into()));
            }
        }
        Ok(Value::Array(items)) if items.is_empty() => {
            out.push(ToolSection::Notice("Nothing found.".into()));
        }
        Ok(Value::Array(items)) => out.extend(list(tool, &items, None)),
        Ok(Value::String(text)) => add_text(out, text),
        Ok(_) => {}
        Err(_) => add_text(out, reply.to_owned()),
    }
}

/// A plain reply. "ok" says nothing the row doesn't.
fn add_text(out: &mut Vec<ToolSection>, text: String) {
    if !text.trim().is_empty() && !text.trim().eq_ignore_ascii_case("ok") {
        out.push(ToolSection::Code { label: None, text });
    }
}

/// Adds an object's values: short ones first, then what was written, then code and lists.
/// With `sent`, the object is a reply and leaves out what the call already said.
fn add_object(
    out: &mut Vec<ToolSection>,
    tool: &str,
    object: &Map<String, Value>,
    sent: Option<&Map<String, Value>>,
) {
    let mut fields = Vec::new();
    let mut blocks: Vec<(u8, String, ToolSection)> = Vec::new();
    collect(tool, object, sent, !out.is_empty(), &mut fields, &mut blocks);
    if !fields.is_empty() {
        out.push(ToolSection::Fields(fields));
    }
    blocks.sort_by_key(|(rank, ..)| *rank);
    // One block needs no label: the row's title says what it is.
    let lone = blocks.len() == 1 && sent.is_none();
    out.extend(blocks.into_iter().map(|(_, name, mut section)| {
        if let ToolSection::Prose { label, .. }
        | ToolSection::Code { label, .. }
        | ToolSection::List { label, .. } = &mut section
            && label.is_none()
            && !lone
            && !name.is_empty()
        {
            *label = Some(name);
        }
        section
    }));
}

fn collect(
    tool: &str,
    object: &Map<String, Value>,
    sent: Option<&Map<String, Value>>,
    said: bool,
    fields: &mut Vec<(String, String)>,
    blocks: &mut Vec<(u8, String, ToolSection)>,
) {
    // A page of a list, whose total belongs to it.
    let paged = object.get("items").is_some_and(Value::is_array);
    let total = object.get("total").filter(|_| paged).and_then(Value::as_u64);
    for (name, value) in object {
        let key = snake(name);
        let unset = value.as_bool() == Some(false) || value.as_u64() == Some(0);
        if (paged && key == "total") || (unset && QUIET.contains(&key.as_str())) {
            continue;
        }
        let repeats = |sent: &Map<String, Value>| {
            let said = |value: &Value| sent.values().any(|v| v == value);
            match value {
                Value::Number(_) | Value::Bool(_) => false,
                Value::Array(items) if !items.is_empty() => said(value) || items.iter().all(said),
                _ => said(value),
            }
        };
        let hidden = if sent.is_some() {
            HIDDEN
        } else {
            HIDDEN_ARGUMENTS
        };
        if hidden.contains(&key.as_str()) || sent.is_some_and(repeats) {
            continue;
        }
        let label = label(&key);
        match value {
            Value::Null => {}
            Value::String(text) if text.trim().is_empty() => {}
            Value::String(text) if CODE.contains(&key.as_str()) => {
                blocks.push((1, label, code(text.trim_end().to_owned())));
            }
            Value::String(text)
                if PROSE.contains(&key.as_str()) || text.contains('\n') || text.len() > 160 =>
            {
                let text = text.trim().to_owned();
                blocks.push((0, label, ToolSection::Prose { label: None, text }));
            }
            Value::String(text) => {
                let routine = key == "status" && said && ROUTINE.contains(&text.as_str());
                if !routine {
                    fields.push((label, text.clone()));
                }
            }
            Value::Bool(on) => {
                fields.push((label, if *on { "Yes" } else { "No" }.to_owned()));
            }
            Value::Number(number) => fields.push((label, number.to_string())),
            Value::Array(items) if items.is_empty() => {}
            Value::Array(items) if key == "argv" => {
                blocks.push((1, label, code(command_line(items))));
            }
            Value::Array(items) if items.iter().all(|item| !item.is_object()) => {
                fields.push((label, items.iter().map(plain).collect::<Vec<_>>().join(", ")));
            }
            Value::Array(items) if key == "messages" => {
                blocks.extend(items.iter().filter_map(spoken));
            }
            Value::Array(items) => {
                let label = if paged && key == "items" {
                    String::new()
                } else {
                    label
                };
                blocks.extend(list(tool, items, total).map(|list| (2, label, list)));
            }
            Value::Object(inner) => match inner.get("items").and_then(Value::as_array) {
                Some(items) => {
                    let total = inner.get("total").and_then(Value::as_u64);
                    blocks.extend(list(tool, items, total).map(|list| (2, label, list)));
                }
                // A record the reply wraps, such as the worktree a call made.
                None if sent.is_some() && inner.values().all(|v| !v.is_object()) => {
                    let start = fields.len();
                    collect(tool, inner, sent, said, fields, blocks);
                    // Whose status it is, when the reply has one of its own.
                    for (name, _) in &mut fields[start..] {
                        if key != "value" && !name.starts_with(&label) {
                            *name = format!("{label} {}", name.to_lowercase());
                        }
                    }
                }
                None if inner.is_empty() => {}
                None => {
                    let json = serde_json::to_string_pretty(value).unwrap_or_default();
                    blocks.push((3, label, code(json)));
                }
            },
        }
    }
}

fn code(text: String) -> ToolSection {
    ToolSection::Code { label: None, text }
}

/// One message of a conversation the call read.
fn spoken(message: &Value) -> Option<(u8, String, ToolSection)> {
    let text = string(message, &["text", "content"])?.trim().to_owned();
    let who = label(string(message, &["role", "kind"]).unwrap_or("message"));
    Some((2, who, ToolSection::Prose { label: None, text }))
}

fn list(tool: &str, values: &[Value], total: Option<u64>) -> Option<ToolSection> {
    let items: Vec<ToolItem> =
        values.iter().take(MAX_ITEMS).filter_map(|value| item(tool, value)).collect();
    let total = total.and_then(|total| usize::try_from(total).ok()).unwrap_or(0);
    let more = total.max(values.len()).saturating_sub(values.len().min(MAX_ITEMS));
    (!items.is_empty()).then_some(ToolSection::List {
        label: None,
        items,
        more,
    })
}

/// A list's entry: what it is called, a line about it, and its state.
fn item(tool: &str, value: &Value) -> Option<ToolItem> {
    let Some(object) = value.as_object() else {
        return Some(ToolItem {
            title: plain(value),
            ..ToolItem::default()
        });
    };
    // A tool that code mode ran.
    if tool == "execute"
        && let Some(called) = string(value, &["tool"])
    {
        let name = match string(value, &["server"]) {
            Some("patterm") | None => title(called),
            Some(server) => format!("{server}: {called}"),
        };
        let failed = value.get("ok").and_then(Value::as_bool) == Some(false);
        return Some(ToolItem {
            title: name,
            detail: value.get("error").filter(|e| !e.is_null()).map(|error| {
                string(error, &["message"]).map_or_else(|| plain(error), str::to_owned)
            }),
            meta: failed.then(|| "Failed".to_owned()),
        });
    }
    const NAMES: &[&str] = &[
        "title",
        "name",
        "branch",
        "label",
        "path",
        "url",
        "message",
        "body",
        "text",
        "query",
        "tool",
        "process_id",
        "processId",
        "run_id",
        "id",
    ];
    const DETAILS: &[&str] = &[
        "description",
        "preview",
        "snippet",
        "excerpt",
        "why",
        "worktreePath",
        "worktree_path",
        "path",
        "url",
        "message",
        "body",
        "report",
    ];
    let name = string(value, NAMES).map(first_line).unwrap_or_else(|| plain(value));
    let detail = string(value, DETAILS).map(first_line).filter(|detail| *detail != name);
    let meta: Vec<String> = [
        "status_label",
        "status",
        "activity",
        "provider",
        "harness",
        "host",
    ]
    .iter()
    .filter_map(|key| object.get(*key)?.as_str())
    // Most listed agents are running; saying so on every line hides the ones that aren't.
    .filter(|state| !matches!(*state, "running" | "idle" | ""))
    .map(|state| state.replace('_', " "))
    .collect();
    Some(ToolItem {
        title: name,
        detail,
        meta: (!meta.is_empty()).then(|| meta.join(" · ")),
    })
}

fn string<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .filter_map(|key| value.get(*key)?.as_str())
        .find(|text| !text.trim().is_empty())
}

fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .to_owned()
}

fn plain(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

/// Arguments as a shell would take them.
fn command_line(argv: &[Value]) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_./:@%+=,-".contains(c);
    argv.iter()
        .map(plain)
        .map(|arg| {
            if !arg.is_empty() && arg.chars().all(safe) {
                arg
            } else {
                format!("'{}'", arg.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn snake(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            out.push('_');
        }
        out.push(ch.to_ascii_lowercase());
    }
    out
}

/// `worktree_path` as "Worktree path".
fn label(key: &str) -> String {
    match key {
        "target_process_id" => return "To".into(),
        "watched" => return "Watching".into(),
        "argv" => return "Command".into(),
        "agent_instructions" => return "Instructions".into(),
        "url" => return "Link".into(),
        _ => {}
    }
    let words = key.strip_suffix("_id").unwrap_or(key).replace('_', " ");
    super::conversation::capitalised(&words)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn shown(tool: &str, args: Value, reply: Option<&str>) -> Vec<ToolSection> {
        sections(tool, args.as_object().expect("arguments"), reply)
    }

    fn field(label: &str, value: &str) -> (String, String) {
        (label.into(), value.into())
    }

    #[test]
    fn a_sent_message_shows_who_it_went_to_and_what_it_said() {
        let args =
            json!({ "target_process_id": "process_7", "message": "Change of plan\n\nStop." });
        let expected = vec![
            ToolSection::Fields(vec![field("To", "process_7")]),
            ToolSection::Prose {
                label: None,
                text: "Change of plan\n\nStop.".into(),
            },
        ];
        for reply in [
            None,
            Some("ok"),
            Some("\"ok\""),
            Some(r#"{"ok":true,"event_id":"e1"}"#),
        ] {
            assert_eq!(shown("send_message", args.clone(), reply), expected);
        }
        // A message that did not simply arrive says so.
        let queued = shown("send_message", args, Some(r#"{"ok":true,"delivery":"queued"}"#));
        assert_eq!(
            queued.last(),
            Some(&ToolSection::Fields(vec![field("Delivery", "queued")]))
        );
    }

    #[test]
    fn a_reply_that_only_repeats_the_call_adds_nothing() {
        assert_eq!(
            shown(
                "close_process",
                json!({ "process_id": "process_7" }),
                Some(r#"{"closed":["process_7"]}"#),
            ),
            vec![ToolSection::Fields(vec![field("Process", "process_7")])]
        );
    }

    #[test]
    fn a_record_inside_a_reply_says_whose_fields_it_holds() {
        let reply = r#"{"status":"exited","last_report":{"status":"completed"}}"#;
        assert_eq!(
            shown("get_conversation_output", json!({}), Some(reply)),
            vec![ToolSection::Fields(vec![
                field("Last report status", "completed"),
                field("Status", "exited"),
            ])]
        );
    }

    #[test]
    fn a_timer_leaves_out_what_its_reply_repeats() {
        let sections = shown(
            "timer_fire_when_reported_all",
            json!({ "watched": ["process_7", "process_8"], "body": "Check it" }),
            Some(r#"{"timer_id":"timer_1","status":"pending","waiting_on":["process_7"]}"#),
        );
        assert_eq!(
            sections,
            vec![
                ToolSection::Fields(vec![field("Watching", "process_7, process_8")]),
                ToolSection::Prose {
                    label: None,
                    text: "Check it".into()
                },
            ]
        );
    }

    #[test]
    fn lists_and_empty_replies_read_plainly() {
        let reply = r#"{"processes":[{"process_id":"process_1","name":"Review","status":"exited"},
            {"process_id":"process_2","name":"Build","status":"running"}]}"#;
        let item = |title: &str, meta: Option<&str>| ToolItem {
            title: title.into(),
            detail: None,
            meta: meta.map(str::to_owned),
        };
        assert_eq!(
            shown("list_processes", json!({}), Some(reply)),
            vec![ToolSection::List {
                label: Some("Processes".into()),
                items: vec![item("Review", Some("exited")), item("Build", None)],
                more: 0,
            }]
        );
        assert_eq!(
            shown("todo_list", json!({}), Some(r#"{"items":[],"total":0}"#)),
            vec![ToolSection::Notice("Nothing found.".into())]
        );
    }

    #[test]
    fn cut_off_replies_stay_as_they_came() {
        let cut = r#"{"processes":[{"name":"Rev"#;
        assert_eq!(
            shown("list_processes", json!({}), Some(cut)),
            vec![ToolSection::Code {
                label: None,
                text: cut.into()
            }]
        );
    }
}
