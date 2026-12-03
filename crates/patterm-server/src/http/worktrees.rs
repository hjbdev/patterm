//! A project's worktrees: `GET` and `POST /api/projects/{id}/worktrees`,
//! `POST .../worktrees/link`, and `DELETE /api/worktrees/{id}`, which
//! forgets the record and keeps the directory and branch. Their changes:
//! `GET /api/worktrees/{id}/diff` and `.../diff/file`.

use laravel::container::Inject;
use laravel::http::Json;
use laravel::routing::{Params, Router};
use patterm_protocol::diffs::{DiffFileContents, DiffFileQuery, DiffQuery, DiffSummary};
use patterm_protocol::worktrees::{
    AbandonedWorktree, CreateWorktree, CreatedWorktree, LinkWorktree, WorktreeList,
};

use super::{ApiJson, ApiQuery};
use crate::diffs::Diffs;
use crate::timeline::Actor;
use crate::{projects, worktrees};

pub fn routes(route: &mut Router) {
    route.get("/projects/{project}/worktrees", list);
    route.post("/projects/{project}/worktrees", create);
    route.post("/projects/{project}/worktrees/link", link);
    route.delete("/worktrees/{worktree}", abandon);
    route.get("/worktrees/{worktree}/diff", diff);
    route.get("/worktrees/{worktree}/diff/file", diff_file);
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

async fn diff(
    diffs: Inject<Diffs>,
    Params(id): Params<String>,
    ApiQuery(query): ApiQuery<DiffQuery>,
) -> laravel::Result<Json<DiffSummary>> {
    Ok(Json(
        diffs.current(&id, query.scope.unwrap_or_default()).await?,
    ))
}

async fn diff_file(
    diffs: Inject<Diffs>,
    Params(id): Params<String>,
    ApiQuery(query): ApiQuery<DiffFileQuery>,
) -> laravel::Result<Json<DiffFileContents>> {
    Ok(Json(
        diffs
            .file(&id, query.scope.unwrap_or_default(), &query.path)
            .await?,
    ))
}
