//! Claude Code transcripts: `~/.claude/projects/<dir>/<session>.jsonl`,
//! with subagents in `<session>/subagents/`, read for usage and skills only.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use super::{
    Fingerprint, Jsonl, MediaFields, ParsedConversation, ParsedFile, ParsedMedia, ParsedMessage,
    ParsedUsage, Position, SkillUse, basename, digest_json, field, file_fingerprint, file_mtime_ms,
    first_line, is_object, non_negative, or_else, parsed_image, path_string, string_value,
    text_from_unknown, text_or_none, truthy, walk_files,
};
use crate::js;
use crate::read::Provider;

pub(super) const PARSER_VERSION: &str = "claude-jsonl-v15";

pub(crate) const QUIET_REPLY: &str = "NO_REPLY";
const QUIET_DIGEST_INSTRUCTION: &str = "\n\nIf this routine notification needs no action or user-facing reply, respond with exactly NO_REPLY and do not call tools. Otherwise respond normally.";

pub(super) fn default_path(home: &Path, env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    env("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| home.join(".claude"), PathBuf::from)
        .join("projects")
}

/// Subagent transcripts reuse the parent's sessionId, so importing them
/// would replace the parent conversation.
fn is_conversation_file(path: &str) -> bool {
    path.ends_with(".jsonl")
        && !path.ends_with("history.jsonl")
        && Path::new(path)
            .parent()
            .and_then(Path::file_name)
            .is_none_or(|name| name != "subagents")
}

pub(super) fn discover(source: &str) -> Vec<String> {
    walk_files(source, &is_conversation_file)
}

/// A session also changes when only its subagents write, since their usage
/// is read with it.
pub(super) fn discover_since(source: &str, since_ms: i64, force: &[String]) -> Vec<String> {
    let forced: HashSet<String> = force
        .iter()
        .map(|path| {
            if is_conversation_file(path) {
                path.clone()
            } else {
                subagent_parent(path)
            }
        })
        .collect();
    walk_files(source, &|path| {
        (is_conversation_file(path)
            && (file_mtime_ms(path) >= since_ms
                || subagent_files(path)
                    .iter()
                    .any(|child| file_mtime_ms(child) >= since_ms)))
            || forced.contains(path)
    })
}

fn subagent_files(path: &str) -> Vec<String> {
    let directory = Path::new(path.strip_suffix(".jsonl").unwrap_or(path)).join("subagents");
    let Ok(entries) = fs::read_dir(&directory) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.ends_with(".jsonl"))
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| path_string(&directory.join(name)))
        .collect()
}

fn subagent_parent(path: &str) -> String {
    let parent = Path::new(path)
        .parent()
        .and_then(Path::parent)
        .unwrap_or(Path::new(""));
    format!("{}.jsonl", path_string(parent))
}

pub(super) fn with_subagents(path: &str) -> Vec<String> {
    let mut paths = vec![path.to_owned()];
    paths.extend(subagent_files(path));
    paths
}

