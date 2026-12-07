//! Codex rollouts: `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use super::{
    JS_SPACE, Jsonl, MediaFields, ParsedConversation, ParsedFile, ParsedMedia, ParsedMessage,
    ParsedUsage, Position, RateLimit, RateLimitReading, SkillOptions, basename, field,
    file_mtime_ms, first_line, is_object, non_negative, or_else, parsed_image, skill_uses,
    string_value, text_from_unknown, walk_files,
};
use crate::js;
use crate::read::Provider;

pub(super) const PARSER_VERSION: &str = "codex-jsonl-v7";

pub(super) fn default_path(home: &Path, env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    env("CODEX_HOME")
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| home.join(".codex"), PathBuf::from)
        .join("sessions")
}

pub(super) fn discover(source: &str) -> Vec<String> {
    walk_files(source, &|path| path.ends_with(".jsonl"))
}

pub(super) fn discover_since(source: &str, since_ms: i64, force: &[String]) -> Vec<String> {
    let forced: HashSet<&str> = force.iter().map(String::as_str).collect();
    walk_files(source, &|path| {
        (path.ends_with(".jsonl") && file_mtime_ms(path) >= since_ms) || forced.contains(path)
    })
}

/// `record()`: an object, but not an array.
fn record(value: &Value) -> &Value {
    static EMPTY: LazyLock<Value> = LazyLock::new(|| json!({}));
    if value.is_object() { value } else { &EMPTY }
}

const TOKEN_FIELDS: [&str; 5] = [
    "input_tokens",
    "cached_input_tokens",
    "cache_write_input_tokens",
    "output_tokens",
    "reasoning_output_tokens",
];

fn token_totals(value: &Value) -> Option<[i64; 5]> {
    let usage = record(value);
    if !field(usage, "input_tokens").is_number() && !field(usage, "output_tokens").is_number() {
        return None;
    }
    Some(TOKEN_FIELDS.map(|name| non_negative(field(usage, name))))
}

/// Codex writes a token_count event after each response, sometimes repeated
/// when only the quota changed. Each new running total contributes its
/// difference from the one before. The first uses its own response size,
/// because a forked rollout starts with the parent's running total.
#[derive(Default)]
struct UsageReader {
    usage: Vec<ParsedUsage>,
    rate_limits: Vec<RateLimit>,
    readings: Vec<RateLimitReading>,
    model: Option<String>,
    previous: Option<[i64; 5]>,
}

impl UsageReader {
    fn read(&mut self, row_type: &str, payload: &Value, created_at: Option<&String>) {
        if row_type == "turn_context"
            && let Some(model) = string_value(field(payload, "model"))
        {
            self.model = Some(model);
        }
        if row_type != "event_msg" || field(payload, "type") != "token_count" {
            return;
        }
        if let Some(observed_at) = created_at {
            self.read_rate_limits(field(payload, "rate_limits"), observed_at);
        }
        let info = record(field(payload, "info"));
        let Some(total) = token_totals(field(info, "total_token_usage")) else {
            return;
        };
        let growth = self.previous.replace(total).map(|previous| {
            let mut growth = [0; 5];
            for (index, value) in growth.iter_mut().enumerate() {
                *value = total[index] - previous[index];
            }
            growth
        });
        if growth.is_some_and(|growth| growth.iter().all(|value| *value == 0)) {
            return;
        }
        let delta = match growth {
            Some(growth) if growth.iter().all(|value| *value >= 0) => Some(growth),
            _ => token_totals(field(info, "last_token_usage")),
        };
        let Some([input, cached, cache_write, output, reasoning]) = delta else {
            return;
        };
        self.usage.push(ParsedUsage {
            model: self.model.clone(),
            occurred_at: created_at.cloned(),
            // OpenAI counts cached input inside input_tokens.
            input_tokens: (input - cached - cache_write).max(0),
            cache_read_tokens: cached,
            cache_write_tokens: cache_write,
            cache_write_1h_tokens: 0,
            output_tokens: output,
            reasoning_tokens: reasoning,
            cost_usd: None,
            subagent: false,
            claude_session_id: None,
        });
    }

