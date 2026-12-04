//! The owner's project context: `POST
//! /api/projects/{id}/context/{operation}` runs a context operation, such
//! as `todo_create` or `session_context`, as the owner in that project.
//! The body holds the operation's arguments, as the MCP tool takes them;
//! the reply is the tool's.

use laravel::http::Json;
use laravel::routing::{Params, Router};
use serde_json::Value;

use super::ApiJson;
use crate::context::{ContextActor, operations};
use crate::mcp::{refused, schema};

pub fn routes(route: &mut Router) {
    route.post("/projects/{project}/context/{operation}", run);
}

async fn run(
    Params((project_id, operation)): Params<(String, String)>,
    ApiJson(args): ApiJson<Value>,
) -> laravel::Result<Json<Value>> {
    let Some(input_schema) = operations::schema(&operation) else {
        return Err(laravel::abort_with(
            axum::http::StatusCode::NOT_FOUND,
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
    let actor = ContextActor::user(&project_id).await?;
    Ok(Json(
        operations::run_as_user(&operation, &actor, args).await?,
    ))
}
