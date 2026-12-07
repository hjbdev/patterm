//! Orientation in the caller's project: `get_project_status`.
//! `session_context` joins it once part 2's session worktrees are in.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::meta::{Identity, ProjectMeta};
use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::mcp::callers::bot_purview;
use crate::mcp::listing::{self, Active};
use crate::mcp::{Call, Caller, Registry};

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "get_project_status",
            "cli.project",
            "Return project, caller, and process orientation.",
        )
        .reads()
        .handle(project_status);
}

/// The TypeScript schema was `{type: "object"}`: `project_id`, for callers
/// that pick their project, isn't advertised.
#[derive(Deserialize, JsonSchema)]
struct StatusArgs {
    #[schemars(skip)]
    project_id: Option<String>,
}

async fn project_status(call: Call, args: StatusArgs) -> AppResult<Value> {
    let caller = &call.caller;
    let explicit = args.project_id.as_deref().filter(|id| !id.is_empty());
    if caller.has_workspace_scope() && explicit.is_none() {
        return workspace_overview(&call.app, caller).await;
    }
    if caller.is_bot() && explicit.is_none() {
        return bot_overview(&call.app.db, caller).await;
    }
    // A project agent always sees its own project, whatever it passes.
    let project_id = if caller.picks_project() {
        caller.project_for(&call.app.db, explicit).await?
    } else {
        Some(caller.project_id.clone())
    };
    let processes = listing::project_status(
        &call.app.db,
        project_id.as_deref(),
        caller.process_id.as_deref(),
    )
    .await?;
    let (remote, unavailable) =
        super::hosts::remote_rows(&call.app, caller, Some(&caller.project_id), json!({})).await?;
    let mut processes = processes
        .into_iter()
        .map(serde_json::to_value)
        .collect::<Result<Vec<_>, _>>()?;
    processes.extend(remote);
    // Another host's agents read without an identity here, as the
    // TypeScript server's external caller.
    let identity = if caller.session_role == "remote" {
        json!({ "process_id": "", "name": "external", "role": "orchestrator", "project": null })
    } else {
        serde_json::to_value(Identity::of(caller))?
    };
    let mut status = serde_json::to_value(Status {
        project: match project_id.as_deref() {
            Some(project_id) => project_meta(&call.app.db, project_id).await?,
            None => None,
        },
        caller: identity,
        current_process_id: caller.process_id.clone().unwrap_or_default(),
        processes,
    })?;
    if !unavailable.is_empty() {
        status["unavailable_hosts"] = json!(unavailable);
    }
    Ok(status)
}

#[derive(Serialize)]
struct Status {
    project: Option<ProjectMeta>,
    caller: Value,
    current_process_id: String,
    processes: Vec<Value>,
}

async fn project_meta(db: &Database, project_id: &str) -> AppResult<Option<ProjectMeta>> {
    let path: Option<String> = sqlx::query_scalar("select path from projects where id = ?")
        .bind(project_id)
        .fetch_optional(db.read())
        .await?;
    Ok(path.map(|path| ProjectMeta {
        key: project_id.to_owned(),
        path,
    }))
}

#[derive(Serialize)]
struct Overview {
    project_id: String,
    name: String,
    path: String,
    processes: Vec<Active>,
}

/// The owner's projects and what runs in each, oldest first.
async fn overviews(db: &Database, keep: impl Fn(&str) -> bool) -> AppResult<Vec<Overview>> {
    let mut overviews = Vec::new();
    for project in crate::projects::list(db).await? {
        if !keep(&project.id) {
            continue;
        }
        overviews.push(Overview {
            processes: listing::active(db, &project.id).await?,
            project_id: project.id,
            name: project.name,
            path: project.path,
        });
    }
    Ok(overviews)
}

/// The assistant's and workspace routines' view: every project, with the
/// notifications still open.
pub(super) async fn workspace_overview(app: &App, caller: &Caller) -> AppResult<Value> {
    let open = crate::notifications::list(
        &app.db,
        &patterm_protocol::notifications::NotificationListQuery {
            include_resolved: Some(false),
            limit: Some(50),
            ..Default::default()
        },
    )
    .await?;
    Ok(json!({
        "current_process_id": caller.process_id.clone().unwrap_or_default(),
        "projects": overviews(&app.db, |_| true).await?,
        "open_notifications": open.items,
    }))
}

/// A bot's own processes, and the user projects its settings name with
/// what runs there.
async fn bot_overview(db: &Database, caller: &Caller) -> AppResult<Value> {
    let purview = match caller.bot_id.as_deref() {
        Some(bot_id) => bot_purview(db, bot_id).await?,
        None => Default::default(),
    };
    Ok(json!({
        "current_process_id": caller.process_id.clone().unwrap_or_default(),
        "own": listing::active(db, &caller.project_id).await?,
        "projects": overviews(db, |project_id| purview.allows(project_id)).await?,
    }))
}