    fn read_rate_limits(&mut self, value: &Value, observed_at: &str) {
        let limits = record(value);
        let limit_id =
            string_value(field(limits, "limit_id")).unwrap_or_else(|| "codex".to_owned());
        let name = string_value(field(limits, "limit_name"));
        let mut windows = Vec::new();
        for key in ["primary", "secondary"] {
            let window = record(field(limits, key));
            let Some(used_percent) = field(window, "used_percent").as_f64() else {
                continue;
            };
            let minutes = field(window, "window_minutes").as_f64();
            let resets = field(window, "resets_at")
                .as_f64()
                .and_then(|at| js::iso(if at < 1e12 { at * 1000.0 } else { at }));
            let label = format!(
                "{}{}",
                name.as_ref()
                    .map_or(String::new(), |name| format!("{name} ")),
                limit_label(minutes, key)
            );
            windows.push(RateLimit {
                key: format!(
                    "{limit_id}:{}",
                    minutes.map_or(key.to_owned(), js::js_number)
                ),
                label,
                used_percent,
                window_minutes: minutes,
                resets_at: resets,
                observed_at: observed_at.to_owned(),
            });
        }
        for window in &windows {
            let previous = self
                .rate_limits
                .iter()
                .find(|limit| limit.key == window.key);
            // A transcript is in order, so a reading is new when usage or the window changes.
            if previous.is_none_or(|previous| {
                previous.used_percent != window.used_percent
                    || previous.resets_at != window.resets_at
            }) {
                self.readings.push(RateLimitReading {
                    label: window.label.clone(),
                    used_percent: window.used_percent,
                    observed_at: observed_at.to_owned(),
                });
            }
        }
        if !windows.is_empty() {
            self.rate_limits
                .retain(|limit| !windows.iter().any(|window| window.key == limit.key));
            self.rate_limits.extend(windows);
        }
    }
}

fn limit_label(minutes: Option<f64>, fallback: &str) -> String {
    match minutes {
        Some(300.0) => "5h limit".to_owned(),
        Some(10_080.0) => "Weekly limit".to_owned(),
        Some(minutes) if minutes != 0.0 && !minutes.is_nan() => {
            format!("{}m limit", js::js_number(minutes))
        }
        _ => format!("{fallback} limit"),
    }
}

struct Item {
    provider_message_id: Option<String>,
    parent_provider_message_id: Option<String>,
    turn_id: Option<String>,
    role: &'static str,
    kind: &'static str,
    text: String,
    tool_name: Option<String>,
    tool_status: Option<String>,
    tool_input_summary: Option<String>,
    tool_output_summary: Option<String>,
    call_id: Option<String>,
}

fn map_role(value: Option<&str>) -> &'static str {
    match value {
        Some("user") => "user",
        Some("assistant") => "assistant",
        Some("system" | "developer") => "system",
        Some("tool") => "tool",
        _ => "unknown",
    }
}

fn some_text(text: String) -> Option<String> {
    Some(text).filter(|text| !text.is_empty())
}

/// `a ?? b ?? c ?? d`.
fn first_present<'a>(payload: &'a Value, keys: &[&str]) -> &'a Value {
    keys.iter()
        .map(|key| field(payload, key))
        .find(|value| !value.is_null())
        .unwrap_or(&Value::Null)
}

