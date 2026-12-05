//! A one-line label for a tool call, as the client's `toolActivityLabel`
//! writes it for a subagent's latest step: "Bash: npm test", "Read
//! src/a.ts", or an MCP call's server and tool.

use patterm_protocol::tool_family::{ToolFamily, opencode_bridge_tool};
use serde_json::{Map, Value};

pub(super) fn label(name: &str, input: &Map<String, Value>) -> String {
    let family = ToolFamily::classify(name, input.get("server").is_some_and(Value::is_string));
    let title = if family == ToolFamily::Generic && !name.is_empty() {
        name
    } else {
        family.title()
    };
    let target = target(family, name, input);
    let clip = |value: &str| {
        let line = value.trim().split('\n').next().unwrap_or_default();
        if line.encode_utf16().count() > 120 {
            let cut: String = line.chars().take(117).collect();
            format!("{cut}…")
        } else {
            line.to_owned()
        }
    };
    if family == ToolFamily::Mcp {
        return target.map_or_else(|| title.to_owned(), |target| clip(&target));
    }
    match (family, target) {
        (ToolFamily::Shell, Some(command)) => clip(&format!("{title}: {command}")),
        (_, Some(target)) => clip(&format!("{title} {target}")),
        (_, None) => title.to_owned(),
    }
}

fn target(family: ToolFamily, name: &str, input: &Map<String, Value>) -> Option<String> {
    let first = |keys: &[&str]| {
        keys.iter()
            .filter_map(|key| input.get(*key).and_then(Value::as_str))
            .find(|value| !value.is_empty())
            .map(str::to_owned)
    };
    match family {
        ToolFamily::Shell => first(&["command", "cmd", "CommandLine"]),
        ToolFamily::Read
        | ToolFamily::List
        | ToolFamily::Edit
        | ToolFamily::Write
        | ToolFamily::Patch => first(&[
            "file_path",
            "filePath",
            "path",
            "Path",
            "file",
            "target_file",
        ]),
        ToolFamily::Glob | ToolFamily::Grep => first(&["pattern", "query", "glob", "regex"]),
        ToolFamily::Web => first(&["url", "query"]),
        ToolFamily::Task => first(&[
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
        ]),
        ToolFamily::Skill => first(&["skill", "name", "id"]),
        ToolFamily::Mcp => {
            let (server, tool) = mcp_call(name, input);
            let joined = [server, tool]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(": ");
            (!joined.is_empty()).then_some(joined)
        }
        ToolFamily::Todo | ToolFamily::Handoff | ToolFamily::Generic => first(&[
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
        ])
        .or_else(|| {
            input
                .get("questions")
                .and_then(Value::as_array)
                .and_then(|questions| questions.first())
                .and_then(|question| question.get("question"))
                .and_then(Value::as_str)
                .filter(|question| !question.is_empty())
                .map(str::to_owned)
        }),
    }
}

// The server and tool an MCP call names: agy's `call_mcp_tool` wrapper
// carries them as arguments, otherwise the name does.
fn mcp_call(name: &str, input: &Map<String, Value>) -> (Option<String>, Option<String>) {
    let text = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    if let Some(tool) = text("ToolName") {
        return (text("ServerName"), Some(tool));
    }
    if let Some(rest) = name.strip_prefix("mcp__")
        && let Some((server, tool)) = rest.split_once("__")
    {
        return (Some(server.to_owned()), Some(tool.to_owned()));
    }
    if let Some(tool) = opencode_bridge_tool(name) {
        return (Some("patterm".into()), Some(tool.to_owned()));
    }
    (text("server"), text("tool").or_else(|| text("name")))
}
