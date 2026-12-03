//! A project's worktrees: `GET` and `POST /api/projects/{id}/worktrees`,
//! `POST .../worktrees/link`, and `DELETE /api/worktrees/{id}`, which
//! forgets the record and keeps the directory and branch.

use laravel::http::Json;
use laravel::routing::{Params, Router};
use patterm_protocol::worktrees::{
    AbandonedWorktree, CreateWorktree, CreatedWorktree, LinkWorktree, WorktreeList,
};

use super::ApiJson;
use crate::timeline::Actor;
use crate::{projects, worktrees};

pub fn routes(route: &mut Router) {
    route.get("/projects/{project}/worktrees", list);
    route.post("/projects/{project}/worktrees", create);
    route.post("/projects/{project}/worktrees/link", link);
    route.delete("/worktrees/{worktree}", abandon);
}

async fn list(Params(project_id): Params<String>) -> laravel::Result<Json<WorktreeList>> {
    projects::find(&project_id).await?;
    let worktrees = worktrees::list(&project_id).await?;
    Ok(Json(WorktreeList {
        worktrees: worktrees.into_iter().map(Into::into).collect(),
    }))
}

async fn create(
    Params(project_id): Params<String>,
    ApiJson(input): ApiJson<CreateWorktree>,
) -> laravel::Result<Json<CreatedWorktree>> {
    Ok(Json(
        worktrees::create(&project_id, input, &Actor::user()).await?,
    ))
}

async fn link(
    Params(project_id): Params<String>,
    ApiJson(input): ApiJson<LinkWorktree>,
) -> laravel::Result<Json<CreatedWorktree>> {
    Ok(Json(
        worktrees::link(&project_id, input, &Actor::user()).await?,
    ))
}

async fn abandon(Params(id): Params<String>) -> laravel::Result<Json<AbandonedWorktree>> {
    Ok(Json(worktrees::abandon(&id, &Actor::user()).await?))
}