fn extract_items(payload: &Value, row_type: &str) -> Vec<Item> {
    let payload_type = string_value(field(payload, "type"));
    let item = |role, kind, text| Item {
        provider_message_id: string_value(field(payload, "message_id"))
            .or_else(|| string_value(field(payload, "id"))),
        parent_provider_message_id: string_value(field(payload, "parent_id")),
        turn_id: string_value(field(payload, "turn_id")),
        role,
        kind,
        text,
        tool_name: None,
        tool_status: None,
        tool_input_summary: None,
        tool_output_summary: None,
        call_id: None,
    };
    let role = field(payload, "role");
    if row_type == "response_item" {
        match payload_type.as_deref() {
            Some("message") => {
                let text = text_from_codex(first_present(
                    payload,
                    &["content", "message", "summary", "text"],
                ));
                if role == "developer" || role == "system" || is_generated_context(payload, &text) {
                    return Vec::new();
                }
                return vec![Item {
                    tool_status: string_value(field(payload, "status")),
                    ..item(map_role(role.as_str()), "message", text)
                }];
            }
            Some(kind @ ("function_call" | "custom_tool_call")) => {
                let base = item("tool", "tool_call", String::new());
                return vec![Item {
                    tool_name: string_value(field(payload, "name"))
                        .or_else(|| string_value(field(payload, "tool_name")))
                        .or_else(|| Some(kind.to_owned())),
                    tool_status: string_value(field(payload, "status")),
                    tool_input_summary: some_text(text_from_codex(or_else(
                        field(payload, "arguments"),
                        field(payload, "input"),
                    ))),
                    call_id: string_value(field(payload, "call_id"))
                        .or_else(|| base.provider_message_id.clone()),
                    ..base
                }];
            }
            Some("function_call_output" | "custom_tool_call_output") => {
                return vec![Item {
                    tool_status: string_value(field(payload, "status"))
                        .or_else(|| Some("completed".to_owned())),
                    tool_output_summary: some_text(text_from_codex(or_else(
                        field(payload, "output"),
                        field(payload, "content"),
                    ))),
                    call_id: string_value(field(payload, "call_id")),
                    ..item("tool", "tool_result", String::new())
                }];
            }
            _ => {}
        }
    }
    if row_type == "event_msg" {
        let role = match payload_type.as_deref() {
            Some("user_message") => "user",
            Some("agent_message") => "assistant",
            _ => return Vec::new(),
        };
        return vec![item(
            role,
            "message",
            text_from_codex(field(payload, "message")),
        )];
    }
    if !["message", "summary", "compacted"].contains(&row_type) && !row_type.contains("tool") {
        return Vec::new();
    }
    let role = map_role(string_value(role).as_deref());
    if role == "system" {
        return Vec::new();
    }
    let tool_name =
        string_value(field(payload, "tool_name")).or_else(|| string_value(field(payload, "name")));
    let text = text_from_codex(first_present(
        payload,
        &["content", "message", "summary", "text"],
    ));
    let kind = if row_type.contains("tool") || tool_name.is_some() {
        "tool_call"
    } else if row_type.contains("summary") {
        "summary"
    } else {
        "message"
    };
    vec![Item {
        tool_name,
        tool_status: string_value(field(payload, "status")),
        tool_input_summary: some_text(text_from_codex(field(payload, "input"))),
        tool_output_summary: some_text(text_from_codex(field(payload, "output"))),
        ..item(role, kind, text)
    }]
}

static AGENTS_WRAPPER: LazyLock<Regex> = LazyLock::new(|| {
    let s = JS_SPACE;
    Regex::new(&format!(
        r"^# AGENTS\.md instructions for [^\n]+\n[\s\S]*</INSTRUCTIONS>(?:[{s}]*<environment_context>[\s\S]*</environment_context>)?[{s}]*$"
    ))
    .expect("a valid pattern")
});
static ENVIRONMENT_WRAPPER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^<environment_context>[\s\S]*</environment_context>[{JS_SPACE}]*$"
    ))
    .expect("a valid pattern")
});