pub(super) fn fingerprint(path: &str) -> std::io::Result<Fingerprint> {
    let parent = file_fingerprint(path)?;
    let children = subagent_files(path)
        .iter()
        .map(|child| file_fingerprint(child))
        .collect::<std::io::Result<Vec<_>>>()?;
    if children.is_empty() {
        return Ok(parent);
    }
    let files: Vec<Value> = std::iter::once(&parent)
        .chain(&children)
        .flat_map(|fingerprint| {
            fingerprint.metadata["files"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .collect();
    let metadata = json!({ "files": files });
    let mtime = children
        .iter()
        .map(|child| child.mtime_ms.unwrap_or(0))
        .fold(parent.mtime_ms.unwrap_or(0), i64::max);
    Ok(Fingerprint {
        mtime_ms: Some(mtime),
        digest: digest_json(&metadata),
        metadata,
        ..parent
    })
}

fn is_quiet_reply(directory: Option<&Path>, session: &str, message: &str) -> bool {
    let valid = |id: &str| {
        (1..=128).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    directory.is_some_and(|directory| {
        valid(session) && valid(message) && directory.join(session).join(message).exists()
    })
}

/// Usage keyed by response; a response written as several rows repeats its
/// usage, and the last copy wins in the first copy's place.
#[derive(Default)]
struct UsageRows {
    keys: HashMap<String, usize>,
    rows: Vec<ParsedUsage>,
}

impl UsageRows {
    fn set(&mut self, key: String, entry: ParsedUsage) {
        match self.keys.get(&key) {
            Some(&at) => self.rows[at] = entry,
            None => {
                self.keys.insert(key, self.rows.len());
                self.rows.push(entry);
            }
        }
    }
}

fn collect_usage(row: &Value, usage: &mut UsageRows, subagent: bool) {
    let message = field(row, "message");
    if field(row, "type") != "assistant" || !is_object(message) {
        return;
    }
    let tokens = field(message, "usage");
    let model = string_value(field(message, "model"));
    if !is_object(tokens) || model.as_deref() == Some("<synthetic>") {
        return;
    }
    let entry = ParsedUsage {
        model,
        occurred_at: js::iso_from_string(field(row, "timestamp")),
        input_tokens: non_negative(field(tokens, "input_tokens")),
        cache_read_tokens: non_negative(field(tokens, "cache_read_input_tokens")),
        cache_write_tokens: non_negative(field(tokens, "cache_creation_input_tokens")),
        cache_write_1h_tokens: non_negative(field(
            field(tokens, "cache_creation"),
            "ephemeral_1h_input_tokens",
        )),
        output_tokens: non_negative(field(tokens, "output_tokens")),
        reasoning_tokens: non_negative(field(
            field(tokens, "output_tokens_details"),
            "thinking_tokens",
        )),
        cost_usd: None,
        subagent,
        claude_session_id: None,
    };
    if entry.input_tokens + entry.cache_read_tokens + entry.cache_write_tokens + entry.output_tokens
        == 0
    {
        return;
    }
    let key = string_value(field(message, "id"))
        .or_else(|| string_value(field(row, "requestId")))
        .or_else(|| string_value(field(row, "uuid")))
        .unwrap_or_else(|| usage.rows.len().to_string());
    usage.set(key, entry);
}

/// Claude Code loads a skill's instructions as a meta row, whether the agent
/// called the Skill tool or the user typed its slash command.
fn collect_skill(row: &Value, skills: &mut Vec<SkillUse>, subagent: bool) {
    let message = field(row, "message");
    if field(row, "isMeta") != &Value::Bool(true) || !is_object(message) {
        return;
    }
    let text = text_from_unknown(field(message, "content"));
    let directory = text
        .split(['\n', '\r', '\u{2028}', '\u{2029}'])
        .find_map(|line| {
            line.strip_prefix("Base directory for this skill: ")
                .filter(|rest| !rest.is_empty())
        });
    if let Some(directory) = directory {
        skills.push(SkillUse {
            name: basename(js::trim(directory)).to_owned(),
            invoked_by: if truthy(field(row, "sourceToolUseID")) {
                "agent"
            } else {
                "user"
            },
            occurred_at: js::iso_from_string(field(row, "timestamp")),
            subagent,
        });
    }
}

struct Item {
    index: usize,
    role: Option<&'static str>,
    kind: &'static str,
    content_type: Option<String>,
    text: String,
    tool_name: Option<String>,
    tool_status: Option<String>,
    tool_input_summary: Option<String>,
    tool_output_summary: Option<String>,
    tool_use_id: Option<String>,
}

impl Item {
    fn message(index: usize, content_type: Option<&str>, text: String) -> Self {
        Self {
            index,
            role: None,
            kind: "message",
            content_type: content_type.map(str::to_owned),
            text,
            tool_name: None,
            tool_status: None,
            tool_input_summary: None,
            tool_output_summary: None,
            tool_use_id: None,
        }
    }
}

fn is_image_block(value: &Value) -> bool {
    field(value, "type") == "image"
}

fn extract_content(
    content: &Value,
    row_type: &str,
    row: &Value,
    tool_names: &mut HashMap<String, String>,
) -> Vec<Item> {
    let single = [content.clone()];
    let blocks = content.as_array().map_or(&single[..], Vec::as_slice);
    let mut out = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        if let Value::String(text) = block {
            if !js::trim(text).is_empty() {
                out.push(Item::message(index, None, text.clone()));
            }
            continue;
        }
        if !is_object(block) {
            continue;
        }
        let content_type = string_value(field(block, "type"));
        match content_type.as_deref() {
            Some("redacted_thinking") => {}
            Some("thinking") => {
                let thinking = string_value(field(block, "thinking")).unwrap_or_default();
                if !js::trim(&thinking).is_empty() {
                    out.push(Item::message(index, Some("thinking"), thinking));
                }
            }
            Some("text") => {
                let text = text_from_unknown(field(block, "text"));
                if !js::trim(&text).is_empty() {
                    out.push(Item::message(index, Some("text"), text));
                }
            }
            Some("tool_use") => {
                let tool_use_id = string_value(field(block, "id"));
                let tool_name = string_value(field(block, "name"));
                if let (Some(id), Some(name)) = (&tool_use_id, &tool_name) {
                    tool_names.insert(id.clone(), name.clone());
                }
                out.push(Item {
                    role: Some("tool"),
                    kind: "tool_call",
                    tool_name,
                    tool_input_summary: text_or_none(field(block, "input")),
                    tool_use_id,
                    ..Item::message(index, Some("tool_use"), String::new())
                });
            }
            Some("tool_result") => {
                let tool_use_id = string_value(field(block, "tool_use_id"));
                // Image blocks are indexed as media; as text they are only base64.
                let parts = match field(block, "content") {
                    Value::Array(parts) => parts.clone(),
                    other => vec![other.clone()],
                };
                let images = parts.iter().filter(|part| is_image_block(part)).count();
                let text = Value::Array(
                    parts
                        .into_iter()
                        .filter(|part| !is_image_block(part))
                        .collect(),
                );
                let output = text_or_none(&text).or_else(|| match images {
                    0 => None,
                    1 => Some("[Image]".to_owned()),
                    n => Some(format!("[{n} images]")),
                });
                let error = field(block, "is_error") == &Value::Bool(true);
                if output.is_none() && !error {
                    continue;
                }
                out.push(Item {
                    role: Some("tool"),
                    kind: "tool_result",
                    tool_name: tool_use_id
                        .as_ref()
                        .and_then(|id| tool_names.get(id).cloned()),
                    tool_status: Some(if error { "error" } else { "completed" }.to_owned()),
                    tool_output_summary: output,
                    tool_use_id,
                    ..Item::message(index, Some("tool_result"), String::new())
                });
            }
            _ => {
                let value = or_else(
                    or_else(field(block, "text"), field(block, "content")),
                    field(block, "summary"),
                );
                let text = text_from_unknown(value);
                if !js::trim(&text).is_empty() {
                    out.push(Item::message(index, content_type.as_deref(), text));
                }
            }
        }
    }
    if !out.is_empty() {
        return out;
    }
    let tool_name =
        string_value(field(row, "toolName")).or_else(|| string_value(field(row, "name")));
    if row_type.contains("tool") || tool_name.is_some() {
        return vec![Item {
            role: Some("tool"),
            kind: if truthy(field(row, "output")) {
                "tool_result"
            } else {
                "tool_call"
            },
            tool_name,
            tool_status: string_value(field(row, "status")),
            tool_input_summary: text_or_none(field(row, "input")),
            tool_output_summary: text_or_none(field(row, "output")),
            ..Item::message(0, Some(row_type), String::new())
        }];
    }
    Vec::new()
}

/// Pasted images sit in a user message's content; a Read of an image file
/// returns it inside the tool_result. Pointers are relative to the row.
fn images(
    content: &Value,
    read_paths: &mut HashMap<String, String>,
    message_seq: Option<i64>,
    occurred_at: Option<&String>,
    position: Position,
) -> Vec<ParsedMedia> {
    let Some(blocks) = content.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut add = |block: &Value, pointer: Vec<Value>, kind: &'static str, name: Option<String>| {
        if !is_image_block(block) {
            return;
        }
        let source = field(block, "source");
        if !is_object(source) || field(source, "type") != "base64" {
            return;
        }
        let mut full = vec![json!("message"), json!("content")];
        full.extend(pointer);
        full.extend([json!("source"), json!("data")]);
        let fields = MediaFields {
            message_seq,
            kind,
            name,
            occurred_at: occurred_at.cloned(),
            locator: json!({ "type": "jsonl", "offset": position.offset, "length": position.length, "pointer": full }),
        };
        if let Some(image) =
            parsed_image(field(source, "data"), field(source, "media_type"), fields)
        {
            out.push(image);
        }
    };
    for (index, block) in blocks.iter().enumerate() {
        if !is_object(block) {
            continue;
        }
        let kind = field(block, "type");
        if kind == "tool_use" && is_object(field(block, "input")) {
            if let (Some(id), Some(path)) = (
                string_value(field(block, "id")),
                string_value(field(field(block, "input"), "file_path")),
            ) {
                read_paths.insert(id, path);
            }
            continue;
        }
        if let ("tool_result", Value::Array(parts)) =
            (kind.as_str().unwrap_or_default(), field(block, "content"))
        {
            let name = read_paths
                .get(&string_value(field(block, "tool_use_id")).unwrap_or_default())
                .cloned();
            for (part_index, part) in parts.iter().enumerate() {
                add(
                    part,
                    vec![json!(index), json!("content"), json!(part_index)],
                    "viewed",
                    name.clone(),
                );
            }
            continue;
        }
        add(block, vec![json!(index)], "pasted", None);
    }
    out
}

static TAGS: LazyLock<HashMap<&'static str, Regex>> = LazyLock::new(|| {
    [
        "command-name",
        "command-args",
        "local-command-stdout",
        "local-command-stderr",
    ]
    .into_iter()
    .filter_map(|name| {
        Some((
            name,
            Regex::new(&format!(r"<{name}>([\s\S]*?)</{name}>")).ok()?,
        ))
    })
    .collect()
});

