//! Shared conversion from protocol `conversation::Message` into UI `ChatRow` records.
//!
//! Mirrors `app/Services/TranscriptProjection.ts`: tool family, title, target, status,
//! changes and errors (`buildTranscriptTool`), the sender headers Patterm types into a
//! user turn (`transcriptMessageOrigin`), `notify_user` requests and quiet memory reads.

use patterm_protocol::conversation::{Message, MessageKind, Role, Tool};
use patterm_protocol::tool_family::{ToolFamily, opencode_bridge_tool};
use serde_json::{Map, Value};

use super::types::{AttachmentKind, ChatAttachment, ChatRow, PattermIcon, RowSender};

pub fn from_message(m: Message, streaming: bool) -> ChatRow {
    let sender = if m.role == Role::User && m.kind == MessageKind::Text {
        sender_of(&m.text)
    } else {
        RowSender::User
    };
    let attachments = m.attachments.iter().filter_map(attachment).collect();

    let mut row = ChatRow {
        id: m.id,
        role: m.role,
        kind: m.kind,
        title: m.title,
        text: m.text,
        streaming,
        level: m.level,
        created_at: m.created_at,
        completed_at: m.completed_at,
        parent_id: m.parent_id.filter(|p| !p.is_empty()),
        sender,
        attachments,
        ..ChatRow::default()
    };

    if let Some(tool) = m.tool {
        apply_tool(&mut row, &tool);
    }
    row
}

// ── Sender headers (`transcriptMessageOrigin`) ─────────────────────────────

const REPLY_HINT: &str = "(Reply with send_message target_process_id \"assistant\".)";
const CLOSE_HINT: &str = "Close it with close_process once its work is settled, or send it follow-ups with send_message.";

/// Reads the header Patterm puts on text it types into an agent.
pub fn sender_of(text: &str) -> RowSender {
    let (line, rest, had_newline) = match text.split_once('\n') {
        Some((line, rest)) => (line.strip_suffix('\r').unwrap_or(line), rest, true),
        None => (text, "", false),
    };
    let Some(inner) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) else {
        return RowSender::User;
    };
    let agent =
        |id: &str, name: Option<&str>, status: Option<String>, close: bool, body: String| {
            RowSender::Agent {
                name: name.unwrap_or(id).to_owned(),
                process_id: id.to_owned(),
                harness: None,
                status,
                close_requested: close,
                body,
            }
        };

    if had_newline {
        if let Some(id) = inner.strip_prefix("message from ") {
            if sender_id(id, false) {
                return agent(id, None, None, false, strip_hint(rest, REPLY_HINT));
            }
        }
        if let Some(tail) = inner
            .strip_prefix("agent message from ")
            .and_then(|t| t.strip_suffix(", not the user"))
        {
            if let Some((id, name)) = split_sender(tail, true) {
                return agent(id, name, None, false, rest.to_owned());
            }
        }
        if let Some(tail) = inner.strip_prefix("Close requested by ") {
            if let Some((id, name)) = split_sender(tail, false) {
                return agent(id, name, None, true, strip_hint(rest, CLOSE_HINT));
            }
        }
        for prefix in [
            "Attention requested by ",
            "Attention needed by ",
            "Failure reported by ",
            "Notification from ",
        ] {
            let Some(tail) = inner.strip_prefix(prefix) else {
                continue;
            };
            let Some((id, name)) = split_sender(tail, false) else {
                continue;
            };
            if prefix == "Notification from " {
                let digits = id.strip_prefix("process_").unwrap_or("");
                if digits.is_empty()
                    || !digits.bytes().all(|b| b.is_ascii_digit())
                    || name.is_none()
                {
                    continue;
                }
            }
            let status = (prefix == "Failure reported by ").then(|| "failure".to_owned());
            return agent(id, name, status, false, rest.to_owned());
        }
    }

    if let Some(tail) = inner.strip_prefix("report from ") {
        if let Some((id, status)) = tail.split_once(": ") {
            let id_ok = !id.is_empty() && !id.contains(|c: char| c.is_whitespace() || c == ':');
            if id_ok && !status.is_empty() && !inner.contains(']') {
                return agent(
                    id,
                    None,
                    Some(status.trim().to_owned()),
                    false,
                    rest.to_owned(),
                );
            }
        }
    }

    if let Some(tail) = inner.strip_prefix("Patterm ") {
        for (kind, label, icon) in [
            ("timer", "Timer", PattermIcon::Timer),
            ("notifications", "Notifications", PattermIcon::Bell),
            ("focus digest", "Focus digest", PattermIcon::Focus),
        ] {
            let Some(detail) = tail.strip_prefix(kind) else {
                continue;
            };
            if detail
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
            {
                continue;
            }
            let detail = detail.trim();
            let summary = if detail.is_empty() {
                rest.trim().lines().next().unwrap_or("").to_owned()
            } else {
                detail.to_owned()
            };
            return RowSender::Patterm {
                icon_kind: icon,
                label: label.to_owned(),
                summary,
                body: rest.to_owned(),
            };
        }
    }
    RowSender::User
}

