//! Agent-facing text for a conversation, from the TypeScript
//! `ConversationText`. Snapshot rows and older native pages are reduced to
//! one row shape, so readers never see snapshot metadata such as the command
//! catalogue.
//!
//! A tool row's summary line follows the TypeScript transcript projection
//! (`buildTranscriptTool`): its input's description, else the shell command,
//! else the family's target (the file, pattern, URL, MCP tool and so on),
//! with its status when it is not plainly done.

use patterm_protocol::conversation::{Message, MessageKind, NoticeLevel, Role, Snapshot, Tool};
use serde_json::{Map, Value};

const TOOL_DETAIL_CHARS: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub role: &'static str,
    pub kind: &'static str,
    pub title: Option<String>,
    /// Tools: a one-line input summary and status. The output is `text`.
    pub detail: Option<String>,
    pub text: String,
    pub level: Option<&'static str>,
}

/// Top-level rows, oldest first. Subagent rows nest under their tool call
/// and are left out.
pub fn rows(messages: &[Message]) -> Vec<Row> {
    messages
        .iter()
        .filter(|message| message.parent_id.as_deref().is_none_or(str::is_empty))
        .map(row)
        .collect()
}

/// Imported history rows, as the TypeScript history view maps them. Tool
/// results keep their output in the summary field, and importers mark
/// reasoning in metadata.
pub fn history_rows(messages: &[patterm_history::Message]) -> Vec<Row> {
    messages
        .iter()
        .map(|message| {
            let tool = matches!(message.kind.as_str(), "tool_call" | "tool_result")
                || message.role == "tool";
            let metadata = &message.metadata.0;
            let reasoning = !tool
                && (metadata.get("type").and_then(Value::as_str) == Some("reasoning")
                    || metadata.get("contentType").and_then(Value::as_str) == Some("thinking"));
            let kind = if tool {
                "tool"
            } else if reasoning {
                "reasoning"
            } else if matches!(message.kind.as_str(), "summary" | "event")
                || message.role == "system"
            {
                "notice"
            } else {
                "text"
            };
            let detail = tool
                .then(|| {
                    tool_detail(
                        message.tool_input_summary.as_deref(),
                        message.tool_status.as_deref().unwrap_or_default(),
                    )
                })
                .filter(|detail| !detail.is_empty());
            let title = tool
                .then(|| message.tool_name.clone())
                .flatten()
                .filter(|title| !title.is_empty());
            let text = if tool {
                [
                    Some(message.text.as_str()),
                    message.tool_output_summary.as_deref(),
                ]
                .into_iter()
                .flatten()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
            } else {
                message.text.clone()
            };
            Row {
                id: message.id.clone(),
                role: if message.role == "user" {
                    "user"
                } else {
                    "assistant"
                },
                kind,
                title,
                detail,
                text,
                level: None,
            }
        })
        .collect()
}

fn row(message: &Message) -> Row {
    let kind = match message.kind {
        MessageKind::Text => "text",
        MessageKind::Tool => "tool",
        MessageKind::Reasoning => "reasoning",
        MessageKind::Notice => "notice",
    };
    let summary = message
        .tool
        .as_ref()
        .map(|tool| ToolSummary::of(tool, !message.text.is_empty()));
    // The native name says which tool ran; the family title is a fallback.
    let title = message
        .title
        .clone()
        .filter(|title| !title.is_empty())
        .or_else(|| {
            message
                .tool
                .as_ref()
                .map(|tool| tool.name.clone())
                .filter(|name| !name.is_empty())
        })
        .or_else(|| summary.as_ref().map(|summary| summary.title.to_owned()));
    let detail = summary
        .map(|summary| {
            let line = summary
                .line
                .filter(|line| Some(line.as_str()) != title.as_deref());
            tool_detail(line.as_deref(), summary.status)
        })
        .filter(|detail| !detail.is_empty());
    let text = if message.kind == MessageKind::Text {
        with_attachments(&message.text, &message.attachments)
    } else {
        message.text.clone()
    };
    Row {
        id: message.id.clone(),
        role: match message.role {
            Role::User => "user",
            Role::Assistant => "assistant",
        },
        kind,
        title,
        detail,
        text,
        level: (message.kind == MessageKind::Notice).then(|| {
            match message.level.unwrap_or_default() {
                NoticeLevel::Info => "info",
                NoticeLevel::Warning => "warning",
                NoticeLevel::Error => "error",
            }
        }),
    }
}

