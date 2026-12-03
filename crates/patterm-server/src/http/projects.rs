//! `/api/projects`: list, create, rename and remove.

use laravel::container::Inject;
use laravel::http::{Json, NoContent};
use laravel::routing::{Params, Router};
use patterm_protocol::projects::{CreatedProject, NewProject, Project, ProjectRename};

use super::ApiJson;
use crate::projects::{self, LaunchFence};
use crate::timeline::Actor;

pub fn routes(route: &mut Router) {
    route.get("/projects", index);
    route.post("/projects", store);
    route.put("/projects/{project}/name", rename);
    route.delete("/projects/{project}", destroy);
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
    Params(project_id): Params<String>,
) -> laravel::Result<NoContent> {
    projects::remove(&fence, &project_id, &Actor::user()).await?;
    Ok(NoContent)
}
