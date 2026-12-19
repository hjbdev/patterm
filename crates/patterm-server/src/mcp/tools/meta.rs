//! Tools about the caller itself, and the tools it can call.

use std::borrow::Cow;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use crate::error::AppResult;
use crate::mcp::code_mode::{self, DEFAULT_TIMEOUT_SECONDS};
use crate::mcp::{Call, Caller, Registry};

const DIRECT_HELP: &str =
    "Return one tool's schema and usage notes, or list the Patterm tools you can call.";
const CODE_MODE_HELP: &str = "Inspect or search tools across Patterm and configured external MCP servers. Without arguments it lists names with one-line descriptions; query adds signatures; tool gives one tool's full description, schema, usage notes and permission policy.";

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "whoami",
            "cli.meta",
            "Return caller identity, role, parent, and project metadata.",
        )
        .usage(&["Child agents are reported as sub-agent with their parent_process_id. They can spawn their own children for parts of their delegated task."])
        .reads()
        .handle(whoami);

    registry
        .tool("help", "meta", DIRECT_HELP)
        .describe(|caller| {
            if code_mode::lists_code_mode(caller) {
                Cow::Borrowed(CODE_MODE_HELP)
            } else {
                Cow::Borrowed(DIRECT_HELP)
            }
        })
        .usage(&["Pass tool for one tool's full schema, or query to narrow the list. In code-mode harnesses, pass server or \"server.tool\" to inspect external MCP servers."])
        .reads()
        .handle(help);

    registry
        .tool(
            "execute",
            "meta",
            "Run plain JavaScript in Patterm's confined sandbox to call peripheral Patterm tools (patterm.<tool>(args)) and external MCP servers (<server>.<tool>(args)), chaining or filtering results in one turn. Call help first to inspect available servers and tool signatures. Available namespaces: patterm.",
        )
        // With the external servers' namespaces.
        .describe(code_mode::execute_description)
        .unavailable(code_mode::execute_unavailable)
        // The tools it calls say what they change.
        .changes(&[])
        .handle(execute);
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct HelpArgs {
    /// A tool name (or "server.tool") for its full description, signature, schema, and permission policy. Omit to list tools.
    #[schemars(length(min = 1))]
    tool: Option<String>,
    /// List tools on one namespace, such as "patterm" or an external MCP server name.
    #[schemars(length(min = 1, max = 100))]
    server: Option<String>,
    /// Words that listed tools must all match across server, name, and description.
    #[schemars(length(max = 200))]
    query: Option<String>,
}

async fn help(call: Call, args: HelpArgs) -> AppResult<Value> {
    let (tool, server, query) = (
        args.tool.as_deref(),
        args.server.as_deref(),
        args.query.as_deref(),
    );
    if code_mode::uses_code_mode(&call.caller) {
        code_mode::help_code_mode(&call, tool, server, query).await
    } else {
        code_mode::help_direct(&call, tool, server, query)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExecuteArgs {
    /// Plain JavaScript (ES2024 strict mode, top-level await and return; no TypeScript syntax). Call tools as async methods on their namespace, e.g. return await patterm.todo_list({}).
    #[schemars(length(min = 1, max = 200_000))]
    code: String,
    /// Execution time limit in seconds (default 60, max 300). Pauses while waiting for user approval.
    #[serde(default = "default_timeout")]
    #[schemars(range(min = 1, max = 300))]
    timeout_seconds: u32,
}

fn default_timeout() -> u32 {
    DEFAULT_TIMEOUT_SECONDS
}

async fn execute(call: Call, args: ExecuteArgs) -> AppResult<Box<RawValue>> {
    code_mode::execute(call, &args.code, args.timeout_seconds).await
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WhoamiArgs {
    include_tools: Option<bool>,
}

/// Who an agent is, as `whoami` and `get_project_status` show it.
#[derive(Serialize)]
pub struct Identity {
    pub process_id: String,
    pub name: String,
    pub role: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_process_id: Option<String>,
    pub project: ProjectMeta,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available_tools: Option<Vec<&'static str>>,
}

#[derive(Serialize)]
pub struct ProjectMeta {
    pub key: String,
    pub path: String,
}

impl Identity {
    pub fn of(caller: &Caller) -> Self {
        Self {
            process_id: caller.process_id.clone().unwrap_or_default(),
            name: caller
                .title
                .clone()
                .unwrap_or_else(|| caller.session_id.clone()),
            role: caller.role(),
            parent_process_id: caller.parent_process_id.clone(),
            project: ProjectMeta {
                key: caller.project_id.clone(),
                path: caller.project_path.clone().unwrap_or_default(),
            },
            available_tools: None,
        }
    }
}

async fn whoami(call: Call, args: WhoamiArgs) -> AppResult<Identity> {
    let mut identity = Identity::of(&call.caller);
    if args.include_tools == Some(true) {
        identity.available_tools = Some(
            call.tools
                .listed(Some(&call.caller))
                .map(|tool| tool.name)
                .collect(),
        );
    }
    Ok(identity)
}
