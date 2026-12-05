//! The owner's project context: `POST
//! /api/projects/{id}/context/{operation}` runs a context operation, such
//! as `todo_create` or `session_context`, as the owner in that project.
//! The body holds the operation's arguments, as the MCP tool takes them;
//! the reply is the tool's.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::Value;

use super::ApiJson;
use crate::app::App;
use crate::context::{ContextActor, operations};
use crate::error::{AppError, AppResult};
use crate::mcp::{refused, schema};

pub fn routes() -> Router<App> {
    Router::new().route("/api/projects/{project}/context/{operation}", post(run))
}

async fn run(
    State(app): State<App>,
    Path((project_id, operation)): Path<(String, String)>,
    ApiJson(args): ApiJson<Value>,
) -> AppResult<Json<Value>> {
    let Some(input_schema) = operations::schema(&operation) else {
        return Err(AppError::http(
            StatusCode::NOT_FOUND,
            format!("unknown context operation: {operation}"),
        ));
    };
    let mut args = match args {
        Value::Null => Value::Object(Default::default()),
        args => args,
    };
    if let Value::Object(fields) = &mut args {
        fields.insert("project_id".to_owned(), Value::String(project_id.clone()));
    }
    schema::validate(&input_schema, &args)
        .map_err(|problem| refused(format!("invalid arguments for {operation}: {problem}")))?;
    let actor = ContextActor::user(&app.db, &project_id).await?;
    Ok(Json(
        operations::run_as_user(&app, &operation, &actor, args).await?,
    ))
}