enum Command {
    None,
    Empty,
    Item(Box<Item>),
}

/// Claude Code records a slash command and its output as tagged user rows.
/// The command reads as the user typed it and the output as the agent's
/// text; an empty result is dropped.
fn local_command(content: &Value) -> Command {
    let raw = match content {
        Value::String(text) => text.clone(),
        Value::Array(items) if items.len() == 1 => text_from_unknown(&items[0]),
        _ => String::new(),
    };
    let text = js::trim(&raw);
    if !text.starts_with("<command-") && !text.starts_with("<local-command-") {
        return Command::None;
    }
    let tag = |name: &str| {
        TAGS.get(name)
            .and_then(|regex| regex.captures(text))
            .and_then(|captures| captures.get(1))
            .map_or(String::new(), |m| js::trim(m.as_str()).to_owned())
    };
    let name = tag("command-name");
    if !name.is_empty() {
        let args = tag("command-args");
        let text = if args.is_empty() {
            name
        } else {
            format!("{name} {args}")
        };
        return Command::Item(Box::new(Item {
            role: Some("user"),
            ..Item::message(0, Some("command"), text)
        }));
    }
    let output: Vec<String> = [tag("local-command-stdout"), tag("local-command-stderr")]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    if output.is_empty() {
        return Command::Empty;
    }
    Command::Item(Box::new(Item {
        role: Some("assistant"),
        ..Item::message(0, Some("command_output"), output.join("\n"))
    }))
}