fn is_generated_context(payload: &Value, text: &str) -> bool {
    if field(payload, "role") != "user" {
        return false;
    }
    let kinds = field(
        field(payload, "internal_chat_message_metadata_passthrough"),
        "content_item_kinds",
    );
    if let Some(kinds) = kinds.as_array().filter(|kinds| !kinds.is_empty()) {
        return kinds.iter().all(|kind| {
            kind == "agents_md.instructions" || kind == "environments.environment_context"
        });
    }
    // Older rollouts lack content-kind metadata. Match complete native
    // wrappers, leaving ordinary messages that discuss AGENTS.md intact.
    AGENTS_WRAPPER.is_match(text) || ENVIRONMENT_WRAPPER.is_match(text)
}

fn text_from_codex(value: &Value) -> String {
    let Some(items) = value.as_array() else {
        return text_from_unknown(value);
    };
    items
        .iter()
        .map(|item| {
            if is_object(item) {
                text_from_unknown(first_present(item, &["text", "content", "output", "input"]))
            } else {
                text_from_unknown(item)
            }
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

static IMAGE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"["'`]([^"'`{JS_SPACE}]+\.(?:[pP][nN][gG]|[jJ][pP][eE]?[gG]|[gG][iI][fF]|[wW][eE][bB][pP]))["'`]"#
    ))
    .expect("a valid pattern")
});
static IMAGE_LABEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^<image name=[^>]*?path="([^"]+)""#).expect("a valid pattern"));

/// A pasted image follows an input_text naming its upload path; a viewed
/// image is returned in a tool call's output, and the call's input names its
/// file when it opens images in order, as view_image does.
fn images(
    payload: &Value,
    call_inputs: &mut HashMap<String, String>,
    message_seq: Option<i64>,
    occurred_at: Option<&String>,
    position: Position,
) -> Vec<ParsedMedia> {
    let kind = string_value(field(payload, "type"));
    let call_id = string_value(field(payload, "call_id"));
    if let (Some("function_call" | "custom_tool_call"), Some(call_id)) = (kind.as_deref(), &call_id)
    {
        let input = text_from_unknown(or_else(
            field(payload, "arguments"),
            field(payload, "input"),
        ));
        call_inputs.insert(call_id.clone(), input);
        return Vec::new();
    }
    let name = match kind.as_deref() {
        Some("message") => "content",
        Some("function_call_output" | "custom_tool_call_output") => "output",
        _ => return Vec::new(),
    };
    let role = field(payload, "role");
    let Some(items) = field(payload, name).as_array() else {
        return Vec::new();
    };
    if role == "developer" || role == "system" {
        return Vec::new();
    }
    let media_kind = if kind.as_deref() == Some("message") && role == "user" {
        "pasted"
    } else {
        "viewed"
    };
    let paths: Vec<String> = if media_kind == "viewed" {
        let input = call_inputs
            .get(call_id.as_deref().unwrap_or_default())
            .map_or("", String::as_str);
        IMAGE_PATH
            .captures_iter(input)
            .filter_map(|captures| captures.get(1).map(|m| m.as_str().to_owned()))
            .collect()
    } else {
        Vec::new()
    };
    let mut out = Vec::new();
    let mut label: Option<String> = None;
    for (index, item) in items.iter().enumerate() {
        if !is_object(item) {
            continue;
        }
        let item_type = field(item, "type");
        if item_type == "input_text" {
            label = IMAGE_LABEL
                .captures(&text_from_unknown(field(item, "text")))
                .and_then(|captures| captures.get(1).map(|m| m.as_str().to_owned()));
            continue;
        }
        if item_type != "input_image" {
            continue;
        }
        let fields = MediaFields {
            message_seq,
            kind: media_kind,
            name: if media_kind == "pasted" {
                label.clone()
            } else {
                paths.get(out.len()).cloned()
            },
            occurred_at: occurred_at.cloned(),
            locator: json!({ "type": "jsonl", "offset": position.offset, "length": position.length, "pointer": ["payload", name, index, "image_url"] }),
        };
        if let Some(image) = parsed_image(field(item, "image_url"), &Value::Null, fields) {
            out.push(image);
        }
    }
    out
}

