//! Reads of an Integrated agent's conversation, and the user's agent
//! launches, `POST /api/agents` (TypeScript `harness_launch`). Writes to a
//! running agent go over the `/api/events` socket, where only the
//! controlling client may send them.

use laravel::container::Inject;
use laravel::db;
use laravel::http::Json;
use laravel::http::StatusCode;
use laravel::routing::{Params, Router};
use patterm_protocol::agents::{
    AgentConversation, AgentDelivery, DeliveryQuery, LaunchAgent, LaunchedAgent, OlderQuery,
    TaskOutputQuery,
};
use patterm_protocol::conversation::OlderPage;
use patterm_protocol::harness_host::Command;
use serde_json::Value;

use super::{ApiJson, ApiQuery};
use crate::agents::Agents;
use crate::agents::start::{self, Request};
use crate::database::APP_READ;

/// At most this many uploads go with a launch's first message.
const MAX_INITIAL_ATTACHMENTS: usize = 20;

pub fn routes(route: &mut Router) {
    route.post("/agents", launch);
    route.get("/agents/{process}/conversation", conversation);
    route.get("/agents/{process}/older", older);
    route.get("/agents/{process}/delivery", delivery);
    route.get("/agents/{process}/tasks/{task}/output", task_output);
}

async fn conversation(
    agents: Inject<Agents>,
    Params(process_id): Params<String>,
) -> laravel::Result<Json<AgentConversation>> {
    Ok(Json(agents.conversation(&process_id).await?))
}

async fn older(
    agents: Inject<Agents>,
    Params(process_id): Params<String>,
    ApiQuery(query): ApiQuery<OlderQuery>,
) -> laravel::Result<Json<OlderPage>> {
    Ok(Json(agents.older(&process_id, &query.cursor).await?))
}

async fn delivery(
    agents: Inject<Agents>,
    Params(process_id): Params<String>,
    ApiQuery(query): ApiQuery<DeliveryQuery>,
) -> laravel::Result<Json<AgentDelivery>> {
    let agents: std::sync::Arc<Agents> = agents.into();
    let state = agents.delivery(&process_id, &query.message_id).await?;
    Ok(Json(AgentDelivery { state }))
}

async fn task_output(
    agents: Inject<Agents>,
    Params((process_id, task_id)): Params<(String, String)>,
    ApiQuery(query): ApiQuery<TaskOutputQuery>,
) -> laravel::Result<Json<Value>> {
    Ok(Json(
        agents
            .command(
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

/// Launches an installed harness for the user, as an orchestrator in the
/// project, and registers its session.
async fn launch(ApiJson(input): ApiJson<LaunchAgent>) -> laravel::Result<Json<LaunchedAgent>> {
    let preset = trimmed("preset", input.preset, 160)?;
    let model = trimmed("model", input.model, 160)?;
    let reasoning = trimmed("reasoning", input.reasoning, 60)?;
    let service_tier = trimmed("service_tier", input.service_tier, 60)?;
    if input.harness.is_none() && preset.is_none() {
        return Err(unprocessable("harness or preset is required"));
    }
    if input.project_id.is_empty() {
        return Err(unprocessable("project_id is required"));
    }
    if input.initial_attachments.len() > MAX_INITIAL_ATTACHMENTS {
        return Err(unprocessable(format!(
            "initial_attachments holds at most {MAX_INITIAL_ATTACHMENTS} files"
        )));
    }
    let read = db::connection(APP_READ)?;
    let project: Option<i64> = read
        .query("select 1 from projects where id = ?")
        .bind(&input.project_id)
        .scalar()
        .await?;
    if project.is_none() {
        return Err(unprocessable(format!(
            "unknown project: {}",
            input.project_id
        )));
    }
    let worktree_id = input.worktree_id.filter(|id| !id.is_empty());
    if let Some(worktree_id) = &worktree_id {
        let found: Option<i64> = read
            .query("select 1 from worktrees where id = ? and project_id = ?")
            .bind(worktree_id)
            .bind(&input.project_id)
            .scalar()
            .await?;
        if found.is_none() {
            return Err(unprocessable(format!("unknown worktree: {worktree_id}")));
        }
    }
    let launched = start::start(Request {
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
    })
    .await?;
    Ok(Json(LaunchedAgent {
        session_id: launched.session_id,
        process_id: launched.process_id,
        harness: launched.harness,
        name: launched.name,
    }))
}

/// A choice given as text: trimmed, never blank, and at most `max`
/// characters.
fn trimmed(field: &str, value: Option<String>, max: usize) -> laravel::Result<Option<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value.trim();
    if value.is_empty() {
        return Err(unprocessable(format!("{field} must not be blank")));
    }
    if value.chars().count() > max {
        return Err(unprocessable(format!(
            "{field} must be at most {max} characters"
        )));
    }
    Ok(Some(value.to_owned()))
}

fn unprocessable(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}
