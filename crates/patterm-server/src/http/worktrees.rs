//! A project's worktrees: `GET` and `POST /api/projects/{id}/worktrees`,
//! `POST .../worktrees/link`, and `DELETE /api/worktrees/{id}`, which
//! forgets the record and keeps the directory and branch. Their changes:
//! `GET /api/worktrees/{id}/diff` and `.../diff/file`.

use axum::extract::{Path, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use patterm_protocol::diffs::{DiffFileContents, DiffFileQuery, DiffQuery, DiffSummary};
use patterm_protocol::worktrees::{
    AbandonedWorktree, CreateWorktree, CreatedWorktree, LinkWorktree, WorktreeList,
};

use super::{ApiJson, ApiQuery};
use crate::app::App;
use crate::error::AppResult;
use crate::timeline::Actor;
use crate::{projects, worktrees};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/projects/{project}/worktrees", get(list).post(create))
        .route("/api/projects/{project}/worktrees/link", post(link))
        .route("/api/worktrees/{worktree}", delete(abandon))
        .route("/api/worktrees/{worktree}/diff", get(diff))
        .route("/api/worktrees/{worktree}/diff/file", get(diff_file))
}

async fn list(
    State(app): State<App>,
    Path(project_id): Path<String>,
) -> AppResult<Json<WorktreeList>> {
    projects::find(&app.db, &project_id).await?;
    let worktrees = worktrees::list(&app.db, &project_id).await?;
    Ok(Json(WorktreeList {
        worktrees: worktrees.into_iter().map(Into::into).collect(),
    }))
}

async fn create(
    State(app): State<App>,
    Path(project_id): Path<String>,
    ApiJson(input): ApiJson<CreateWorktree>,
) -> AppResult<Json<CreatedWorktree>> {
    Ok(Json(
        worktrees::create(&app, &project_id, input, &Actor::user()).await?,
    ))
}

async fn link(
    State(app): State<App>,
    Path(project_id): Path<String>,
    ApiJson(input): ApiJson<LinkWorktree>,
) -> AppResult<Json<CreatedWorktree>> {
    Ok(Json(
        worktrees::link(&app, &project_id, input, &Actor::user()).await?,
    ))
}

async fn abandon(
    State(app): State<App>,
    Path(id): Path<String>,
) -> AppResult<Json<AbandonedWorktree>> {
    Ok(Json(worktrees::abandon(&app, &id, &Actor::user()).await?))
}

async fn diff(
    State(app): State<App>,
    Path(id): Path<String>,
    ApiQuery(query): ApiQuery<DiffQuery>,
) -> AppResult<Json<DiffSummary>> {
    Ok(Json(
        app.diffs
            .current(&app.db, &id, query.scope.unwrap_or_default())
            .await?,
    ))
}

async fn diff_file(
    State(app): State<App>,
    Path(id): Path<String>,
    ApiQuery(query): ApiQuery<DiffFileQuery>,
) -> AppResult<Json<DiffFileContents>> {
    Ok(Json(
        app.diffs
            .file(&app.db, &id, query.scope.unwrap_or_default(), &query.path)
            .await?,
    ))
}
