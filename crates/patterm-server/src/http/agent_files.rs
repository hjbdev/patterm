//! `GET /api/agents/{process}/files`: the @ picker's search in an
//! Integrated agent's working directory (`integrated_files_search`).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use patterm_protocol::agents::{FilesQuery, WorktreeFile};

use super::ApiQuery;
use crate::app::App;
use crate::error::{AppError, AppResult};

pub fn routes() -> Router<App> {
    Router::new().route("/api/agents/{process}/files", get(files))
}

async fn files(
    State(app): State<App>,
    Path(process_id): Path<String>,
    ApiQuery(query): ApiQuery<FilesQuery>,
) -> AppResult<Json<Vec<WorktreeFile>>> {
    let text = query.query.unwrap_or_default();
    if text.encode_utf16().count() > 200 {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The query must be at most 200 characters",
        ));
    }
    if query.limit.is_some_and(|limit| !(1..=50).contains(&limit)) {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The limit must be between 1 and 50",
        ));
    }
    Ok(Json(
        app.worktree_files
            .search(&app.db, &process_id, &text, query.limit)
            .await?,
    ))
}