fn sender_id(id: &str, no_comma: bool) -> bool {
    !id.is_empty()
        && !id.contains(|c: char| c.is_whitespace() || c == ']' || (no_comma && c == ','))
}

/// `X` or `X (Name)`.
fn split_sender(tail: &str, no_comma: bool) -> Option<(&str, Option<&str>)> {
    match tail.split_once(' ') {
        None => sender_id(tail, no_comma).then_some((tail, None)),
        Some((id, name)) => {
            let name = name.strip_prefix('(')?.strip_suffix(')')?;
            (sender_id(id, no_comma) && !name.contains('\n')).then_some((id, Some(name)))
        }
    }
}

fn strip_hint(body: &str, hint: &str) -> String {
    let trimmed = body.trim_end();
    match trimmed.strip_suffix(hint) {
        Some(head) => head.trim_end().to_owned(),
        None => body.to_owned(),
    }
}

// ── Attachments (`normaliseTranscriptAttachments`) ─────────────────────────

fn attachment(raw: &Map<String, Value>) -> Option<ChatAttachment> {
    let s = |k: &str| raw.get(k).and_then(Value::as_str).filter(|v| !v.is_empty());
    let kind_name = s("type").unwrap_or("");
    let path = s("path").or_else(|| s("uri"));
    let has_image_hash = s("sha256").is_some_and(|h| h.len() == 64);
    let name = s("name")
        .map(str::to_owned)
        .or_else(|| {
            path.and_then(|p| p.rsplit(['/', '\\']).next())
                .map(str::to_owned)
        })
        .or_else(|| has_image_hash.then(|| "Image".to_owned()))
        .filter(|n| !n.is_empty());
    if name.is_none() && path.is_none() {
        return None;
    }
    let mime = s("mime").unwrap_or("");
    let kind = if mime.starts_with("image/") || kind_name == "image" || kind_name == "localImage" {
        AttachmentKind::Image
    } else if matches!(kind_name, "mention" | "agent" | "skill") {
        AttachmentKind::Mention
    } else {
        AttachmentKind::File
    };
    Some(ChatAttachment {
        name: name.unwrap_or_else(|| "Attachment".to_owned()),
        detail: s("detail").or(path).map(str::to_owned),
        kind,
    })
}

// ── Tools (`buildTranscriptTool`) ──────────────────────────────────────────

