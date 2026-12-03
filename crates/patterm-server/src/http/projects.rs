//! `/api/projects`: list, create, rename, logos and remove; and
//! `/api/directories`, for choosing a new project's folder; and the
//! `/api/workbench` snapshot.

use laravel::container::Inject;
use laravel::http::{Json, NoContent};
use laravel::routing::{Params, Router};
use patterm_protocol::directories::{DirectoryListing, DirectoryQuery};
use patterm_protocol::projects::{
    CreatedProject, LogoCandidates, NewProject, Project, ProjectLogo, ProjectRename,
};
use patterm_protocol::workbench::WorkbenchSnapshot;

use super::{ApiJson, ApiQuery};
use crate::directories;
use crate::projects::{self, LaunchFence};
use crate::terminals::Terminals;
use crate::timeline::Actor;
use crate::workbench::Workbench;

pub fn routes(route: &mut Router) {
    route.get("/projects", index);
    route.post("/projects", store);
    route.put("/projects/{project}/name", rename);
    route.get("/projects/{project}/logo-candidates", logo_candidates);
    route.put("/projects/{project}/logo", set_logo);
    route.delete("/projects/{project}", destroy);
    route.get("/directories", directories);
    route.get("/workbench", workbench);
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
    projects::remove(&fence, &terminals, &project_id, &Actor::user()).await?;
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

async fn directories(
    ApiQuery(query): ApiQuery<DirectoryQuery>,
) -> laravel::Result<Json<DirectoryListing>> {
    Ok(Json(directories::list(query).await?))
}

async fn workbench(workbench: Inject<Workbench>) -> laravel::Result<Json<WorkbenchSnapshot>> {
    Ok(Json(workbench.snapshot().await?))
}
