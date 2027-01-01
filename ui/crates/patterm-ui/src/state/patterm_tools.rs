//! How the transcript names Patterm's own MCP tools, so a call reads as "Spawn Agent"
//! instead of "MCP patterm: spawn_agent".

use serde_json::{Map, Value};

use super::conversation::capitalised;

/// Tools whose name alone reads badly, by the title they get instead.
const TITLES: &[(&str, &str)] = &[
    ("agent_request_reply", "Answer Request"),
    ("assistant_focus", "Read Focus"),
    ("assistant_focus_set", "Set Focus"),
    ("assistant_overview", "Read Overview"),
    ("automation_run_now", "Run Automation"),
    ("automation_runs", "List Automation Runs"),
    ("browser_fill_secret", "Fill Secret"),
    ("browser_request_help", "Request Browser Help"),
    ("diff_current", "Read Diff"),
    ("diff_file", "Read File Diff"),
    ("discord_reply", "Reply on Discord"),
    ("execute", "Run Code"),
    ("figure_render", "Render Figure"),
    ("get_conversation_output", "Read Conversation"),
    ("get_process_output", "Read Process Output"),
    ("harness_list", "List Harnesses"),
    ("harness_models", "List Models"),
    ("harness_presets", "List Presets"),
    ("help", "Look Up Tools"),
    ("history_grep", "Search History"),
    ("history_outline", "Outline History"),
    ("host_read", "Read Host"),
    ("html_preview", "Preview Figure"),
    ("html_render", "Render Figure"),
    ("parent_request_reply", "Answer Request"),
    ("report_to_parent", "Report to Parent"),
    ("routine_run_now", "Run Routine"),
    ("search_conversation_history", "Search History"),
    ("secret_run", "Run with Secret"),
    ("send_chat_message", "Message User"),
    ("send_message", "Message Agent"),
    ("session_context", "Read Context"),
    ("timer_fire_when_idle_all", "Set Timer"),
    ("timer_fire_when_idle_any", "Set Timer"),
    ("timer_fire_when_reported_all", "Set Timer"),
    ("timer_fire_when_reported_any", "Set Timer"),
    ("usage_summary", "Read Usage"),
    ("wait_for_pattern", "Wait for Output"),
    ("whoami", "Check Identity"),
];

/// Verbs that end a tool's name, as in `todo_create`, and lead its title.
const VERBS: &[&str] = &[
    "abandon", "acquire", "add", "append", "assign", "attach", "cancel", "create", "delete",
    "detach", "get", "link", "list", "open", "pause", "publish", "release", "remove", "rename",
    "renew", "request", "resume", "set", "unassign", "update", "write",
];

/// What a call is about, in the order it is looked for.
const TARGET_KEYS: &[&str] = &[
    "name",
    "title",
    "label",
    "preset",
    "agent",
    "query",
    "pattern",
    "message",
    "body",
    "summary",
    "command",
    "text",
    "url",
    "branch",
    "file_path",
    "path",
    "tool",
    "harness",
];

/// `spawn_agent` as "Spawn Agent", `todo_create` as "Create Todo", `todo_list` as
/// "List Todos". Tools added later get a title the same way.
pub fn title(tool: &str) -> String {
    let key = tool.trim().to_ascii_lowercase().replace('.', "_");
    if let Some((_, title)) = TITLES.iter().find(|(name, _)| *name == key) {
        return (*title).to_owned();
    }
    let mut words: Vec<String> =
        key.split('_').filter(|word| !word.is_empty()).map(str::to_owned).collect();
    if words.len() > 1
        && let Some(verb) = words.pop_if(|last| VERBS.contains(&last.as_str()))
    {
        if verb == "list"
            && let Some(noun) = words.last_mut()
        {
            noun.push('s');
        }
        words.insert(0, verb);
    }
    words.iter().map(|word| capitalised(word)).collect::<Vec<_>>().join(" ")
}

/// The first line of the argument that says what the call is about, or else what its reply
/// calls the thing it was given by ID.
pub fn target(args: &Map<String, Value>, reply: Option<&Value>) -> Option<String> {
    let line = |value: Option<&Value>| {
        let line = value?.as_str()?.lines().map(str::trim).find(|l| !l.is_empty())?;
        Some(line.to_owned())
    };
    TARGET_KEYS
        .iter()
        .find_map(|key| line(args.get(*key)))
        .or_else(|| ["title", "name"].iter().find_map(|key| line(reply?.get(*key))))
        .or_else(|| line(args.get("process_id")))
}

/// Who a message went to, for the end of its row.
pub fn recipient(args: &Map<String, Value>) -> Option<String> {
    Some(format!("to {}", args.get("target_process_id")?.as_str()?))
}

/// The tools a code-mode `execute` ran, from the calls its reply lists.
pub fn executed(reply: &Value) -> Option<String> {
    let mut names: Vec<String> = Vec::new();
    for call in reply.get("calls")?.as_array()? {
        let tool = call.get("tool")?.as_str()?;
        let name = match call.get("server")?.as_str()? {
            "patterm" => title(tool),
            server => format!("{server}: {tool}"),
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    (!names.is_empty()).then(|| names.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tools_read_as_actions() {
        for (tool, expected) in [
            ("spawn_agent", "Spawn Agent"),
            ("send_message", "Message Agent"),
            ("todo_create", "Create Todo"),
            ("todo_list", "List Todos"),
            ("todo.list", "List Todos"),
            ("todo_dependency_add", "Add Todo Dependency"),
            ("list_processes", "List Processes"),
            ("timer_fire_when_reported_all", "Set Timer"),
            ("search", "Search"),
            ("a_tool_added_later", "A Tool Added Later"),
        ] {
            assert_eq!(title(tool), expected);
        }
    }

    #[test]
    fn code_mode_names_each_tool_it_ran_once() {
        let reply = json!({ "ok": true, "calls": [
            { "server": "patterm", "tool": "todo_list", "ok": true },
            { "server": "erode", "tool": "list_issues", "ok": true },
            { "server": "patterm", "tool": "todo_list", "ok": true },
        ]});
        assert_eq!(executed(&reply).as_deref(), Some("List Todos, erode: list_issues"));
        assert_eq!(executed(&json!({ "ok": true, "calls": [] })), None);
    }
}