fn apply_tool(row: &mut ChatRow, tool: &Tool) {
    let state = tool.state.clone().unwrap_or(Value::Null);
    let result = tool.result.clone().unwrap_or(Value::Null);
    let raw_input = tool
        .input
        .clone()
        .or_else(|| state.get("input").cloned())
        .unwrap_or(Value::Null);
    let empty = Map::new();
    let input = raw_input.as_object().unwrap_or(&empty);

    // Projected rows carry the output as their text; native ones in the result or state.
    if row.text.trim().is_empty() {
        if let Some(out) = first_str(&[
            result.get("output"),
            result.get("stdout"),
            result.get("stderr"),
            result.get("text"),
            state.get("output"),
            state.get("stdout"),
            state.get("stderr"),
        ]) {
            row.text = out.to_owned();
        } else if let Some(text) = result.as_str().filter(|t| !t.trim().is_empty()) {
            row.text = text.to_owned();
        }
    }
    let output = row.text.clone();

    let has_server = tool.server.is_some() || input.get("server").is_some_and(Value::is_string);
    let family = ToolFamily::classify(&tool.name, has_server);
    let status = tool_status(&state, &output);
    let mcp = (family == ToolFamily::Mcp).then(|| unwrap_mcp(tool, input));

    let handoff = (family == ToolFamily::Handoff).then(|| handoff(&tool.name, input, &result));
    let target = match &handoff {
        Some(h) => h.target.clone(),
        None => tool_target(family, input, &result, mcp.as_ref()),
    };
    let title = match &handoff {
        Some(h) => h.title.to_owned(),
        None if family == ToolFamily::Generic && !tool.name.is_empty() => tool.name.clone(),
        None => family.title().to_owned(),
    };

    row.tool_name = Some(tool.name.clone());
    row.tool_family = Some(family);
    // The tool's own title wins, as `ConversationToolRow.vue` reads `tool.title`.
    row.title = Some(title);
    row.tool_plan = handoff.and_then(|h| h.plan);
    row.tool_server = mcp
        .as_ref()
        .and_then(|c| c.server.clone())
        .or(tool.server.clone());

    if family == ToolFamily::Shell {
        row.tool_command = first_str(&[
            input.get("command"),
            input.get("cmd"),
            input.get("CommandLine"),
        ])
        .map(str::to_owned);
        row.tool_exit_code = input
            .get("exitCode")
            .and_then(Value::as_i64)
            .or_else(|| shell_exit_code(&output))
            .filter(|code| *code != 0);
    }
    row.tool_duration_ms = input.get("durationMs").and_then(Value::as_i64);

    // File tools show the file name; the full path stays in the tooltip.
    let path_family = matches!(
        family,
        ToolFamily::Read
            | ToolFamily::List
            | ToolFamily::Edit
            | ToolFamily::Write
            | ToolFamily::Patch
    );
    row.tool_target = match (&target, path_family) {
        (Some(full), true) => {
            let base = basename(full);
            if base != *full {
                row.tool_full_path = Some(full.clone());
            }
            Some(base)
        }
        (t, _) => t.clone(),
    };

    row.tool_args = tool_args(family, input);
    if let Some(changes) = change_set(family, input, &state, &result) {
        row.tool_diff_add = Some(changes.additions);
        row.tool_diff_del = Some(changes.deletions);
        row.tool_patch = changes.patch;
    }

    let error = tool_error(&state, status == Status::Failed, &output);
    row.tool_error = error.filter(|e| e.trim() != output.trim());
    row.tool_running = status == Status::Running;
    row.tool_failed = status == Status::Failed || row.tool_exit_code.is_some();
    if !raw_input.is_null() {
        row.tool_args_json = Some(match raw_input.as_str() {
            Some(s) => s.to_owned(),
            None => serde_json::to_string_pretty(&raw_input).unwrap_or_default(),
        });
    }
    row.is_subagent = family == ToolFamily::Task;

    if let Some(call) = &mcp {
        let target = row.tool_target.as_deref().unwrap_or("");
        if status != Status::Failed && patterm_tool(target, &["notify_user", "notify.user"]) {
            row.is_notify_user = true;
            let s = |k: &str| {
                call.args
                    .get(k)
                    .and_then(Value::as_str)
                    .filter(|v| !v.is_empty())
            };
            row.title = Some(s("title").unwrap_or("Needs your input").to_owned());
            row.notify_message = s("message").unwrap_or("").to_owned();
            row.notify_urgent = s("urgency") == Some("high");
            row.notify_routed = parsed_output(&output, &state)
                .and_then(|v| v.get("status").and_then(Value::as_str).map(str::to_owned))
                .as_deref()
                == Some("routed_to_parent");
        }
        if status == Status::Completed
            && patterm_tool(
                target,
                &[
                    "assistant_memory_read",
                    "assistant.memory.read",
                    "assistant_memory.read",
                    "assistant.memory_read",
                ],
            )
        {
            row.is_quiet_memory = quiet_memory_output(&output);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Status {
    Pending,
    Running,
    Failed,
    Completed,
}

fn tool_status(state: &Value, output: &str) -> Status {
    let raw = state
        .as_str()
        .or_else(|| state.get("status").and_then(Value::as_str))
        .unwrap_or("")
        .to_ascii_lowercase();
    let fallback = if output.is_empty() {
        Status::Pending
    } else {
        Status::Completed
    };
    if raw.is_empty() {
        return fallback;
    }
    if raw.contains("progress")
        || matches!(
            raw.as_str(),
            "running" | "streaming" | "pending" | "started"
        )
    {
        Status::Running
    } else if raw.contains("fail") || raw.contains("error") {
        Status::Failed
    } else if raw.contains("complete") || raw.contains("success") || raw == "done" || raw == "ended"
    {
        Status::Completed
    } else {
        fallback
    }
}

fn first_str<'a>(values: &[Option<&'a Value>]) -> Option<&'a str> {
    values
        .iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .find(|s| !s.is_empty())
}

fn basename(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
        .to_owned()
}

/// `^Exit code (\d+)` at the start of a command's output.
fn shell_exit_code(output: &str) -> Option<i64> {
    let rest = output.strip_prefix("Exit code ")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let after = &rest[digits.len()..];
    if digits.is_empty()
        || !(after.is_empty() || after.starts_with('\n') || after.starts_with('\r'))
    {
        return None;
    }
    digits.parse().ok()
}

struct Handoff {
    title: &'static str,
    target: Option<String>,
    plan: Option<String>,
}

fn handoff(name: &str, input: &Map<String, Value>, result: &Value) -> Handoff {
    let entering = patterm_protocol::tool_family::normalize_tool_key(name) == "enterplanmode";
    let plan = (!entering)
        .then(|| first_str(&[input.get("plan"), result.get("plan")]).map(str::to_owned))
        .flatten();
    let reason = first_str(&[
        input.get("reason"),
        input.get("summary"),
        input.get("message"),
    ]);
    let first_line = |v: &str| {
        v.lines()
            .map(|l| l.trim_start_matches('#').trim())
            .find(|l| !l.is_empty())
            .map(|l| {
                if l.chars().count() > 120 {
                    format!("{}…", l.chars().take(117).collect::<String>())
                } else {
                    l.to_owned()
                }
            })
    };
    let target = reason.or(plan.as_deref()).and_then(first_line).or_else(|| {
        first_str(&[input.get("planFilePath"), input.get("filePath")]).map(str::to_owned)
    });
    Handoff {
        title: if entering {
            "Enter plan mode"
        } else {
            "Exit plan mode"
        },
        target,
        plan,
    }
}

