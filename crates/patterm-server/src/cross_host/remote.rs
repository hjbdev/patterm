use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqliteConnection;

use super::{READ_TIMEOUT, REMOTE_READ_TOOLS, REMOTE_ROUTINE_TOOLS};
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::pairing::hosts::{self, valid_host_name};
use crate::pairing::projects;

/// `workstation:process_7`: an agent on a paired host.
#[derive(Clone, Debug)]
pub struct RemoteAddress {
    pub host_id: String,
    pub name: String,
    pub process_id: String,
    pub address: String,
}

/// Reads `value` as another host's agent. `None` for a local process ID,
/// including one written with this host's own name, as a peer's prompt
/// would. A host name nobody is paired with is refused.
pub async fn parse_address(db: &Database, value: &str) -> AppResult<Option<RemoteAddress>> {
    let Some((name, process_id)) = value.split_once(':') else {
        return Ok(None);
    };
    if !valid_host_name(name) || process_id.is_empty() || process_id.contains(':') {
        return Ok(None);
    }
    if name == hosts::identity(db).await?.name {
        return Ok(None);
    }
    let peer = host_named(db, name).await?;
    Ok(Some(RemoteAddress {
        address: format!("{name}:{process_id}"),
        host_id: peer.host_id,
        name: peer.name,
        process_id: process_id.to_owned(),
    }))
}

/// A process ID as this host stores it, without its own name in front.
pub async fn local_process_id(db: &Database, value: &str) -> AppResult<String> {
    let prefix = format!("{}:", hosts::identity(db).await?.name);
    Ok(value.strip_prefix(&prefix).unwrap_or(value).to_owned())
}

/// The paired host called `name`.
pub async fn host_named(db: &Database, name: &str) -> AppResult<hosts::Peer> {
    let peers = hosts::peers(db).await?;
    if let Some(peer) = peers.iter().find(|peer| peer.name == name) {
        return Ok(peer.clone());
    }
    let names: Vec<&str> = peers.iter().map(|peer| peer.name.as_str()).collect();
    Err(AppError::refused(format!(
        "No paired host is called {name}. Paired hosts: {}.",
        if names.is_empty() {
            "none".to_owned()
        } else {
            names.join(", ")
        }
    )))
}

/// The project on the other host that a local project is linked to.
pub async fn remote_project(
    db: &Database,
    host_id: &str,
    project_id: &str,
) -> AppResult<String> {
    if let Some(remote) = projects::remote_project_on(db.read(), host_id, project_id).await? {
        return Ok(remote);
    }
    let name = peer_name(db, host_id).await?;
    Err(AppError::refused(format!(
        "This project is not linked with {name}. Link it in Settings → Hosts."
    )))
}

pub(crate) async fn remote_project_in(
    tx: &mut SqliteConnection,
    host_id: &str,
    project_id: &str,
) -> AppResult<String> {
    if let Some(remote) = projects::remote_project_on(&mut *tx, host_id, project_id).await? {
        return Ok(remote);
    }
    let name: Option<String> = sqlx::query_scalar(
        "select name from paired_hosts where host_id = ?
         union all
         select name from peer_grants where host_id = ? and revoked_at is null
         limit 1",
    )
    .bind(host_id)
    .bind(host_id)
    .fetch_optional(&mut *tx)
    .await?;
    let name = name.unwrap_or_else(|| "that host".to_owned());
    Err(AppError::refused(format!(
        "This project is not linked with {name}. Link it in Settings → Hosts."
    )))
}

pub(super) async fn peer_name(db: &Database, host_id: &str) -> AppResult<String> {
    Ok(hosts::peer(db, host_id)
        .await?
        .map_or_else(|| "another host".to_owned(), |peer| peer.name))
}

/// Runs a read tool on another host, in the project linked with
/// `project_id`.
pub async fn read(
    app: &App,
    project_id: &str,
    host_id: &str,
    tool: &str,
    arguments: Value,
) -> AppResult<Value> {
    if !REMOTE_READ_TOOLS.contains(&tool) {
        return Err(AppError::refused(format!(
            "{tool} cannot run on another host. Agents on other hosts can only be read and messaged."
        )));
    }
    let remote = remote_project(&app.db, host_id, project_id).await?;
    let name = peer_name(&app.db, host_id).await?;
    app.peers
        .request(
            host_id,
            "agents.read",
            Some(json!({ "project_id": remote, "tool": tool, "arguments": arguments })),
            READ_TIMEOUT,
        )
        .await
        .map_err(|error| error.for_agent(&name))
}

/// The agent a routine made on another host belongs to.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutineAgent {
    pub session_id: String,
    pub process_id: Option<String>,
    pub name: String,
}

/// Saves or reads routines on another host, in the project linked with
/// `project_id`. The routine tools' `host` argument reaches this through
/// the registry's router (`mcp::tools::hosts::route`).
pub async fn routine(
    app: &App,
    project_id: &str,
    host_id: &str,
    tool: &str,
    arguments: Value,
    agent: RoutineAgent,
) -> AppResult<Value> {
    if !REMOTE_ROUTINE_TOOLS.contains(&tool) {
        return Err(AppError::refused(format!("{tool} cannot run on another host.")));
    }
    let remote = remote_project(&app.db, host_id, project_id).await?;
    let name = peer_name(&app.db, host_id).await?;
    app.peers
        .request(
            host_id,
            "agents.routine",
            Some(json!({
                "project_id": remote,
                "tool": tool,
                "arguments": arguments,
                "agent": agent,
            })),
            READ_TIMEOUT,
        )
        .await
        .map_err(|error| error.for_agent(&name))
}

/// Agents on the hosts `project_id` is linked with, addressed as
/// host:process, and the linked hosts that didn't answer.
pub async fn remote_processes(
    app: &App,
    project_id: &str,
    arguments: Value,
) -> AppResult<(Vec<Value>, Vec<String>)> {
    let mut listed = Vec::new();
    for link in projects::links(&app.db, None).await? {
        if link.project_id != project_id {
            continue;
        }
        let Some(host) = hosts::peer(&app.db, &link.host_id).await? else {
            continue;
        };
        let arguments = arguments.clone();
        listed.push(async move {
            let result = read(
                app,
                project_id,
                &host.host_id,
                "list_processes",
                arguments,
            )
            .await;
            (host, result)
        });
    }
    let mut processes = Vec::new();
    let mut unavailable = Vec::new();
    for (host, result) in futures_util::future::join_all(listed).await {
        let Ok(result) = result else {
            unavailable.push(host.name);
            continue;
        };
        for row in result["processes"].as_array().into_iter().flatten() {
            let Value::Object(mut row) = row.clone() else {
                continue;
            };
            let process = row.get("process_id").map(display).unwrap_or_default();
            row.insert(
                "process_id".to_owned(),
                json!(format!("{}:{process}", host.name)),
            );
            if let Some(parent) = row.get("parent_process_id").and_then(Value::as_str) {
                let parent = format!("{}:{parent}", host.name);
                row.insert("parent_process_id".to_owned(), json!(parent));
            }
            row.insert("is_current".to_owned(), json!(false));
            row.insert("host".to_owned(), json!(host.name));
            processes.push(Value::Object(row));
        }
    }
    unavailable.sort();
    Ok((processes, unavailable))
}

/// JavaScript's `String(value)`, for IDs.
fn display(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

