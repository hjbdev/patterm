//! A one-line label for a tool call, as the client's `toolActivityLabel`
//! writes it for a subagent's latest step: "Bash: npm test", "Read
//! src/a.ts", or an MCP call's server and tool.

use serde_json::{Map, Value};

pub(super) fn label(name: &str, input: &Map<String, Value>) -> String {
    let family = family(name, input);
    let title = if family == "generic" && !name.is_empty() {
        name
    } else {
        title(family)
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
    if family == "mcp" {
        return target.map_or_else(|| title.to_owned(), |target| clip(&target));
    }
    match (family, target) {
        ("shell", Some(command)) => clip(&format!("{title}: {command}")),
        (_, Some(target)) => clip(&format!("{title} {target}")),
        (_, None) => title.to_owned(),
    }
}

fn family(name: &str, input: &Map<String, Value>) -> &'static str {
    let key: String = name
        .to_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    if key.starts_with("mcp") || name.contains("__") || opencode_bridge(name).is_some() {
        return "mcp";
    }
    match key.as_str() {
        "commandexecution" | "bash" | "shell" | "exec" | "command" | "run" | "runcommand"
        | "terminal" | "shellcommand" => "shell",
        "read" | "readfile" | "fileread" | "cat" | "view" => "read",
        "list" | "ls" | "listdir" | "listfiles" | "listdirectory" => "list",
        "glob" | "findfiles" | "fileglob" => "glob",
        "grep" | "ripgrep" | "search" | "searchfiles" => "grep",
        "edit" | "editfile" | "strreplace" | "multiedit" | "replace" => "edit",
        "write" | "writefile" | "createfile" | "create" | "save" => "write",
        "patch" | "applypatch" | "filechange" | "diff" => "patch",
        "webfetch" | "websearch" | "searchweb" | "fetch" | "browse" | "readwebpage" => "web",
        "task" | "agent" | "subagent" | "invokesubagent" | "runworkflow" | "workflow" | "swarm"
        | "delegate" | "subagentactivity" => "task",
        "todowrite" | "todoread" | "todo" | "updateplan" | "updatesteps" | "taskcreate"
        | "taskupdate" | "tasklist" | "taskget" => "todo",
        "enterplanmode" | "exitplanmode" => "handoff",
        "skill" | "useskill" => "skill",
        "mcptoolcall" | "dynamictoolcall" | "callmcptool" => "mcp",
        _ if input.get("server").is_some_and(Value::is_string) => "mcp",
        _ => "generic",
    }
}

fn title(family: &str) -> &'static str {
    match family {
        "shell" => "Bash",
        "read" => "Read",
        "list" => "List",
        "glob" => "Glob",
        "grep" => "Search",
        "edit" => "Edit",
        "write" => "Write",
        "patch" => "File changes",
        "web" => "Fetch",
        "task" => "Task",
        "todo" => "Todos",
        "handoff" => "Handoff",
        "skill" => "Skill",
        "mcp" => "MCP",
        _ => "Tool",
    }
}

fn target(family: &str, name: &str, input: &Map<String, Value>) -> Option<String> {
    let first = |keys: &[&str]| {
        keys.iter()
            .filter_map(|key| input.get(*key).and_then(Value::as_str))
            .find(|value| !value.is_empty())
            .map(str::to_owned)
    };
    match family {
        "shell" => first(&["command", "cmd", "CommandLine"]),
        "read" | "list" | "edit" | "write" | "patch" => first(&[
            "file_path",
            "filePath",
            "path",
            "Path",
            "file",
            "target_file",
        ]),
        "glob" | "grep" => first(&["pattern", "query", "glob", "regex"]),
        "web" => first(&["url", "query"]),
        "task" => first(&[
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
        "skill" => first(&["skill", "name", "id"]),
        "mcp" => {
            let (server, tool) = mcp_call(name, input);
            let joined = [server, tool]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(": ");
            (!joined.is_empty()).then_some(joined)
        }
        _ => first(&[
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
    if let Some(tool) = opencode_bridge(name) {
        return (Some("patterm".into()), Some(tool.to_owned()));
    }
    (text("server"), text("tool").or_else(|| text("name")))
}

fn opencode_bridge(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("patterm_")?;
    let (hash, tool) = rest.split_at_checked(12)?;
    let tool = tool.strip_prefix('_')?;
    (hash
        .bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        && !tool.is_empty())
    .then_some(tool)
}
