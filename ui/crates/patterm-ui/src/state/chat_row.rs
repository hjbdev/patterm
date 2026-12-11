//! Shared conversion from protocol `conversation::Message` into UI `ChatRow` records.

use patterm_protocol::conversation::{Message, Tool};
use serde_json::Value;

use super::types::ChatRow;

pub fn from_message(m: Message, streaming: bool) -> ChatRow {
    let mut title = m.title;
    let mut text = m.text;
    let mut tool_name = None;
    let mut tool_target = None;
    let mut tool_command = None;
    let mut tool_failed = false;

    if let Some(tool) = m.tool {
        let (label, target, cmd, output, failed) = classify_tool(&tool);
        tool_name = Some(tool.name);
        if title.is_none() {
            title = Some(label);
        }
        tool_target = target;
        tool_command = cmd;
        tool_failed = failed;
        if text.trim().is_empty() {
            if let Some(out) = output {
                text = out;
            }
        }
    }

    ChatRow {
        id: m.id,
        role: m.role,
        kind: m.kind,
        title,
        text,
        tool_name,
        tool_target,
        tool_command,
        tool_failed,
        streaming,
        ..ChatRow::default()
    }
}

fn json_str<'a>(val: &'a Value, keys: &[&str]) -> Option<&'a str> {
    let obj = val.as_object()?;
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(Value::as_str) {
            if !s.trim().is_empty() {
                return Some(s.trim());
            }
        }
    }
    None
}

fn classify_tool(tool: &Tool) -> (String, Option<String>, Option<String>, Option<String>, bool) {
    let lower = tool.name.to_ascii_lowercase();
    let input = tool.input.as_ref().unwrap_or(&Value::Null);
    let state = tool.state.as_ref().unwrap_or(&Value::Null);
    let result = tool.result.as_ref().unwrap_or(&Value::Null);

    let cmd = json_str(input, &["commandLine", "CommandLine", "command", "cmd"]).map(str::to_owned);
    let path = json_str(
        input,
        &["path", "Path", "file_path", "filePath", "target_file", "uri"],
    )
    .map(shorten_path);
    let query = json_str(input, &["pattern", "query", "Query", "Pattern"]).map(str::to_owned);

    let title = if lower.contains("run_command") || lower == "bash" || lower.contains("shell") {
        "Run".to_owned()
    } else if lower.contains("read_file") || lower == "read" || lower == "view_file" {
        "Read".to_owned()
    } else if lower.contains("edit_file")
        || lower == "edit"
        || lower.contains("write_file")
        || lower == "write"
    {
        "Edit".to_owned()
    } else if lower.contains("grep")
        || lower.contains("search")
        || lower == "glob"
        || lower.contains("find")
    {
        "Search".to_owned()
    } else if let (Some(srv), Some(t)) = (&tool.server, &tool.tool) {
        format!("{srv}.{t}")
    } else {
        tool.name.clone()
    };

    let target = cmd.clone().or(path).or(query);
    let output = json_str(
        result,
        &["output", "stdout", "stderr", "text", "error", "message"],
    )
    .or_else(|| json_str(state, &["output", "stdout", "stderr", "error"]))
    .map(str::to_owned);
    let failed = json_str(state, &["status"]) == Some("error")
        || json_str(state, &["status"]) == Some("failed")
        || json_str(result, &["error"]).is_some();

    (title, target, cmd, output, failed)
}

fn shorten_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() <= 3 {
        path.to_owned()
    } else {
        parts[parts.len() - 3..].join("/")
    }
}
