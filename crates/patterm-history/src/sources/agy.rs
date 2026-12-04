//! Antigravity step logs: `~/.gemini/antigravity-cli/brain/<id>/…/transcript.jsonl`.
//! Only user requests and model responses are conversation text; generated
//! settings and system metadata stay out.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use super::{
    Jsonl, ParsedConversation, ParsedFile, ParsedMessage, ParsedUsage, basename, field, is_object,
    non_negative, path_string, string_value, walk_files,
};
use crate::js;
use crate::read::Provider;

pub(super) const PARSER_VERSION: &str = "agy-jsonl-v3";

pub(super) fn default_path(home: &Path) -> PathBuf {
    home.join(".gemini").join("antigravity-cli").join("brain")
}

pub(super) fn discover(source: &str) -> Vec<String> {
    walk_files(source, &|path| basename(path) == "transcript.jsonl")
}

static USER_REQUEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A<USER_REQUEST>\n([\s\S]*?)\n</USER_REQUEST>(?:\n|\z)").expect("a valid pattern")
});
static TIMESTAMPS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A(?:(?:Created At|Completed At): [^\n]*\n)+").expect("a valid pattern")
});

/// `String(value ?? '')`.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Number(n) => js::js_number(n.as_f64().unwrap_or(f64::NAN)),
        Value::Bool(flag) => flag.to_string(),
        Value::Array(items) => items.iter().map(js_string).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// Tool arguments with JSON-encoded strings decoded.
fn tool_args(args: &Value) -> Value {
    let decode = |value: &Value| match value {
        Value::String(text) => js::parse_json(text).unwrap_or_else(|_| value.clone()),
        other => other.clone(),
    };
    let entries: Map<String, Value> = match args {
        Value::Object(object) => object
            .iter()
            .map(|(key, value)| (key.clone(), decode(value)))
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, value)| (index.to_string(), decode(value)))
            .collect(),
        _ => Map::new(),
    };
    Value::Object(entries)
}