struct McpCall {
    server: Option<String>,
    tool: Option<String>,
    args: Map<String, Value>,
}

fn mcp_name_parts(name: &str) -> (Option<String>, Option<String>) {
    if let Some(rest) = name.strip_prefix("mcp__") {
        if let Some((server, tool)) = rest.split_once("__") {
            if !server.is_empty() && !tool.is_empty() {
                return (Some(server.to_owned()), Some(tool.to_owned()));
            }
        }
    }
    if let Some(tool) = name.strip_prefix("mcp_patterm_").filter(|t| !t.is_empty()) {
        return (Some("patterm".to_owned()), Some(tool.to_owned()));
    }
    if let Some(tool) = name.strip_prefix("mcp_").filter(|t| !t.is_empty()) {
        return (None, Some(tool.to_owned()));
    }
    if let Some(tool) = opencode_bridge_tool(name) {
        return (Some("patterm".to_owned()), Some(tool.to_owned()));
    }
    if name.to_ascii_lowercase().starts_with("patterm") {
        if let Some(idx) = name.find([':', '.']) {
            let server = &name[..idx];
            let tool = name[idx + 1..].trim_start();
            if server
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
                && !tool.is_empty()
            {
                return (Some(server.to_owned()), Some(tool.to_owned()));
            }
        }
    }
    (None, None)
}

