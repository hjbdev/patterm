//! `/api/projects`: list, create, rename, logos, snooze and remove; and
//! `/api/directories`, for choosing a new project's folder.

use laravel::container::Inject;
use laravel::http::{Json, NoContent};
use laravel::routing::{Params, Router};
use patterm_protocol::directories::{DirectoryListing, DirectoryQuery};
use patterm_protocol::projects::{
    CreatedProject, LogoCandidates, NewProject, Project, ProjectLogo, ProjectRename,
};
use patterm_protocol::snooze::{ProjectSnoozed, ProjectWoke, SnoozeProject};

use super::{ApiJson, ApiQuery};
use crate::directories;
use crate::projects::{self, LaunchFence};
use crate::snooze::ProjectSnoozes;
use crate::terminals::Terminals;
use crate::timeline::Actor;

pub fn routes(route: &mut Router) {
    route.get("/projects", index);
    route.post("/projects", store);
    route.put("/projects/{project}/name", rename);
    route.get("/projects/{project}/logo-candidates", logo_candidates);
    route.put("/projects/{project}/logo", set_logo);
    route.delete("/projects/{project}", destroy);
    route.put("/projects/{project}/snooze", snooze);
    route.delete("/projects/{project}/snooze", wake);
    route.get("/directories", directories);
}

async fn index() -> laravel::Result<Json<Vec<Project>>> {
    Ok(Json(projects::list().await?))
}

async fn store(ApiJson(input): ApiJson<NewProject>) -> laravel::Result<Json<CreatedProject>> {
    Ok(Json(projects::create(input, &Actor::user()).await?))
}

async fn rename(
    Params(project_id): Params<String>,
    ApiJson(input): ApiJson<ProjectRename>,
) -> laravel::Result<Json<Project>> {
    Ok(Json(
        projects::rename(&project_id, &input.name, &Actor::user()).await?,
    ))
}

async fn destroy(
    fence: Inject<LaunchFence>,
    terminals: Inject<Terminals>,
    Params(project_id): Params<String>,
) -> laravel::Result<NoContent> {
    // Once admitted, the removal owns the fence and its cleanup even if this
    // request's client disconnects. It must not be dropped with the handler.
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let project = project_id.clone();
    laravel::task::background(async move {
        let result = projects::remove(&fence, &terminals, &project, &Actor::user()).await;
        if let Err(error) = &result {
            tracing::warn!(%error, project, "removing the project failed");
        }
        let _ = sender.send(result);
        Ok(())
    })?;
    match receiver.await {
        Ok(result) => result?,
        Err(_) => {
            return Err(laravel::Error::msg(
                "the project removal stopped before it finished",
            ));
        }
    }
    Ok(NoContent)
}

async fn logo_candidates(
    Params(project_id): Params<String>,
) -> laravel::Result<Json<LogoCandidates>> {
    Ok(Json(projects::logo::candidates(&project_id).await?))
}

async fn set_logo(
    Params(project_id): Params<String>,
    ApiJson(input): ApiJson<ProjectLogo>,
) -> laravel::Result<Json<Project>> {
    Ok(Json(
        projects::logo::set(&project_id, input.logo, &Actor::user()).await?,
    ))
}

/// Snoozes a project until a time, holding its notifications.
async fn snooze(
    snoozes: Inject<ProjectSnoozes>,
    Params(project_id): Params<String>,
    ApiJson(input): ApiJson<SnoozeProject>,
) -> laravel::Result<Json<ProjectSnoozed>> {
    Ok(Json(snoozes.snooze(&project_id, &input.until).await?))
}

/// Wakes it now and summarises what was held.
async fn wake(
    snoozes: Inject<ProjectSnoozes>,
    Params(project_id): Params<String>,
) -> laravel::Result<Json<ProjectWoke>> {
    Ok(Json(snoozes.wake(&project_id).await?))
}

async fn directories(
    ApiQuery(query): ApiQuery<DirectoryQuery>,
) -> laravel::Result<Json<DirectoryListing>> {
    Ok(Json(directories::list(query).await?))
}