/// A row's readable body: tools show their summary line, then their output.
pub fn body(row: &Row) -> String {
    let text = row.text.trim();
    if row.kind != "tool" {
        return text.to_owned();
    }
    [row.detail.as_deref().unwrap_or_default(), text]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn render(row: &Row) -> String {
    let label = match row.kind {
        "tool" => match &row.title {
            Some(title) if !title.is_empty() => format!("tool {title}"),
            _ => "tool".to_owned(),
        },
        "notice" => match row.level {
            Some(level) => format!("notice {level}"),
            None => "notice".to_owned(),
        },
        "reasoning" => "reasoning".to_owned(),
        _ => row.role.to_owned(),
    };
    let body = body(row);
    if body.is_empty() {
        format!("[{label}]")
    } else {
        format!("[{label}] {body}")
    }
}

/// A snapshot as text for terminal-style reads and searches. Reasoning is
/// left out: it is long, and not what the agent told anyone. Tool output
/// stays, so searches and pattern waits still see command output.
pub fn snapshot_text(snapshot: &Snapshot) -> String {
    rows(&snapshot.messages)
        .iter()
        .filter(|row| row.kind != "reasoning")
        .map(render)
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The start of `text` within `max_bytes` UTF-8 bytes, never splitting a
/// character, and whether it was cut.
pub fn head_utf8(text: &str, max_bytes: usize) -> (&str, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

/// A tool's one-line summary, with its status only when it is not plainly
/// done.
fn tool_detail(summary: Option<&str>, status: &str) -> String {
    let line = summary
        .and_then(|summary| summary.split('\n').next())
        .map(|line| {
            line.trim()
                .chars()
                .take(TOOL_DETAIL_CHARS)
                .collect::<String>()
        })
        .filter(|line| !line.is_empty());
    let notable = matches!(status, "running" | "failed" | "error").then_some(status);
    [line.as_deref(), notable]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

fn with_attachments(text: &str, attachments: &[Map<String, Value>]) -> String {
    if attachments.is_empty() {
        return text.to_owned();
    }
    let labels = attachments
        .iter()
        .map(|attachment| {
            let kind = attachment
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("attachment");
            match attachment.get("name").and_then(Value::as_str) {
                Some(name) => format!("[{kind}:{name}]"),
                None => format!("[{kind}]"),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    [text, labels.as_str()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Family {
    Shell,
    Read,
    List,
    Glob,
    Grep,
    Edit,
    Write,
    Patch,
    Web,
    Task,
    Todo,
    Handoff,
    Skill,
    Mcp,
    Generic,
}

impl Family {
    fn title(self) -> &'static str {
        match self {
            Self::Shell => "Bash",
            Self::Read => "Read",
            Self::List => "List",
            Self::Glob => "Glob",
            Self::Grep => "Search",
            Self::Edit => "Edit",
            Self::Write => "Write",
            Self::Patch => "File changes",
            Self::Web => "Fetch",
            Self::Task => "Task",
            Self::Todo => "Todos",
            Self::Handoff => "Handoff",
            Self::Skill => "Skill",
            Self::Mcp => "MCP",
            Self::Generic => "Tool",
        }
    }

    fn by_name(key: &str) -> Option<Self> {
        Some(match key {
            "commandexecution" | "bash" | "shell" | "exec" | "command" | "run" | "runcommand"
            | "terminal" | "shellcommand" => Self::Shell,
            "read" | "readfile" | "fileread" | "cat" | "view" => Self::Read,
            "list" | "ls" | "listdir" | "listfiles" | "listdirectory" => Self::List,
            "glob" | "findfiles" | "fileglob" => Self::Glob,
            "grep" | "ripgrep" | "search" | "searchfiles" => Self::Grep,
            "edit" | "editfile" | "strreplace" | "multiedit" | "replace" => Self::Edit,
            "write" | "writefile" | "createfile" | "create" | "save" => Self::Write,
            "patch" | "applypatch" | "filechange" | "diff" => Self::Patch,
            "webfetch" | "websearch" | "searchweb" | "fetch" | "browse" | "readwebpage" => {
                Self::Web
            }
            "task" | "agent" | "subagent" | "invokesubagent" | "runworkflow" | "workflow"
            | "swarm" | "delegate" | "subagentactivity" => Self::Task,
            "todowrite" | "todoread" | "todo" | "updateplan" | "updatesteps" | "taskcreate"
            | "taskupdate" | "tasklist" | "taskget" => Self::Todo,
            "enterplanmode" | "exitplanmode" => Self::Handoff,
            "skill" | "useskill" => Self::Skill,
            "mcptoolcall" | "dynamictoolcall" | "callmcptool" => Self::Mcp,
            _ => return None,
        })
    }
}

/// What a tool row's summary needs of the projected tool.
struct ToolSummary {
    title: &'static str,
    /// The input's description, the shell command or the target.
    line: Option<String>,
    status: &'static str,
}

impl ToolSummary {
    /// `has_output`: whether the row has text, which marks an unlabelled
    /// tool as completed.
    fn of(tool: &Tool, has_output: bool) -> Self {
        let state = tool.state.as_ref();
        let input = tool
            .input
            .as_ref()
            .or_else(|| state.and_then(|state| state.get("input")))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let family = family(tool, &input);
        let handoff = (family == Family::Handoff).then(|| handoff(tool, &input));
        let target = handoff
            .as_ref()
            .and_then(|(_, target)| target.clone())
            .or_else(|| target(family, tool, &input));
        let target = match family {
            Family::Todo => checklist_summary(&input).or(target),
            _ => target,
        };
        let command = (family == Family::Shell)
            .then(|| {
                first_string(&[
                    input.get("command"),
                    input.get("cmd"),
                    input.get("CommandLine"),
                ])
            })
            .flatten();
        let description = input
            .get("description")
            .and_then(Value::as_str)
            .filter(|description| !description.trim().is_empty())
            .map(str::to_owned);
        Self {
            title: handoff.map_or_else(|| family.title(), |(title, _)| title),
            line: description.or(command).or(target),
            status: status(state, has_output),
        }
    }
}

fn key(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn opencode_bridge(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("patterm_")?;
    let (hash, tool) = rest.split_at_checked(12)?;
    let tool = tool.strip_prefix('_')?;
    (hash
        .bytes()
        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && !tool.is_empty())
    .then_some(tool)
}

fn family(tool: &Tool, input: &Map<String, Value>) -> Family {
    let key = key(&tool.name);
    if key.starts_with("mcp") || tool.name.contains("__") || opencode_bridge(&tool.name).is_some() {
        return Family::Mcp;
    }
    if let Some(family) = Family::by_name(&key) {
        return family;
    }
    if tool.server.is_some() || input.get("server").is_some_and(Value::is_string) {
        return Family::Mcp;
    }
    Family::Generic
}

fn status(state: Option<&Value>, has_output: bool) -> &'static str {
    let raw = match state {
        Some(Value::String(state)) => state.as_str(),
        Some(state) => state
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        None => "",
    };
    let value = raw.to_lowercase();
    let fallback = if has_output { "completed" } else { "pending" };
    if value.is_empty() {
        return fallback;
    }
    if value.contains("progress")
        || matches!(
            value.as_str(),
            "running" | "streaming" | "pending" | "started"
        )
    {
        return "running";
    }
    if value.contains("fail") || value.contains("error") {
        return "failed";
    }
    if value.contains("complete")
        || value.contains("success")
        || matches!(value.as_str(), "done" | "ended")
    {
        return "completed";
    }
    fallback
}

fn first_string(values: &[Option<&Value>]) -> Option<String> {
    values
        .iter()
        .flatten()
        .find_map(|value| value.as_str().filter(|text| !text.is_empty()))
        .map(str::to_owned)
}

fn field<'a>(input: &'a Map<String, Value>, names: &[&str]) -> Vec<Option<&'a Value>> {
    names.iter().map(|name| input.get(*name)).collect()
}

fn handoff(tool: &Tool, input: &Map<String, Value>) -> (&'static str, Option<String>) {
    let entering = key(&tool.name) == "enterplanmode";
    let title = if entering {
        "Enter plan mode"
    } else {
        "Exit plan mode"
    };
    let plan = (!entering)
        .then(|| {
            first_string(&[
                input.get("plan"),
                tool.result.as_ref().and_then(|result| result.get("plan")),
            ])
        })
        .flatten();
    let reason = first_string(&field(input, &["reason", "summary", "message"]));
    let target = reason
        .or(plan)
        .as_deref()
        .and_then(first_handoff_line)
        .or_else(|| first_string(&field(input, &["planFilePath", "filePath"])));
    (title, target)
}

fn first_handoff_line(value: &str) -> Option<String> {
    let line = value
        .lines()
        .map(|part| part.trim_start_matches('#').trim())
        .find(|part| !part.is_empty())?;
    Some(if line.chars().count() > 120 {
        format!("{}…", line.chars().take(117).collect::<String>())
    } else {
        line.to_owned()
    })
}

fn target(family: Family, tool: &Tool, input: &Map<String, Value>) -> Option<String> {
    let result = tool.result.as_ref();
    match family {
        Family::Shell => first_string(&field(input, &["command", "cmd", "CommandLine"])),
        Family::Read | Family::List | Family::Edit | Family::Write | Family::Patch => {
            let mut values = field(
                input,
                &[
                    "file_path",
                    "filePath",
                    "path",
                    "Path",
                    "file",
                    "target_file",
                ],
            );
            values.push(result.and_then(|result| result.get("filePath")));
            first_string(&values)
        }
        Family::Glob | Family::Grep => {
            first_string(&field(input, &["pattern", "query", "glob", "regex"]))
        }
        Family::Web => first_string(&field(input, &["url", "query"])),
        Family::Task => first_string(&field(
            input,
            &[
                "description",
                "Role",
                "role",
                "Description",
                "prompt",
                "Prompt",
                "task",
                "title",
                "Title",
                "workflowName",
                "brief",
                "name",
                "action",
            ],
        )),
        Family::Skill => first_string(&field(input, &["skill", "name", "id"])),
        Family::Mcp => {
            let (server, name) = mcp_call(tool, input);
            let joined = [server, name]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(": ");
            (!joined.is_empty()).then_some(joined)
        }
        Family::Todo | Family::Handoff | Family::Generic => first_string(&field(
            input,
            &[
                "path",
                "Path",
                "name",
                "query",
                "command",
                "CommandLine",
                "description",
                "Description",
                "Role",
                "target",
                "reason",
                "task_id",
            ],
        ))
        .or_else(|| {
            first_string(&[input
                .get("questions")
                .and_then(|questions| questions.get(0))
                .and_then(|question| question.get("question"))])
        }),
    }
}

/// The MCP server and tool a call names, across harness naming schemes.
fn mcp_call(tool: &Tool, input: &Map<String, Value>) -> (Option<String>, Option<String>) {
    let name = tool.name.as_str();
    let (part_server, part_tool) = mcp_name_parts(name);
    let server = tool
        .server
        .clone()
        .filter(|server| !server.is_empty())
        .or(part_server)
        .or_else(|| first_string(&field(input, &["server", "ServerName"])));
    let mut called = tool
        .tool
        .clone()
        .filter(|tool| !tool.is_empty())
        .or(part_tool.clone())
        .or_else(|| first_string(&field(input, &["tool", "ToolName", "name"])));
    let patterm = server.as_deref().is_some_and(patterm_server);
    // Antigravity's Patterm gateway calls `call({ tool, arguments })`.
    if patterm && called.as_deref() == Some("call") {
        let wrapped = part_tool.is_none()
            && tool.tool.is_none()
            && (input.get("server").is_some_and(Value::is_string)
                || input.get("ServerName").is_some_and(Value::is_string));
        let args = if wrapped {
            ["arguments", "Arguments", "args", "input"]
                .iter()
                .find_map(|key| input.get(*key))
                .map(parse_json_args)
                .unwrap_or_default()
        } else {
            input.clone()
        };
        if let Some(inner) = args
            .get("tool")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
        {
            called = Some(inner.to_owned());
        }
    }
    (server, called)
}

fn parse_json_args(value: &Value) -> Map<String, Value> {
    match value {
        Value::String(text) => serde_json::from_str::<Value>(text)
            .ok()
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default(),
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    }
}

fn patterm_server(server: &str) -> bool {
    server
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("patterm"))
        && server[7..]
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

/// Claude names MCP tools `mcp__<server>__<tool>`; Antigravity uses
/// `mcp_<server>_<tool>`, split only for Patterm; OpenCode prefixes
/// Patterm's bridge as `patterm_<socket hash>_<tool>`.
fn mcp_name_parts(name: &str) -> (Option<String>, Option<String>) {
    if let Some(rest) = name.strip_prefix("mcp__")
        && let Some((server, tool)) = rest.split_once("__")
        && !server.is_empty()
        && !tool.is_empty()
    {
        return (Some(server.to_owned()), Some(tool.to_owned()));
    }
    if let Some(tool) = name
        .strip_prefix("mcp_patterm_")
        .filter(|tool| !tool.is_empty())
    {
        return (Some("patterm".to_owned()), Some(tool.to_owned()));
    }
    if let Some(tool) = name.strip_prefix("mcp_").filter(|tool| !tool.is_empty()) {
        return (None, Some(tool.to_owned()));
    }
    if let Some(tool) = opencode_bridge(name) {
        return (Some("patterm".to_owned()), Some(tool.to_owned()));
    }
    // `patterm: tool` or `patterm.tool`.
    if let Some(at) = name.find([':', '.'])
        && patterm_server(&name[..at])
    {
        let tool = name[at + 1..].trim_start();
        if !tool.is_empty() {
            return (Some(name[..at].to_owned()), Some(tool.to_owned()));
        }
    }
    (None, None)
}

/// Claude's TodoWrite, Codex update_plan and Antigravity update_steps share
/// one checklist, summarised as `done/total done · current`.
fn checklist_summary(input: &Map<String, Value>) -> Option<String> {
    let items = ["todos", "plan", "steps"]
        .iter()
        .find_map(|key| input.get(*key).and_then(Value::as_array))?;
    let mut total = 0;
    let mut done = 0;
    let mut failed = 0;
    let mut current = None;
    for item in items {
        let text =
            first_string(&["content", "step", "subject", "title", "text"].map(|key| item.get(key)));
        let Some(text) = text else { continue };
        total += 1;
        let raw: String = item
            .get("status")
            .map(|status| match status {
                Value::String(status) => status.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            })
            .unwrap_or_default()
            .chars()
            .filter(char::is_ascii_alphabetic)
            .collect::<String>()
            .to_lowercase();
        match raw.as_str() {
            "completed" | "done" => done += 1,
            "failed" | "error" => failed += 1,
            "inprogress" if current.is_none() => {
                current = Some(first_string(&[item.get("activeForm")]).unwrap_or(text));
            }
            _ => {}
        }
    }
    if total == 0 {
        return None;
    }
    let detail = if failed > 0 {
        format!(" · {failed} failed")
    } else {
        current
            .map(|current| format!(" · {current}"))
            .unwrap_or_default()
    };
    Some(format!("{done}/{total} done{detail}"))
}
