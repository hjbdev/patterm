//! `GET /api/commands`, with the client's context as its query, and
//! `POST /api/commands/run`.

use axum::Json;
use axum::extract::State;
use patterm_protocol::palette::{CommandContext, CommandList, CommandResult, RunCommand};

use super::{ApiJson, ApiQuery, ApiRouter};
use crate::app::App;
use crate::error::AppResult;
use crate::palette;

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .get("/api/commands", list)
        .post("/api/commands/run", run)
}

async fn list(
    State(app): State<App>,
    ApiQuery(context): ApiQuery<CommandContext>,
) -> AppResult<Json<CommandList>> {
    Ok(Json(palette::list(&app, &context).await?))
}

async fn run(
    State(app): State<App>,
    ApiJson(request): ApiJson<RunCommand>,
) -> AppResult<Json<CommandResult>> {
    Ok(Json(palette::run(&app, request).await?))
}
