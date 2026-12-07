//! Tool-call classification shared between transcript activity labels and
//! conversation text summaries.

/// Functional family inferred from a tool call's name and metadata.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToolFamily {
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

impl ToolFamily {
    /// Human-readable label for a tool family.
    pub const fn title(self) -> &'static str {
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

    /// Maps an ASCII-alphanumeric lowercased tool key to a built-in family.
    pub fn by_name(key: &str) -> Option<Self> {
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

    /// Classifies a tool call from its raw name and whether a server is set.
    pub fn classify(name: &str, has_server: bool) -> Self {
        let key = normalize_tool_key(name);
        if key.starts_with("mcp") || name.contains("__") || opencode_bridge_tool(name).is_some() {
            return Self::Mcp;
        }
        if let Some(family) = Self::by_name(&key) {
            return family;
        }
        if has_server {
            return Self::Mcp;
        }
        Self::Generic
    }
}

/// Strips non-alphanumeric characters and lowercases ASCII for tool matching.
pub fn normalize_tool_key(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|character| character.to_ascii_lowercase())
        .collect()
}

/// Extracts `<tool>` from OpenCode's `patterm_<12-hex>_<tool>` bridge tool name.
pub fn opencode_bridge_tool(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("patterm_")?;
    let (hash, tool) = rest.split_at_checked(12)?;
    let tool = tool.strip_prefix('_')?;
    (hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) && !tool.is_empty())
        .then_some(tool)
}
