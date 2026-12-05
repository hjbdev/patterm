//! `/api/projects`: list, create, rename, logos, snooze and remove; and
//! `/api/directories`, for choosing a new project's folder.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, put};
use axum::{Json, Router};
use patterm_protocol::directories::{DirectoryListing, DirectoryQuery};
use patterm_protocol::projects::{
    CreatedProject, LogoCandidates, NewProject, Project, ProjectLogo, ProjectRename,
};
use patterm_protocol::snooze::{ProjectSnoozed, ProjectWoke, SnoozeProject};

use super::{ApiJson, ApiQuery};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::timeline::Actor;
use crate::{directories, projects};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/projects", get(index).post(store))
        .route("/api/projects/{project}", delete(destroy))
        .route("/api/projects/{project}/name", put(rename))
        .route("/api/projects/{project}/logo-candidates", get(logo_candidates))
        .route("/api/projects/{project}/logo", put(set_logo))
        .route("/api/projects/{project}/snooze", put(snooze).delete(wake))
        .route("/api/directories", get(directories))
}

async fn index(State(app): State<App>) -> AppResult<Json<Vec<Project>>> {
    Ok(Json(projects::list(&app.db).await?))
}

async fn store(
    State(app): State<App>,
    ApiJson(input): ApiJson<NewProject>,
) -> AppResult<Json<CreatedProject>> {
    Ok(Json(projects::create(&app, input, &Actor::user()).await?))
}

async fn rename(
    State(app): State<App>,
    Path(project_id): Path<String>,
    ApiJson(input): ApiJson<ProjectRename>,
) -> AppResult<Json<Project>> {
    Ok(Json(
        projects::rename(&app, &project_id, &input.name, &Actor::user()).await?,
    ))
}

async fn destroy(
    State(app): State<App>,
    Path(project_id): Path<String>,
) -> AppResult<StatusCode> {
    // Once admitted, the removal owns the fence and its cleanup even if this
    // request's client disconnects. It must not be dropped with the handler.
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let project = project_id.clone();
    tokio::spawn(async move {
        let result = projects::remove(&app, &project, &Actor::user()).await;
        if let Err(error) = &result {
            tracing::warn!(%error, project, "removing the project failed");
        }
        let _ = sender.send(result);
    });
    match receiver.await {
        Ok(result) => result?,
        Err(_) => {
            return Err(AppError::msg(
                "the project removal stopped before it finished",
            ));
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn logo_candidates(
    State(app): State<App>,
    Path(project_id): Path<String>,
) -> AppResult<Json<LogoCandidates>> {
    Ok(Json(
        projects::logo::candidates(&app.db, &project_id).await?,
    ))
}

async fn set_logo(
    State(app): State<App>,
    Path(project_id): Path<String>,
    ApiJson(input): ApiJson<ProjectLogo>,
) -> AppResult<Json<Project>> {
    Ok(Json(
        projects::logo::set(&app, &project_id, input.logo, &Actor::user()).await?,
    ))
}

/// Snoozes a project until a time, holding its notifications.
async fn snooze(
    State(app): State<App>,
    Path(project_id): Path<String>,
    ApiJson(input): ApiJson<SnoozeProject>,
) -> AppResult<Json<ProjectSnoozed>> {
    Ok(Json(
        app.snoozes.snooze(&app, &project_id, &input.until).await?,
    ))
}

/// Wakes it now and summarises what was held.
async fn wake(
    State(app): State<App>,
    Path(project_id): Path<String>,
) -> AppResult<Json<ProjectWoke>> {
    Ok(Json(app.snoozes.wake(&app, &project_id).await?))
}

async fn directories(
    ApiQuery(query): ApiQuery<DirectoryQuery>,
) -> AppResult<Json<DirectoryListing>> {
    Ok(Json(directories::list(query).await?))
}