pub(super) fn parse(path: &str) -> std::io::Result<ParsedFile> {
    let mut jsonl = Jsonl::open(path)?;
    let mut warnings = Vec::new();
    let mut conversation_id = basename(path)
        .strip_suffix(".jsonl")
        .unwrap_or(basename(path))
        .to_owned();
    let mut has_session_id = false;
    let mut parent_thread_id = None;
    let mut cwd = None;
    let mut provider_version = None;
    let mut title: Option<String> = None;
    let mut title_truncated: Option<usize> = None;
    let mut seq: i64 = 0;
    let mut started_at = None;
    let mut updated_at = None;
    let mut messages: Vec<ParsedMessage> = Vec::new();
    // Modern rollouts mirror chat in event_msg, sometimes without block
    // separators. The response transcript is read once; event-only legacy
    // transcripts are kept.
    let mut has_response_messages = false;
    let mut buffered_events = 0;
    let mut is_event: Vec<bool> = Vec::new();
    let mut explicit_id: Vec<bool> = Vec::new();
    let mut usage = UsageReader::default();
    // Tool calls carry no turn_id; the turn_context before them names the turn.
    let mut current_turn: Option<String> = None;
    let mut media: Vec<ParsedMedia> = Vec::new();
    let mut call_inputs = HashMap::new();

    while let Some(row) = jsonl.next_record()? {
        if !is_object(&row) {
            warnings.push("skipped non-object record".to_owned());
            continue;
        }
        let payload = if is_object(field(&row, "payload")) {
            field(&row, "payload")
        } else {
            &row
        };
        let row_type = string_value(field(&row, "type"))
            .or_else(|| string_value(field(payload, "type")))
            .unwrap_or_else(|| "event".to_owned());
        if field(&row, "type") == "response_item"
            && field(field(&row, "payload"), "type") == "message"
        {
            has_response_messages = true;
        }
        // A subagent or reviewer rollout opens with its own session_meta, then
        // repeats its parent's. Only the first names this file's thread.
        if row_type == "session_meta"
            && !has_session_id
            && let Some(id) = string_value(field(payload, "id"))
        {
            conversation_id = id;
            parent_thread_id = string_value(field(payload, "parent_thread_id"));
            has_session_id = true;
        }
        if cwd.is_none() {
            cwd = string_value(field(payload, "cwd"));
        }
        if provider_version.is_none() {
            provider_version = string_value(field(payload, "cli_version"));
        }
        let created_at = js::iso_from_string(field(&row, "timestamp"))
            .or_else(|| js::iso_from_string(field(payload, "timestamp")));
        if started_at.is_none() {
            started_at.clone_from(&created_at);
        }
        if created_at.is_some() {
            updated_at.clone_from(&created_at);
        }
        usage.read(&row_type, payload, created_at.as_ref());
        if row_type == "turn_context"
            && let Some(turn) = string_value(field(payload, "turn_id"))
        {
            current_turn = Some(turn);
        }

        let row_seq = seq;
        let token_count = field(payload, "tokens")
            .as_f64()
            .filter(|n| n.is_finite())
            .map(|n| n as i64);
        for item in extract_items(payload, &row_type) {
            if row_type == "event_msg" && has_response_messages {
                continue;
            }
            if item.text.is_empty()
                && item.tool_name.is_none()
                && item.tool_input_summary.is_none()
                && item.tool_output_summary.is_none()
            {
                continue;
            }
            if row_type == "event_msg" {
                buffered_events += 1;
            }
            if title.is_none()
                && item.role == "user"
                && item.kind == "message"
                && !item.text.is_empty()
            {
                let (line, truncated) = first_line(&item.text);
                title = Some(line);
                title_truncated = truncated;
            }
            is_event.push(row_type == "event_msg");
            explicit_id.push(item.provider_message_id.is_some());
            messages.push(ParsedMessage {
                provider_message_id: Some(
                    item.provider_message_id
                        .unwrap_or_else(|| format!("{conversation_id}:{seq}")),
                ),
                parent_provider_message_id: item.parent_provider_message_id,
                turn_id: item.turn_id.or_else(|| current_turn.clone()),
                seq,
                role: item.role,
                kind: item.kind,
                text: item.text,
                tool_name: item.tool_name,
                tool_status: item.tool_status,
                tool_input_summary: item.tool_input_summary,
                tool_output_summary: item.tool_output_summary,
                provider_created_at: created_at.clone(),
                token_count,
                metadata: json!({
                    "type": row_type,
                    "payloadType": string_value(field(payload, "type")),
                    "callId": item.call_id,
                    "source": "codex-jsonl",
                }),
            });
            seq += 1;
        }
        if row_type == "response_item" {
            let message_seq = if seq > row_seq {
                Some(row_seq)
            } else if seq > 0 {
                Some(seq - 1)
            } else {
                None
            };
            media.extend(images(
                payload,
                &mut call_inputs,
                message_seq,
                created_at.as_ref(),
                jsonl.position,
            ));
        }
    }

    // Event messages read before the first response message in a modern
    // rollout are dropped, renumbering what is left.
    if has_response_messages && buffered_events > 0 {
        let mut seq_map = HashMap::new();
        let mut kept = Vec::new();
        title = None;
        title_truncated = None;
        for (index, message) in std::mem::take(&mut messages).into_iter().enumerate() {
            if is_event[index] {
                continue;
            }
            let next = kept.len() as i64;
            seq_map.insert(message.seq, next);
            if title.is_none()
                && message.role == "user"
                && message.kind == "message"
                && !message.text.is_empty()
            {
                let (line, truncated) = first_line(&message.text);
                title = Some(line);
                title_truncated = truncated;
            }
            let provider_message_id = if explicit_id[index] {
                message.provider_message_id.clone()
            } else {
                Some(format!("{conversation_id}:{next}"))
            };
            kept.push(ParsedMessage {
                seq: next,
                provider_message_id,
                ..message
            });
        }
        messages = kept;
        for item in &mut media {
            let Some(seq) = item.message_seq else {
                continue;
            };
            item.message_seq = seq_map.get(&seq).copied().or_else(|| {
                (0..seq)
                    .rev()
                    .find_map(|candidate| seq_map.get(&candidate).copied())
            });
        }
    }

    let parse_warnings = std::mem::take(&mut jsonl.warnings);
    let clean = parse_warnings.is_empty() && !jsonl.partial_trailing_line;
    warnings.extend(parse_warnings);
    if jsonl.partial_trailing_line {
        warnings.push("partial trailing JSONL line; will retry on a later import".to_owned());
    }
    if messages.is_empty() {
        warnings.push("no supported Codex conversation messages found".to_owned());
    }
    let keep = !messages.is_empty() || (has_session_id && clean);
    let mut metadata = json!({ "source": "codex-jsonl" });
    if let Some(parent) = parent_thread_id {
        metadata["parentThreadId"] = json!(parent);
    }
    let skills = skill_uses(
        &messages,
        &SkillOptions {
            skill_file_reads: true,
            ..SkillOptions::default()
        },
    );
    let conversation = ParsedConversation {
        provider: Provider::Codex,
        provider_conversation_id: conversation_id,
        title,
        title_truncated,
        cwd,
        provider_version,
        started_at,
        ended_at: updated_at.clone(),
        updated_at,
        status: if jsonl.partial_trailing_line {
            "active"
        } else {
            "imported"
        },
        source_path: path.to_owned(),
        metadata,
        messages,
        usage: usage.usage,
        rate_limits: usage.rate_limits,
        rate_limit_readings: usage.readings,
        skills,
        media,
    };
    Ok(ParsedFile {
        provider: Provider::Codex,
        source_path: path.to_owned(),
        source_kind: "jsonl",
        parser_version: PARSER_VERSION,
        warnings,
        conversations: if keep { vec![conversation] } else { Vec::new() },
    })
}
