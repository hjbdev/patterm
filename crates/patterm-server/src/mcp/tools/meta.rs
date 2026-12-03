//! Tools about the caller itself.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::mcp::{Call, Caller, Registry};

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

async fn whoami(call: Call, args: WhoamiArgs) -> laravel::Result<Identity> {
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