fn json_args(value: Option<&Value>) -> Map<String, Value> {
    let parsed = match value {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        Some(v) => Some(v.clone()),
        None => None,
    };
    let mut map = match parsed {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    map.remove("toolSummary");
    map
}

fn is_patterm_server(server: &str) -> bool {
    server.to_ascii_lowercase().starts_with("patterm")
        && server
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

fn unwrap_mcp(tool: &Tool, input: &Map<String, Value>) -> McpCall {
    let (name_server, name_tool) = mcp_name_parts(&tool.name);
    let s = |k: &str| {
        input
            .get(k)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    let server = tool
        .server
        .clone()
        .or(name_server)
        .or_else(|| s("server"))
        .or_else(|| s("ServerName"));
    let parts_tool = name_tool.is_some() || tool.tool.is_some();
    let mut call_tool = tool
        .tool
        .clone()
        .or(name_tool)
        .or_else(|| s("tool"))
        .or_else(|| s("ToolName"))
        .or_else(|| s("name"));
    let wrapped = !parts_tool
        && (input.get("server").is_some_and(Value::is_string)
            || input.get("ServerName").is_some_and(Value::is_string));
    let mut args = if wrapped {
        json_args(
            input
                .get("arguments")
                .or_else(|| input.get("Arguments"))
                .or_else(|| input.get("args"))
                .or_else(|| input.get("input")),
        )
    } else {
        let mut m = input.clone();
        m.remove("toolSummary");
        m
    };
    if server.as_deref().is_some_and(is_patterm_server) && call_tool.as_deref() == Some("call") {
        if let Some(inner) = args
            .get("tool")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
        {
            call_tool = Some(inner.to_owned());
            args = json_args(args.get("arguments").or_else(|| args.get("args")));
        }
    }
    McpCall {
        server,
        tool: call_tool,
        args,
    }
}

/// `patterm[\w-]*: <tool>` for one of `tools`.
fn patterm_tool(target: &str, tools: &[&str]) -> bool {
    let Some((server, tool)) = target.split_once(':') else {
        return false;
    };
    is_patterm_server(server) && tools.iter().any(|t| tool.trim().eq_ignore_ascii_case(t))
}

fn tool_target(
    family: ToolFamily,
    input: &Map<String, Value>,
    result: &Value,
    mcp: Option<&McpCall>,
) -> Option<String> {
    let g = |k: &str| input.get(k);
    let found = match family {
        ToolFamily::Shell => first_str(&[g("command"), g("cmd"), g("CommandLine")]),
        ToolFamily::Read
        | ToolFamily::List
        | ToolFamily::Edit
        | ToolFamily::Write
        | ToolFamily::Patch => first_str(&[
            g("file_path"),
            g("filePath"),
            g("path"),
            g("Path"),
            g("file"),
            g("target_file"),
            result.get("filePath"),
        ]),
        ToolFamily::Glob | ToolFamily::Grep => {
            first_str(&[g("pattern"), g("query"), g("glob"), g("regex")])
        }
        ToolFamily::Web => first_str(&[g("url"), g("query")]),
        ToolFamily::Task => first_str(&[
            g("description"),
            g("Role"),
            g("role"),
            g("Description"),
            g("prompt"),
            g("Prompt"),
            g("task"),
            g("title"),
            g("Title"),
            g("workflowName"),
            g("brief"),
            g("name"),
            g("action"),
        ]),
        ToolFamily::Skill => first_str(&[g("skill"), g("name"), g("id")]),
        ToolFamily::Mcp => {
            let call = mcp?;
            let joined: Vec<&str> = [call.server.as_deref(), call.tool.as_deref()]
                .into_iter()
                .flatten()
                .collect();
            return (!joined.is_empty()).then(|| joined.join(": "));
        }
        ToolFamily::Todo => {
            return checklist_summary(input);
        }
        _ => first_str(&[
            g("path"),
            g("Path"),
            g("name"),
            g("query"),
            g("command"),
            g("CommandLine"),
            g("description"),
            g("Description"),
            g("Role"),
            g("target"),
            g("reason"),
            g("task_id"),
        ]),
    };
    found.map(str::to_owned)
}

/// `3/5 done · current step` (`checklistSummary`).
fn checklist_summary(input: &Map<String, Value>) -> Option<String> {
    let items = ["todos", "plan", "steps"]
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_array))?;
    let mut total = 0;
    let mut done = 0;
    let mut failed = 0;
    let mut current: Option<String> = None;
    for item in items {
        let text = first_str(&[
            item.get("content"),
            item.get("step"),
            item.get("subject"),
            item.get("title"),
            item.get("text"),
        ]);
        let Some(text) = text else { continue };
        total += 1;
        let status: String = item
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .filter(char::is_ascii_alphabetic)
            .collect::<String>()
            .to_ascii_lowercase();
        match status.as_str() {
            "completed" | "done" => done += 1,
            "failed" | "error" => failed += 1,
            "inprogress" if current.is_none() => {
                current = Some(
                    first_str(&[item.get("activeForm")])
                        .unwrap_or(text)
                        .to_owned(),
                );
            }
            _ => {}
        }
    }
    if total == 0 {
        return None;
    }
    let detail = if failed > 0 {
        format!(" · {failed} failed")
    } else if let Some(c) = current {
        format!(" · {c}")
    } else {
        String::new()
    };
    Some(format!("{done}/{total} done{detail}"))
}

fn tool_args(family: ToolFamily, input: &Map<String, Value>) -> Vec<String> {
    let num = |k: &str| input.get(k).and_then(Value::as_i64);
    let mut args = Vec::new();
    match family {
        ToolFamily::Read => {
            let offset = num("offset")
                .or_else(|| num("line"))
                .or_else(|| num("StartLine"));
            match (offset, num("EndLine"), num("limit")) {
                (Some(o), Some(end), _) => args.push(format!("lines {o}-{end}")),
                (Some(o), None, Some(limit)) => args.push(format!("lines {o}-{}", o + limit)),
                (Some(o), None, None) => args.push(format!("from line {o}")),
                _ => {}
            }
        }
        ToolFamily::Grep | ToolFamily::Glob => {
            if let Some(include) = first_str(&[input.get("include"), input.get("path")]) {
                args.push(include.to_owned());
            }
        }
        ToolFamily::Task => {
            if let Some(agent) = first_str(&[
                input.get("agent"),
                input.get("subagent_type"),
                input.get("TypeName"),
                input.get("typeName"),
            ]) {
                args.push(agent.to_owned());
            }
            if let Some(model) = first_str(&[input.get("Model"), input.get("model")]) {
                if model != "inherit" {
                    args.push(model.to_owned());
                }
            }
        }
        _ => {}
    }
    args
}

struct ChangeSet {
    patch: Option<String>,
    additions: usize,
    deletions: usize,
}

fn change_set(
    family: ToolFamily,
    input: &Map<String, Value>,
    state: &Value,
    result: &Value,
) -> Option<ChangeSet> {
    if !matches!(
        family,
        ToolFamily::Edit | ToolFamily::Write | ToolFamily::Patch
    ) {
        return None;
    }
    let metadata = state.get("metadata").unwrap_or(&Value::Null);
    let mut patches: Vec<String> = Vec::new();
    let mut named = false;
    if let Some(changes) = input
        .get("changes")
        .and_then(Value::as_array)
        .filter(|c| !c.is_empty())
    {
        for change in changes {
            let path = first_str(&[change.get("path"), change.get("file")]);
            named |= path.is_some();
            if let Some(p) =
                first_str(&[change.get("diff"), change.get("patch")]).and_then(extract_unified_diff)
            {
                patches.push(with_file_header(p, path));
            }
        }
    } else {
        named |= first_str(&[
            input.get("file_path"),
            input.get("filePath"),
            input.get("path"),
            input.get("file"),
        ])
        .is_some();
        if let Some(p) = first_str(&[
            input.get("diff"),
            input.get("patch"),
            metadata.get("diff"),
            metadata.get("patch"),
        ])
        .and_then(extract_unified_diff)
        {
            patches.push(p);
        }
    }
    if patches.is_empty() {
        let direct = first_str(&[
            result.get("gitDiff"),
            result.get("structuredPatch").filter(|v| v.is_string()),
        ])
        .and_then(extract_unified_diff);
        let structured = result
            .get("structuredPatch")
            .and_then(Value::as_array)
            .and_then(|hunks| synthesize_patch(hunks));
        if let Some(p) = direct.or(structured) {
            patches.push(p);
        }
        named |= first_str(&[result.get("filePath")]).is_some();
    }
    if patches.is_empty() && !named {
        return None;
    }
    let (mut additions, mut deletions) = (0, 0);
    for p in &patches {
        let (a, d) = diff_change_counts(p);
        additions += a;
        deletions += d;
    }
    Some(ChangeSet {
        patch: (!patches.is_empty()).then(|| patches.join("\n")),
        additions,
        deletions,
    })
}

fn extract_unified_diff(value: &str) -> Option<String> {
    let lines: Vec<&str> = value.split('\n').collect();
    let start = lines
        .iter()
        .position(|l| l.starts_with("@@") || l.starts_with("diff --git "))?;
    if !lines.iter().any(|l| l.starts_with("@@")) {
        return None;
    }
    Some(
        lines[start..]
            .join("\n")
            .trim_end_matches(['\r', '\n'])
            .to_owned(),
    )
}

/// Bare hunks for one file of a multi-file change get git headers naming it, so the inline
/// diff can title each file and colour it by its language (`filesPatch` in `toolDetail.ts`).
fn with_file_header(patch: String, path: Option<&str>) -> String {
    let Some(path) = path
        .map(|p| p.trim_start_matches('/'))
        .filter(|p| !p.is_empty())
    else {
        return patch;
    };
    if patch.starts_with("diff --git ") {
        return patch;
    }
    format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n{patch}")
}

fn synthesize_patch(hunks: &[Value]) -> Option<String> {
    let mut lines = Vec::new();
    for hunk in hunks {
        let n = |k: &str| hunk.get(k).and_then(Value::as_i64);
        let (Some(os), Some(ol), Some(ns), Some(nl)) =
            (n("oldStart"), n("oldLines"), n("newStart"), n("newLines"))
        else {
            return None;
        };
        let body: Vec<&str> = hunk
            .get("lines")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if body.is_empty() {
            return None;
        }
        lines.push(format!("@@ -{os},{ol} +{ns},{nl} @@"));
        for line in body {
            if line.starts_with([' ', '+', '-', '\\']) {
                lines.push(line.to_owned());
            } else {
                lines.push(format!(" {line}"));
            }
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

pub fn diff_change_counts(patch: &str) -> (usize, usize) {
    let (mut add, mut del) = (0, 0);
    // `---`/`+++` name files outside a hunk, or as a `---`, `+++`, `@@` run starting the next
    // file; otherwise they are a removed `-- …` or an added `++ …` line (an SQL comment).
    let lines: Vec<&str> = patch.lines().collect();
    let mut in_hunk = false;
    let mut skip = 0;
    for (i, line) in lines.iter().enumerate() {
        if skip > 0 {
            skip -= 1;
            continue;
        }
        if line.starts_with("diff --git ") {
            in_hunk = false;
            continue;
        }
        if line.starts_with("@@") {
            in_hunk = true;
            continue;
        }
        if !in_hunk && (line.starts_with("+++") || line.starts_with("---")) {
            continue;
        }
        if line.starts_with("--- ")
            && lines.get(i + 1).is_some_and(|n| n.starts_with("+++ "))
            && lines.get(i + 2).is_some_and(|n| n.starts_with("@@"))
        {
            skip = 1;
            continue;
        }
        if line.starts_with('+') {
            add += 1;
        } else if line.starts_with('-') {
            del += 1;
        }
    }
    (add, del)
}

fn tool_error(state: &Value, failed: bool, output: &str) -> Option<String> {
    let error = state.get("error");
    let message = first_str(&[error.and_then(|e| e.get("message")), error]);
    match message {
        Some(m) => Some(m.to_owned()),
        None => (failed && !output.is_empty()).then(|| output.to_owned()),
    }
}

/// The tool's output as JSON, unwrapping MCP `content[].text` (`parseToolOutput`).
fn parsed_output(output: &str, state: &Value) -> Option<Value> {
    let raw = if output.trim().is_empty() {
        state.get("output").and_then(Value::as_str).unwrap_or("")
    } else {
        output
    };
    let mut text = raw;
    for header in ["Created At:", "Completed At:"] {
        if text.starts_with(header) {
            text = text.split_once('\n').map(|(_, r)| r).unwrap_or("");
        }
    }
    let parsed: Value = serde_json::from_str(text.trim()).ok()?;
    if let Some(content) = parsed.get("content").and_then(Value::as_array) {
        let joined: Vec<&str> = content
            .iter()
            .filter_map(|c| c.get("text").and_then(Value::as_str))
            .collect();
        if !joined.is_empty() {
            return serde_json::from_str(joined.join("\n").trim()).ok();
        }
    }
    Some(parsed)
}

/// Memory off, or no changes since the agent's revision (`isQuietMemoryRead`).
fn quiet_memory_output(output: &str) -> bool {
    let compact: String = output.split_whitespace().collect();
    if compact.contains("\"enabled\":false") {
        return true;
    }
    let mut rest = output;
    while let Some(idx) = rest.find("[Memory changes ") {
        let tail = &rest[idx + "[Memory changes ".len()..];
        let from: String = tail.chars().take_while(char::is_ascii_digit).collect();
        if !from.is_empty() {
            let after = &tail[from.len()..];
            if let Some(to_tail) = after.strip_prefix(" → ") {
                if to_tail.starts_with(&format!("{from}.")) {
                    return true;
                }
            }
        }
        rest = tail;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use patterm_protocol::conversation::NoticeLevel;
    use serde_json::json;

    fn user(text: &str) -> Message {
        Message::new("u1", Role::User, MessageKind::Text, text)
    }

    fn tool_msg(name: &str, input: Value, state: Value, text: &str) -> Message {
        let mut tool = Tool::new(name);
        tool.input = Some(input);
        tool.state = Some(state);
        Message {
            tool: Some(tool),
            ..Message::new("t1", Role::Assistant, MessageKind::Tool, text)
        }
    }

    #[test]
    fn plain_user_text_has_user_sender() {
        assert_eq!(from_message(user("hello"), false).sender, RowSender::User);
        assert_eq!(
            from_message(user("[not a header]\nbody"), false).sender,
            RowSender::User
        );
    }

    #[test]
    fn agent_headers_parse_like_transcript_projection() {
        let row = from_message(
            user(
                "[message from process_7]\nHi there\n(Reply with send_message target_process_id \"assistant\".)",
            ),
            false,
        );
        match row.sender {
            RowSender::Agent {
                name,
                process_id,
                status,
                body,
                ..
            } => {
                assert_eq!(process_id, "process_7");
                assert_eq!(name, "process_7");
                assert_eq!(status, None);
                assert_eq!(body, "Hi there");
            }
            other => panic!("expected agent, got {other:?}"),
        }

        let report = sender_of("[report from process_3: completed]\nAll done");
        assert!(matches!(
            report,
            RowSender::Agent { ref status, ref body, .. } if status.as_deref() == Some("completed") && body == "All done"
        ));

        let named =
            sender_of("[agent message from process_9 (Reviewer), not the user]\nLooks good");
        assert!(matches!(named, RowSender::Agent { ref name, .. } if name == "Reviewer"));

        let close = sender_of(
            "[Close requested by process_2 (Builder)]\nFinished\nClose it with close_process once its work is settled, or send it follow-ups with send_message.",
        );
        assert!(matches!(
            close,
            RowSender::Agent { close_requested: true, ref body, .. } if body == "Finished"
        ));

        let failure = sender_of("[Failure reported by process_4]\nBoom");
        assert!(
            matches!(failure, RowSender::Agent { ref status, .. } if status.as_deref() == Some("failure"))
        );

        // `Notification from` needs `process_<n> (` after it.
        assert_eq!(sender_of("[Notification from someone]\nx"), RowSender::User);
    }

    #[test]
    fn patterm_headers_parse_with_icon_and_summary() {
        match sender_of("[Patterm timer timer_abc: condition met]\nReviewer reported") {
            RowSender::Patterm {
                icon_kind,
                label,
                summary,
                body,
            } => {
                assert_eq!(icon_kind, PattermIcon::Timer);
                assert_eq!(label, "Timer");
                assert_eq!(summary, "timer_abc: condition met");
                assert_eq!(body, "Reviewer reported");
            }
            other => panic!("expected patterm, got {other:?}"),
        }
        match sender_of("[Patterm focus digest]\nThree things happened\nmore") {
            RowSender::Patterm {
                icon_kind, summary, ..
            } => {
                assert_eq!(icon_kind, PattermIcon::Focus);
                assert_eq!(summary, "Three things happened");
            }
            other => panic!("expected patterm, got {other:?}"),
        }
        assert_eq!(sender_of("[Patterm timers]\nx"), RowSender::User);
    }

    #[test]
    fn shell_tool_carries_command_exit_code_and_failure() {
        let row = from_message(
            tool_msg(
                "Bash",
                json!({"command": "cargo test"}),
                json!({"status": "completed"}),
                "Exit code 101\nfailed",
            ),
            false,
        );
        assert_eq!(row.title.as_deref(), Some("Bash"));
        assert_eq!(row.tool_family, Some(ToolFamily::Shell));
        assert_eq!(row.tool_command.as_deref(), Some("cargo test"));
        assert_eq!(row.tool_exit_code, Some(101));
        assert!(row.tool_failed);
        assert!(!row.tool_running);
    }

    #[test]
    fn running_read_shows_basename_with_full_path() {
        let row = from_message(
            tool_msg(
                "Read",
                json!({"file_path": "/repo/src/lib.rs", "offset": 10, "limit": 20}),
                json!("running"),
                "",
            ),
            false,
        );
        assert!(row.tool_running);
        assert_eq!(row.tool_target.as_deref(), Some("lib.rs"));
        assert_eq!(row.tool_full_path.as_deref(), Some("/repo/src/lib.rs"));
        assert_eq!(row.tool_args, vec!["lines 10-30".to_owned()]);
    }

    #[test]
    fn edit_counts_diff_lines() {
        let row = from_message(
            tool_msg(
                "Edit",
                json!({"file_path": "a.rs", "diff": "--- a\n+++ b\n@@ -1,2 +1,2 @@\n-old\n+new\n+more\n"}),
                json!({"status": "completed"}),
                "ok",
            ),
            false,
        );
        assert_eq!(row.tool_diff_add, Some(2));
        assert_eq!(row.tool_diff_del, Some(1));
        assert!(row.tool_patch.as_deref().unwrap().starts_with("@@"));
    }

    #[test]
    fn multi_file_changes_keep_each_files_name_and_counts() {
        let row = from_message(
            tool_msg(
                "apply_patch",
                json!({"changes": [
                    {"path": "/repo/a.rs", "diff": "@@ -1 +1 @@\n-x\n+y\n"},
                    {"path": "b.sql", "diff": "--- a/b.sql\n+++ b/b.sql\n@@ -1,2 +1,2 @@\n--- old note\n+++ counter\n keep\n"},
                ]}),
                json!({"status": "completed"}),
                "ok",
            ),
            false,
        );
        let patch = row.tool_patch.as_deref().expect("patch");
        assert!(patch.starts_with(
            "diff --git a/repo/a.rs b/repo/a.rs\n--- a/repo/a.rs\n+++ b/repo/a.rs\n@@"
        ));
        assert!(patch.contains("diff --git a/b.sql b/b.sql\n"));
        // `--- old note` and `+++ counter` inside the hunk are changes, not file headers.
        assert_eq!((row.tool_diff_add, row.tool_diff_del), (Some(2), Some(2)));
    }

    #[test]
    fn change_counts_skip_only_file_headers() {
        let patch = "@@ -1 +1 @@\n-a\n+b\n--- a/next\n+++ b/next\n@@ -1 +1 @@\n--- sql comment\n+c";
        assert_eq!(diff_change_counts(patch), (2, 2));
        assert_eq!(
            diff_change_counts("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b"),
            (1, 1)
        );
    }

    #[test]
    fn notify_user_and_quiet_memory_are_flagged() {
        let notify = from_message(
            tool_msg(
                "mcp__patterm__notify_user",
                json!({"title": "Pick a plan", "message": "A or B?", "urgency": "high"}),
                json!({"status": "completed"}),
                "{\"status\":\"routed_to_parent\"}",
            ),
            false,
        );
        assert!(notify.is_notify_user);
        assert!(notify.notify_urgent);
        assert!(notify.notify_routed);
        assert_eq!(notify.title.as_deref(), Some("Pick a plan"));
        assert_eq!(notify.notify_message, "A or B?");

        let quiet = from_message(
            tool_msg(
                "patterm_0123456789ab_assistant_memory_read",
                json!({"since_revision": 5}),
                json!({"status": "completed"}),
                "[Memory changes 5 → 5. Nothing new.]",
            ),
            false,
        );
        assert!(quiet.is_quiet_memory);
        assert_eq!(
            quiet.tool_target.as_deref(),
            Some("patterm: assistant_memory_read")
        );
    }

    #[test]
    fn notice_level_times_parent_and_attachments_carry_over() {
        let mut notice = Message::notice("n1", NoticeLevel::Warning, "Retrying");
        notice.created_at = Some("2026-12-11T10:00:00Z".into());
        notice.completed_at = Some("2026-12-11T10:00:05Z".into());
        notice.parent_id = Some("t0".into());
        let row = from_message(notice, false);
        assert_eq!(row.level, Some(NoticeLevel::Warning));
        assert_eq!(row.created_at.as_deref(), Some("2026-12-11T10:00:00Z"));
        assert_eq!(row.parent_id.as_deref(), Some("t0"));

        let mut m = user("see attached");
        let mut a = Map::new();
        a.insert("type".into(), json!("image"));
        a.insert("path".into(), json!("/tmp/shot.png"));
        m.attachments.push(a);
        let row = from_message(m, false);
        assert_eq!(row.attachments.len(), 1);
        assert_eq!(row.attachments[0].name, "shot.png");
        assert_eq!(row.attachments[0].kind, AttachmentKind::Image);
    }
}