pub(super) fn parse(path: &str) -> std::io::Result<ParsedFile> {
    let mut jsonl = Jsonl::open(path)?;
    let mut messages: Vec<ParsedMessage> = Vec::new();
    let mut usage = Vec::new();
    let id = Path::new(path)
        .ancestors()
        .nth(3)
        .map(|dir| basename(&path_string(dir)).to_owned())
        .unwrap_or_default();
    let mut started_at = None;
    let mut updated_at = None;
    let mut title: Option<String> = None;
    let mut title_truncated: Option<usize> = None;
    let mut turn_id: Option<String> = None;
    let mut pending: VecDeque<(String, Option<String>)> = VecDeque::new();
    let mut seen = HashSet::new();

    while let Some(row) = jsonl.next_record()? {
        if !is_object(&row) {
            continue;
        }
        let Some(step) = field(&row, "step_index").as_f64() else {
            continue;
        };
        let step = js::js_number(step);
        if !seen.insert(step.clone()) {
            continue;
        }
        let time = js::iso_from_string(field(&row, "created_at"));
        if started_at.is_none() {
            started_at.clone_from(&time);
        }
        if time.is_some() {
            updated_at.clone_from(&time);
        }
        let content = string_value(field(&row, "content")).unwrap_or_default();
        let row_type = field(&row, "type");
        let source = field(&row, "source");
        let mut base_metadata = Map::new();
        base_metadata.insert("source".to_owned(), json!("agy-jsonl"));
        if let Some(kind) = row.get("type") {
            base_metadata.insert("type".to_owned(), kind.clone());
        }
        let add = |messages: &mut Vec<ParsedMessage>,
                   turn: &Option<String>,
                   suffix: &str,
                   message: ParsedMessage| {
            messages.push(ParsedMessage {
                provider_message_id: Some(format!("{id}:{step}:{suffix}")),
                turn_id: turn.clone(),
                seq: messages.len() as i64,
                provider_created_at: time.clone(),
                ..message
            });
        };
        let event = |role, kind, text: String, metadata: &Map<String, Value>| ParsedMessage {
            metadata: Value::Object(metadata.clone()),
            ..ParsedMessage::new(role, kind, text)
        };
        if row_type == "USER_INPUT" && source == "USER_EXPLICIT" {
            // Native logs wrap the request, local clock and model changes
            // together. Without the wrapper, which part is the user's is unknown.
            let Some(text) = USER_REQUEST
                .captures(&content)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_owned())
            else {
                continue;
            };
            turn_id = Some(format!("{id}:{step}"));
            pending.clear();
            if title.is_none() {
                let line = text.split('\n').next().unwrap_or_default();
                title_truncated = (js::len16(line) > 160).then_some(160);
                title = Some(js::slice16(line, 0, 160).into_owned());
            }
            add(
                &mut messages,
                &turn_id,
                "user",
                event("user", "message", text, &base_metadata),
            );
        } else if row_type == "PLANNER_RESPONSE" && source == "MODEL" {
            let thinking = string_value(field(&row, "thinking")).unwrap_or_default();
            if !js::trim(&thinking).is_empty() {
                let metadata = json!({ "source": "agy-jsonl", "type": "reasoning" });
                add(
                    &mut messages,
                    &turn_id,
                    "thinking",
                    ParsedMessage {
                        metadata,
                        ..ParsedMessage::new("assistant", "message", thinking)
                    },
                );
            }
            if !content.is_empty() {
                add(
                    &mut messages,
                    &turn_id,
                    "text",
                    event("assistant", "message", content.clone(), &base_metadata),
                );
            }
            if let Some(calls) = field(&row, "tool_calls").as_array() {
                for (index, tool) in calls.iter().enumerate() {
                    if !is_object(tool) {
                        continue;
                    }
                    let tool_name = string_value(field(tool, "name"));
                    let call_id = format!("{id}:{step}:tool:{index}");
                    pending.push_back((call_id.clone(), tool_name.clone()));
                    let mut metadata = base_metadata.clone();
                    metadata.insert("callId".to_owned(), json!(call_id));
                    add(
                        &mut messages,
                        &turn_id,
                        &format!("tool:{index}"),
                        ParsedMessage {
                            tool_name,
                            tool_input_summary: Some(js::stringify(&tool_args(field(
                                tool, "args",
                            )))),
                            tool_status: Some(js_string(field(&row, "status"))),
                            ..event("assistant", "tool_call", String::new(), &metadata)
                        },
                    );
                }
            }
            let (input, output, cached) = (
                non_negative(field(&row, "input_tokens")),
                non_negative(field(&row, "output_tokens")),
                non_negative(field(&row, "cache_read_tokens")),
            );
            if input + output + cached != 0 {
                usage.push(ParsedUsage {
                    model: string_value(field(&row, "model")),
                    occurred_at: time.clone(),
                    input_tokens: input,
                    cache_read_tokens: cached,
                    cache_write_tokens: 0,
                    cache_write_1h_tokens: 0,
                    output_tokens: output,
                    reasoning_tokens: 0,
                    cost_usd: None,
                    subagent: false,
                    claude_session_id: None,
                });
            }
        } else if row_type == "GENERIC" && source == "MODEL" && !pending.is_empty() {
            let Some((call_id, tool_name)) = pending.pop_front() else {
                continue;
            };
            let cleaned = js::trim_start(&TIMESTAMPS.replace(&content, "")).to_owned();
            if !cleaned.is_empty() {
                let mut metadata = base_metadata.clone();
                metadata.insert("callId".to_owned(), json!(call_id));
                add(
                    &mut messages,
                    &turn_id,
                    "result",
                    ParsedMessage {
                        tool_name,
                        tool_output_summary: Some(cleaned.clone()),
                        tool_status: Some(js_string(field(&row, "status"))),
                        ..event("tool", "tool_result", cleaned, &metadata)
                    },
                );
            }
        } else if row_type == "ERROR_MESSAGE" {
            add(
                &mut messages,
                &turn_id,
                "error",
                event("system", "event", content, &base_metadata),
            );
        }
    }

    let mut warnings = std::mem::take(&mut jsonl.warnings);
    if jsonl.partial_trailing_line {
        warnings.push("partial trailing JSONL line; will retry".to_owned());
    }
    let conversations = if messages.is_empty() {
        Vec::new()
    } else {
        vec![ParsedConversation {
            provider: Provider::Agy,
            provider_conversation_id: id,
            title,
            title_truncated,
            cwd: None,
            provider_version: None,
            started_at,
            ended_at: updated_at.clone(),
            updated_at,
            status: if jsonl.partial_trailing_line {
                "active"
            } else {
                "imported"
            },
            source_path: path.to_owned(),
            metadata: json!({ "source": "agy-jsonl" }),
            messages,
            usage,
            rate_limits: Vec::new(),
            rate_limit_readings: Vec::new(),
            skills: Vec::new(),
            media: Vec::new(),
        }]
    };
    Ok(ParsedFile {
        provider: Provider::Agy,
        source_path: path.to_owned(),
        source_kind: "jsonl",
        parser_version: PARSER_VERSION,
        warnings,
        conversations,
    })
}