fn map_role(value: Option<&str>) -> &'static str {
    match value {
        Some("user") => "user",
        Some("assistant") => "assistant",
        Some("system") => "system",
        Some("tool") => "tool",
        _ => "unknown",
    }
}

/// A prompt sent while Claude is working is delivered into the running turn
/// and recorded only as a queued command.
fn queued_prompt(row: &Value) -> Option<(Value, Option<String>)> {
    let attachment = field(row, "attachment");
    if field(attachment, "type") != "queued_command" || field(attachment, "commandMode") != "prompt"
    {
        return None;
    }
    Some((
        field(attachment, "prompt").clone(),
        string_value(field(attachment, "source_uuid")),
    ))
}

pub(super) fn parse(path: &str, quiet_replies: Option<&Path>) -> std::io::Result<ParsedFile> {
    let mut jsonl = Jsonl::open(path)?;
    let mut warnings = Vec::new();
    let mut messages: Vec<ParsedMessage> = Vec::new();
    let mut conversation_id = basename(path)
        .strip_suffix(".jsonl")
        .unwrap_or(basename(path))
        .to_owned();
    let mut has_session_id = false;
    let mut cwd = None;
    let mut provider_version = None;
    let mut title: Option<String> = None;
    let mut title_truncated: Option<usize> = None;
    let mut seq: i64 = 0;
    let mut started_at = None;
    let mut updated_at = None;
    let mut tool_names = HashMap::new();
    let mut usage = UsageRows::default();
    let mut seen = HashSet::new();
    let mut skills = Vec::new();
    let mut media = Vec::new();
    // The file each Read call opened, to name the image it returned.
    let mut read_paths = HashMap::new();

    while let Some(row) = jsonl.next_record()? {
        if !is_object(&row) {
            warnings.push("skipped non-object record".to_owned());
            continue;
        }
        collect_usage(&row, &mut usage, false);
        if let Some(session) = string_value(field(&row, "sessionId")) {
            conversation_id = session;
            has_session_id = true;
        }
        // Claude Code re-appends the whole chain under the same uuids when a
        // session moves into a worktree; the first copy is already in order.
        if let Some(uuid) = string_value(field(&row, "uuid"))
            && !seen.insert(uuid)
        {
            continue;
        }
        collect_skill(&row, &mut skills, false);
        if cwd.is_none() {
            cwd = string_value(field(&row, "cwd"));
        }
        if provider_version.is_none() {
            provider_version = string_value(field(&row, "version"));
        }
        let created_at = js::iso_from_string(field(&row, "timestamp"));
        if started_at.is_none() {
            started_at.clone_from(&created_at);
        }
        if created_at.is_some() {
            updated_at.clone_from(&created_at);
        }

        // A queued prompt's source ID is the prompt's own, so a user row with
        // that ID, before or after it, is the same prompt.
        let queued = queued_prompt(&row);
        if let Some((_, Some(source))) = &queued
            && !seen.insert(source.clone())
        {
            continue;
        }
        let row_type = if queued.is_some() {
            "user".to_owned()
        } else {
            string_value(field(&row, "type")).unwrap_or_else(|| "event".to_owned())
        };
        // Only user and assistant rows are the conversation: queue echoes,
        // attachments, meta rows and compaction summaries are not.
        if queued.is_none()
            && ((row_type != "user" && row_type != "assistant")
                || truthy(field(&row, "attachment"))
                || field(&row, "isMeta") == &Value::Bool(true)
                || field(&row, "isCompactSummary") == &Value::Bool(true))
        {
            continue;
        }
        let message = match &queued {
            Some((content, _)) => json!({ "role": "user", "content": content }),
            None if is_object(field(&row, "message")) => field(&row, "message").clone(),
            None => Value::Null,
        };
        let role = map_role(
            string_value(field(&message, "role"))
                .or_else(|| string_value(field(&row, "role")))
                .as_deref(),
        );
        let content = or_else(field(&message, "content"), field(&row, "content"));
        let command = if row_type == "user" {
            local_command(content)
        } else {
            Command::None
        };
        let (extracted, is_command) = match command {
            Command::Empty => continue,
            Command::Item(item) => (vec![*item], true),
            Command::None => (
                extract_content(content, &row_type, &row, &mut tool_names),
                false,
            ),
        };
        let row_seq = seq;
        let row_id = queued
            .as_ref()
            .and_then(|(_, source)| source.clone())
            .or_else(|| string_value(field(&row, "uuid")))
            .or_else(|| string_value(field(&row, "messageId")))
            .unwrap_or_else(|| format!("{conversation_id}:{seq}"));
        let native_message_id = if row_type == "assistant" {
            string_value(field(&message, "id"))
        } else {
            None
        };
        let parent = string_value(field(&row, "parentUuid"));
        let turn = string_value(field(&row, "promptId"));
        let sidechain = or_else(field(&row, "isSidechain"), &Value::Null).clone();
        let several = extracted.len() > 1;
        for item in extracted {
            let item_role = item.role.unwrap_or(role);
            let mut text = item.text;
            if item.kind == "message"
                && item_role == "assistant"
                && text == QUIET_REPLY
                && native_message_id
                    .as_deref()
                    .is_some_and(|id| is_quiet_reply(quiet_replies, &conversation_id, id))
            {
                continue;
            }
            if item_role == "user"
                && text.ends_with(QUIET_DIGEST_INSTRUCTION)
                && is_quiet_reply(quiet_replies, &conversation_id, &format!("prompt_{row_id}"))
            {
                text.truncate(text.len() - QUIET_DIGEST_INSTRUCTION.len());
            }
            if item.kind.contains("tool")
                && text.is_empty()
                && item.tool_name.as_deref().is_none_or(str::is_empty)
                && item.tool_input_summary.is_none()
                && item.tool_output_summary.is_none()
            {
                continue;
            }
            if title.is_none()
                && item_role == "user"
                && item.kind == "message"
                && !text.is_empty()
                && !is_command
            {
                let (line, truncated) = first_line(&text);
                title = Some(line);
                title_truncated = truncated;
            }
            let mut metadata = Map::new();
            let content_type = item.content_type.clone().map_or(Value::Null, Value::String);
            metadata.insert(
                "type".to_owned(),
                json!(if item.content_type.as_deref() == Some("thinking") {
                    "reasoning"
                } else {
                    row_type.as_str()
                }),
            );
            metadata.insert("contentType".to_owned(), content_type);
            metadata.insert("isSidechain".to_owned(), sidechain.clone());
            metadata.insert(
                "toolUseId".to_owned(),
                item.tool_use_id.clone().map_or(Value::Null, Value::String),
            );
            metadata.insert("source".to_owned(), json!("claude-jsonl"));
            if let (Some(id), true) = (&native_message_id, text == QUIET_REPLY) {
                metadata.insert("nativeMessageId".to_owned(), json!(id));
            }
            if queued.is_some() {
                metadata.insert("queued".to_owned(), json!(true));
            }
            messages.push(ParsedMessage {
                provider_message_id: Some(if several {
                    format!("{row_id}:{}", item.index)
                } else {
                    row_id.clone()
                }),
                parent_provider_message_id: parent.clone(),
                turn_id: turn.clone(),
                seq,
                role: item_role,
                kind: item.kind,
                text,
                tool_name: item.tool_name,
                tool_status: item.tool_status,
                tool_input_summary: item.tool_input_summary,
                tool_output_summary: item.tool_output_summary,
                provider_created_at: created_at.clone(),
                token_count: None,
                metadata: Value::Object(metadata),
            });
            seq += 1;
        }
        let message_seq = if seq > row_seq {
            Some(row_seq)
        } else if seq > 0 {
            Some(seq - 1)
        } else {
            None
        };
        let mut row_media = images(
            field(&message, "content"),
            &mut read_paths,
            message_seq,
            created_at.as_ref(),
            jsonl.position,
        );
        if seq == row_seq
            && row_type == "user"
            && row_media.iter().any(|item| item.kind == "pasted")
        {
            let mut metadata = Map::new();
            metadata.insert("type".to_owned(), json!(row_type));
            metadata.insert("contentType".to_owned(), json!("image"));
            metadata.insert("isSidechain".to_owned(), sidechain);
            metadata.insert("toolUseId".to_owned(), Value::Null);
            metadata.insert("source".to_owned(), json!("claude-jsonl"));
            if queued.is_some() {
                metadata.insert("queued".to_owned(), json!(true));
            }
            messages.push(ParsedMessage {
                provider_message_id: Some(row_id),
                parent_provider_message_id: parent,
                turn_id: turn,
                seq,
                provider_created_at: created_at,
                metadata: Value::Object(metadata),
                ..ParsedMessage::new("user", "message", String::new())
            });
            for item in &mut row_media {
                item.message_seq = Some(seq);
            }
            seq += 1;
        }
        media.extend(row_media);
    }

    let parse_warnings = std::mem::take(&mut jsonl.warnings);
    let clean = parse_warnings.is_empty() && !jsonl.partial_trailing_line;
    warnings.extend(parse_warnings);
    if jsonl.partial_trailing_line {
        warnings.push("partial trailing JSONL line; will retry on a later import".to_owned());
    }
    if messages.is_empty() {
        warnings.push("no supported Claude conversation messages found".to_owned());
    }
    let keep = !messages.is_empty() || (clean && has_session_id);
    let (usage, skills) = subagent_activity(path, usage, skills);
    let conversation = ParsedConversation {
        provider: Provider::Claude,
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
        metadata: json!({ "source": "claude-jsonl", "relativePath": path }),
        messages,
        usage,
        rate_limits: Vec::new(),
        rate_limit_readings: Vec::new(),
        skills,
        media,
    };
    Ok(ParsedFile {
        provider: Provider::Claude,
        source_path: path.to_owned(),
        source_kind: "jsonl",
        parser_version: PARSER_VERSION,
        warnings,
        // Kept without messages when the file is clean, so a re-import clears
        // old guidance without deleting native resume links.
        conversations: if keep { vec![conversation] } else { Vec::new() },
    })
}

/// Subagents bill against the same account but are not imported as
/// conversations, so only their usage and skills are read.
fn subagent_activity(
    path: &str,
    mut usage: UsageRows,
    mut skills: Vec<SkillUse>,
) -> (Vec<ParsedUsage>, Vec<SkillUse>) {
    let mut child_usage = UsageRows::default();
    let mut child_skills = Vec::new();
    for child in subagent_files(path) {
        let Ok(mut jsonl) = Jsonl::open(&child) else {
            continue;
        };
        // A subagent file can vanish mid-read; its activity returns on the next import.
        while let Ok(Some(record)) = jsonl.next_record() {
            if is_object(&record) {
                collect_usage(&record, &mut child_usage, true);
                collect_skill(&record, &mut child_skills, true);
            }
        }
    }
    usage.rows.extend(child_usage.rows);
    skills.extend(child_skills);
    (usage.rows, skills)
}
