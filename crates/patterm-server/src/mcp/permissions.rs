//! What code mode may call without asking: the owner's saved policy for a
//! tool, else its default.

use std::collections::HashMap;

use laravel::db;
use serde::Serialize;

use super::registry::{Effect, Tool};
use crate::database::APP_READ;

/// Patterm's own tools, among the MCP servers code mode reaches.
pub const PATTERM_SERVER: &str = "patterm";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    Allow,
    Ask,
    Deny,
}

impl Policy {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "allow" => Some(Self::Allow),
            "ask" => Some(Self::Ask),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }

    /// A Patterm tool's default: destructive tools ask, others run.
    pub fn default_for(tool: &Tool) -> Self {
        if tool.effect == Effect::Destructive {
            Self::Ask
        } else {
            Self::Allow
        }
    }
}

/// The saved policies for Patterm's tools, read once per `help` or
/// `execute`.
pub struct Policies(HashMap<String, Policy>);

impl Policies {
    pub async fn load() -> laravel::Result<Self> {
        #[derive(db::FromRow)]
        struct Saved {
            tool_name: String,
            policy: String,
        }
        let rows = db::connection(APP_READ)?
            .query("select tool_name, policy from mcp_tool_permissions where server_key = ?")
            .bind(PATTERM_SERVER)
            .select_as::<Saved>()
            .await?;
        Ok(Self(
            rows.into_iter()
                .filter_map(|row| Policy::parse(&row.policy).map(|policy| (row.tool_name, policy)))
                .collect(),
        ))
    }

    pub fn effective(&self, tool: &Tool) -> Policy {
        self.0
            .get(tool.name)
            .copied()
            .unwrap_or_else(|| Policy::default_for(tool))
    }
}

/// Whether code mode may run `tool` now, or why not.
pub async fn authorize(tool: &Tool) -> laravel::Result<Result<(), String>> {
    let saved: Option<String> = db::connection(APP_READ)?
        .query("select policy from mcp_tool_permissions where server_key = ? and tool_name = ?")
        .bind(PATTERM_SERVER)
        .bind(tool.name)
        .scalar()
        .await?;
    let policy = saved
        .as_deref()
        .and_then(Policy::parse)
        .unwrap_or_else(|| Policy::default_for(tool));
    Ok(match policy {
        Policy::Allow => Ok(()),
        Policy::Deny => Err(format!(
            "Tool {PATTERM_SERVER}.{} is blocked by your MCP tool permission settings.",
            tool.name
        )),
        // Approving a call in the conversation arrives with the harness
        // drivers (M4); until then, as for a call without a process, the
        // owner allows the tool in settings first.
        Policy::Ask => Err(format!(
            "Tool {PATTERM_SERVER}.{} requires approval. Allow it in Settings → MCP servers first.",
            tool.name
        )),
    })
}
