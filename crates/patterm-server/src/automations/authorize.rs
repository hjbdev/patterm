//! Creation-time capability verification & interactive owner approval for
//! Psychoscript automations.
//!
//! - Scanned scripts with `deny`-policy tools, hidden/admin tools, or out-of-scope
//!   tools fail fast and never persist.
//! - Scripts using `allow`-only Patterm/MCP tools save without prompting.
//! - Scripts using `shell`, `fetch`, or any `ask`-policy tool request a single
//!   creation-time owner approval via `app.approvals.ask_automation(...)` when
//!   created by a running agent/bot session.

use std::collections::HashSet;

use patterm_mcp_client::Error as McpClientError;
use patterm_protocol::mcp_servers::McpToolPolicy;

use super::scan::{self, ScanResult};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::mcp::code_mode::{self, ExternalServer, external_policy, external_servers};
use crate::mcp::permissions::{self, PATTERM_SERVER, Policies};
use crate::mcp::{Caller, Tools};

#[derive(Clone, Debug)]
pub struct AuthorizedCode {
    pub capabilities: Vec<String>,
    pub script_hash: String,
    pub needs_approval: bool,
}

/// Scans `code` and verifies every referenced capability against `Policies`,
/// caller visibility, and (when required for agent callers) owner approval.
#[allow(clippy::too_many_arguments)]
pub async fn authorize_code(
    app: &App,
    tools: &Tools,
    caller: Option<&Caller>,
    name: &str,
    trigger_summary: &str,
    code: &str,
    args: Option<&serde_json::Value>,
    cwd: Option<&str>,
) -> AppResult<AuthorizedCode> {
    let externals = external_servers(app).await?;
    let known_ns: HashSet<String> = externals
        .iter()
        .map(|entry| entry.namespace.clone())
        .collect();
    let ScanResult {
        capabilities,
        script_hash: _,
    } = scan::scan_script(code, &known_ns)?;
    let script_hash = scan::script_inputs_hash(code, args);

    let policies = Policies::load(&app.db).await?;
    let mut needs_approval = false;

    for cap in &capabilities {
        if cap == "shell" || cap == "fetch" {
            needs_approval = true;
            continue;
        }
        let Some((ns, tool_name)) = cap.split_once('.') else {
            return Err(AppError::refused(format!("invalid capability: {cap}")));
        };
        if ns == PATTERM_SERVER {
            if check_patterm_tool(tools, caller, &policies, tool_name)? == McpToolPolicy::Ask {
                needs_approval = true;
            }
            continue;
        }
        let Some(server) = externals.iter().find(|entry| entry.namespace == ns) else {
            return Err(AppError::refused(format!(
                "unknown MCP namespace '{ns}' in automation script"
            )));
        };
        if check_external_tool(app, server, tool_name).await? == McpToolPolicy::Ask {
            needs_approval = true;
        }
    }

    if needs_approval && let Some(caller) = caller {
        let process_id = caller.process_id.as_deref().ok_or_else(|| {
            AppError::refused(
                "Creating an automation with shell, fetch, or ask-policy tools requires an interactive agent session or UI",
            )
        })?;
        app.approvals
            .ask_automation(
                app,
                process_id,
                name,
                trigger_summary,
                &capabilities,
                code,
                args,
                cwd,
            )
            .await
            .map_err(AppError::refused)?;
    }

    Ok(AuthorizedCode {
        capabilities,
        script_hash,
        needs_approval,
    })
}

fn check_patterm_tool(
    tools: &Tools,
    caller: Option<&Caller>,
    policies: &Policies,
    tool_name: &str,
) -> AppResult<McpToolPolicy> {
    if tool_name == "execute" {
        return Err(AppError::refused(
            "Automation scripts already run in Psychoscript; call patterm.<tool> directly instead of execute",
        ));
    }
    let tool = match caller {
        Some(caller) => tools.public(tool_name, caller)?,
        None => tools
            .get(tool_name)
            .filter(|tool| !tool.hidden)
            .ok_or_else(|| {
                AppError::refused(format!("unknown Patterm tool: patterm.{tool_name}"))
            })?,
    };
    let policy = policies.effective(tool);
    if policy == McpToolPolicy::Deny {
        return Err(AppError::refused(format!(
            "Tool patterm.{tool_name} is blocked by your MCP tool permission settings"
        )));
    }
    Ok(policy)
}

async fn check_external_tool(
    app: &App,
    server: &ExternalServer,
    tool_name: &str,
) -> AppResult<McpToolPolicy> {
    let hub = &app.external.get()?.hub;
    if let Some(cached) = hub.cached_tools(&server.id) {
        let descriptor = cached
            .iter()
            .find(|tool| tool.name == tool_name)
            .ok_or_else(|| {
                AppError::refused(format!(
                    "Unknown tool {}.{} on MCP server {}",
                    server.namespace, tool_name, server.name
                ))
            })?;
        let policy = external_policy(&app.db, &server.id, descriptor).await?;
        if policy == McpToolPolicy::Deny {
            return Err(AppError::refused(format!(
                "Tool {}.{} is blocked by your MCP tool permission settings",
                server.name, tool_name
            )));
        }
        return Ok(policy);
    }

    let saved = permissions::tool_policy(&app.db, &server.id, tool_name).await?;
    if saved == Some(McpToolPolicy::Deny) {
        return Err(AppError::refused(format!(
            "Tool {}.{} is blocked by your MCP tool permission settings",
            server.name, tool_name
        )));
    }

    match hub.prepare_call(&server.id, tool_name).await {
        Ok(prepared) => {
            let descriptor = prepared.tool.ok_or_else(|| {
                AppError::refused(format!(
                    "Unknown tool {}.{} on MCP server {}",
                    server.namespace, tool_name, server.name
                ))
            })?;
            let policy = external_policy(&app.db, &server.id, &descriptor).await?;
            if policy == McpToolPolicy::Deny {
                return Err(AppError::refused(format!(
                    "Tool {}.{} is blocked by your MCP tool permission settings",
                    server.name, tool_name
                )));
            }
            Ok(policy)
        }
        Err(
            McpClientError::Connect(_)
            | McpClientError::Disabled(_)
            | McpClientError::UnknownServer(_),
        ) => {
            // If the MCP server isn't reachable right now, fall back to saved override
            // or conservative `Ask` so creation still validates safely.
            Ok(saved.unwrap_or(McpToolPolicy::Ask))
        }
        Err(error) => Err(AppError::refused(format!(
            "Could not verify tool {}.{}: {error}",
            server.name, tool_name
        ))),
    }
}

/// Validates and returns known external server namespaces for quick inspection.
#[allow(dead_code)]
pub async fn known_namespaces(app: &App) -> AppResult<HashSet<String>> {
    Ok(code_mode::external_servers(app)
        .await?
        .into_iter()
        .map(|entry| entry.namespace)
        .collect())
}
