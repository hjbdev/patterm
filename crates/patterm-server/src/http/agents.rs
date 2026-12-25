//! Reads of an Integrated agent's conversation, and the user's agent
//! launches, `POST /api/agents` (TypeScript `harness_launch`). Writes to a
//! running agent go over the `/api/events` socket, where only the
//! controlling client may send them.

use axum::Json;
use axum::extract::{Path, State};
use patterm_protocol::agents::{
    AgentConversation, AgentDelivery, DeliveryQuery, LaunchAgent, LaunchedAgent, OlderQuery,
    TaskOutputQuery,
};
use patterm_protocol::conversation::OlderPage;
use patterm_protocol::harness_host::Command;
use serde_json::Value;

use super::{ApiJson, ApiQuery, ApiRouter};
use crate::agents::start::{self, Request};
use crate::app::App;
use crate::error::{AppError, AppResult};

/// At most this many uploads go with a launch's first message.
const MAX_INITIAL_ATTACHMENTS: usize = 20;

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .post("/api/agents", launch)
        .get("/api/agents/{process}/conversation", conversation)
        .get("/api/agents/{process}/preview", preview)
        .get("/api/agents/{process}/older", older)
        .get("/api/agents/{process}/delivery", delivery)
        .get("/api/agents/{process}/tasks/{task}/output", task_output)
}

async fn conversation(
    State(app): State<App>,
    Path(process_id): Path<String>,
) -> AppResult<Json<AgentConversation>> {
    Ok(Json(app.agents.conversation(&app, &process_id).await?))
}

/// A bounded, speculative read of a local agent: no use, wake or control.
/// It is not in the relay allowlist, so a paired host's ID never reaches
/// another host; locally it names no running agent and is refused.
async fn preview(
    State(app): State<App>,
    Path(process_id): Path<String>,
) -> AppResult<Json<AgentConversation>> {
    Ok(Json(app.agents.preview(&app, &process_id).await?))
}

async fn older(
    State(app): State<App>,
    Path(process_id): Path<String>,
    ApiQuery(query): ApiQuery<OlderQuery>,
) -> AppResult<Json<OlderPage>> {
    Ok(Json(
        app.agents.older(&app, &process_id, &query.cursor).await?,
    ))
}

async fn delivery(
    State(app): State<App>,
    Path(process_id): Path<String>,
    ApiQuery(query): ApiQuery<DeliveryQuery>,
) -> AppResult<Json<AgentDelivery>> {
    let state = app
        .agents
        .delivery(&app, &process_id, &query.message_id)
        .await?;
    Ok(Json(AgentDelivery { state }))
}

async fn task_output(
    State(app): State<App>,
    Path((process_id, task_id)): Path<(String, String)>,
    ApiQuery(query): ApiQuery<TaskOutputQuery>,
) -> AppResult<Json<Value>> {
    Ok(Json(
        app.agents
            .command(
                &app,
                &process_id,
                Command::TaskOutput {
                    task_id,
                    since: query.since,
                    cursor: query.cursor,
                },
            )
            .await?,
    ))
}

#[derive(serde::Deserialize)]
struct LaunchQuery {
    figures: Option<String>,
}

/// Launches an installed harness for the user, as an orchestrator in the
/// project, and registers its session.
async fn launch(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<LaunchQuery>,
    ApiJson(input): ApiJson<LaunchAgent>,
) -> AppResult<Json<LaunchedAgent>> {
    if input.placement == Some(patterm_protocol::sandboxes::SessionPlacement::Sandbox) {
        let launched = crate::sandboxes::lifecycle::launch(
            &app,
            patterm_protocol::sandboxes::LaunchSandboxAgent {
                harness: input.harness,
                preset: input.preset,
                model: input.model,
                reasoning: input.reasoning,
                service_tier: input.service_tier,
                project_id: input.project_id,
                worktree_id: input.worktree_id,
                name: input.name,
                initial_prompt: input.initial_prompt,
                initial_attachments: input.initial_attachments,
            },
            query.figures.as_deref() == Some("rune"),
        )
        .await?;
        return Ok(Json(LaunchedAgent {
            session_id: launched.session_id,
            process_id: launched.process_id,
            harness: launched.harness,
            name: launched.name,
            placement: Some(launched.placement),
            sandbox_id: Some(launched.sandbox_id),
        }));
    }
    let preset = trimmed("preset", input.preset, 160)?;
    let model = trimmed("model", input.model, 160)?;
    let reasoning = trimmed("reasoning", input.reasoning, 60)?;
    let service_tier = trimmed("service_tier", input.service_tier, 60)?;
    if input.harness.is_none() && preset.is_none() {
        return Err(AppError::refused("harness or preset is required"));
    }
    if input.project_id.is_empty() {
        return Err(AppError::refused("project_id is required"));
    }
    if input.initial_attachments.len() > MAX_INITIAL_ATTACHMENTS {
        return Err(AppError::refused(format!(
            "initial_attachments holds at most {MAX_INITIAL_ATTACHMENTS} files"
        )));
    }
    let project: Option<i64> = sqlx::query_scalar("select 1 from projects where id = ?")
        .bind(&input.project_id)
        .fetch_optional(app.db.read())
        .await?;
    if project.is_none() {
        return Err(AppError::refused(format!(
            "unknown project: {}",
            input.project_id
        )));
    }
    let worktree_id = input.worktree_id.filter(|id| !id.is_empty());
    if let Some(worktree_id) = &worktree_id {
        let found: Option<i64> =
            sqlx::query_scalar("select 1 from worktrees where id = ? and project_id = ?")
                .bind(worktree_id)
                .bind(&input.project_id)
                .fetch_optional(app.db.read())
                .await?;
        if found.is_none() {
            return Err(AppError::refused(format!(
                "unknown worktree: {worktree_id}"
            )));
        }
    }
    let launched = start::start_with_display(
        &app,
        Request {
            harness: input.harness,
            preset,
            model,
            reasoning,
            service_tier,
            project_id: input.project_id,
            worktree_id,
            session_role: "orchestrator".to_owned(),
            name: input.name.filter(|name| !name.trim().is_empty()),
            initial_prompt: input.initial_prompt,
            initial_attachments: input.initial_attachments,
            ..Request::default()
        },
        query.figures.as_deref() == Some("rune"),
    )
    .await?;
    Ok(Json(LaunchedAgent {
        session_id: launched.session_id,
        process_id: launched.process_id,
        harness: launched.harness,
        name: launched.name,
        placement: None,
        sandbox_id: None,
    }))
}

/// A choice given as text: trimmed, never blank, and at most `max`
/// characters.
fn trimmed(field: &str, value: Option<String>, max: usize) -> AppResult<Option<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value.trim();
    if value.is_empty() {
        return Err(AppError::refused(format!("{field} must not be blank")));
    }
    if value.chars().count() > max {
        return Err(AppError::refused(format!(
            "{field} must be at most {max} characters"
        )));
    }
    Ok(Some(value.to_owned()))
}
