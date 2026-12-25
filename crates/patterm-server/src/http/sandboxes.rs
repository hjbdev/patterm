//! Owner HTTP routes for Experimental › Sandboxes (Sprites):
//! - `GET/PUT /api/settings/sandboxes`
//! - `PUT/DELETE /api/settings/sandboxes/token`
//! - `GET /api/projects/{project}/sandbox-eligibility`
//! - `POST /api/sandboxes/launch`
//! - `GET /api/sandboxes`
//! - `GET /api/sandboxes/{sandbox}`
//! - `POST /api/sandboxes/{sandbox}/cancel`
//! - `POST /api/sandboxes/{sandbox}/resume`
//! - `POST /api/sandboxes/{sandbox}/retrieve`
//! - `GET /api/sandboxes/{sandbox}/retrievals/{retrieval}/patch`
//! - `GET /api/sandboxes/{sandbox}/retrievals/{retrieval}/commits-patch`
//! - `GET /api/sandboxes/{sandbox}/git`
//! - `POST /api/sandboxes/{sandbox}/retrievals/{retrieval}/import`
//! - `POST /api/sandboxes/{sandbox}/retrievals/{retrieval}/push`
//! - `POST /api/sandboxes/{sandbox}/retrievals/{retrieval}/pr`
//! - `POST /api/sandboxes/{sandbox}/retrievals/{retrieval}/publish-request/dismiss`
//! - `POST /api/sandboxes/{sandbox}/destroy`

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use patterm_protocol::sandboxes::{
    DeleteSandboxTokenQuery, DestroySandbox, ImportSandboxCommits, LaunchSandboxAgent,
    LaunchedSandboxAgent, OpenSandboxPullRequest, PushSandboxBranch, SandboxDestroyResult,
    SandboxEligibility, SandboxEligibilityQuery, SandboxGitImportResult, SandboxGitPrResult,
    SandboxGitPushResult, SandboxGitStatus, SandboxList, SandboxListQuery, SandboxPatch,
    SandboxResumed, SandboxRetrievalResult, SandboxSettings, SandboxSettingsView,
    SandboxTokenUpdate, SandboxWorkspace,
};

use super::{ApiJson, ApiQuery, ApiRouter};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::sandboxes::{git, lifecycle, settings, source, store};

#[derive(serde::Deserialize)]
struct LaunchQuery {
    figures: Option<String>,
}

#[derive(Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ResumeBody {
    #[serde(default)]
    force: bool,
}

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .get("/api/settings/sandboxes", get_settings)
        .put("/api/settings/sandboxes", put_settings)
        .put("/api/settings/sandboxes/token", put_token)
        .delete("/api/settings/sandboxes/token", delete_token)
        .get(
            "/api/projects/{project}/sandbox-eligibility",
            project_eligibility,
        )
        .post("/api/sandboxes/launch", launch)
        .get("/api/sandboxes", list)
        .get("/api/sandboxes/{sandbox}", get_one)
        .post("/api/sandboxes/{sandbox}/cancel", cancel)
        .post("/api/sandboxes/{sandbox}/resume", resume)
        .post("/api/sandboxes/{sandbox}/retrieve", retrieve)
        .get(
            "/api/sandboxes/{sandbox}/retrievals/{retrieval}/patch",
            retrieval_patch,
        )
        .get(
            "/api/sandboxes/{sandbox}/retrievals/{retrieval}/commits-patch",
            retrieval_commits_patch,
        )
        .get("/api/sandboxes/{sandbox}/git", git_status)
        .post(
            "/api/sandboxes/{sandbox}/retrievals/{retrieval}/import",
            git_import,
        )
        .post(
            "/api/sandboxes/{sandbox}/retrievals/{retrieval}/push",
            git_push,
        )
        .post(
            "/api/sandboxes/{sandbox}/retrievals/{retrieval}/pr",
            git_open_pr,
        )
        .post(
            "/api/sandboxes/{sandbox}/retrievals/{retrieval}/publish-request/dismiss",
            git_dismiss_publish_request,
        )
        .post("/api/sandboxes/{sandbox}/destroy", destroy)
}

async fn get_settings(State(app): State<App>) -> AppResult<Json<SandboxSettingsView>> {
    Ok(Json(settings::view(&app).await?))
}

async fn put_settings(
    State(app): State<App>,
    ApiJson(input): ApiJson<SandboxSettings>,
) -> AppResult<Json<SandboxSettingsView>> {
    Ok(Json(settings::update(&app, input).await?))
}

async fn put_token(
    State(app): State<App>,
    ApiJson(input): ApiJson<SandboxTokenUpdate>,
) -> AppResult<Json<SandboxSettingsView>> {
    Ok(Json(settings::update_token(&app, input).await?))
}

async fn delete_token(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<DeleteSandboxTokenQuery>,
) -> AppResult<Json<SandboxSettingsView>> {
    Ok(Json(
        settings::update_token(
            &app,
            SandboxTokenUpdate {
                token: None,
                force: query.force,
            },
        )
        .await?,
    ))
}

async fn project_eligibility(
    State(app): State<App>,
    Path(project_id): Path<String>,
    ApiQuery(query): ApiQuery<SandboxEligibilityQuery>,
) -> AppResult<Json<SandboxEligibility>> {
    let (_, eligibility) =
        source::check_project_eligibility(&app.db, &project_id, query.worktree_id.as_deref())
            .await?;
    Ok(Json(eligibility))
}

async fn launch(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<LaunchQuery>,
    ApiJson(input): ApiJson<LaunchSandboxAgent>,
) -> AppResult<Json<LaunchedSandboxAgent>> {
    Ok(Json(
        lifecycle::launch(&app, input, query.figures.as_deref() == Some("rune")).await?,
    ))
}

async fn list(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<SandboxListQuery>,
) -> AppResult<Json<SandboxList>> {
    let sandboxes = store::list_workspaces(
        &app.db,
        query
            .project_id
            .as_deref()
            .filter(|id| !id.trim().is_empty()),
        query.include_destroyed.unwrap_or(false),
    )
    .await?;
    Ok(Json(SandboxList { sandboxes }))
}

async fn get_one(
    State(app): State<App>,
    Path(sandbox_id): Path<String>,
) -> AppResult<Json<SandboxWorkspace>> {
    let workspace = store::get_workspace(&app.db, &sandbox_id)
        .await?
        .ok_or_else(|| {
            AppError::http(
                StatusCode::NOT_FOUND,
                format!("unknown sandbox: {sandbox_id}"),
            )
        })?;
    Ok(Json(workspace))
}

async fn cancel(
    State(app): State<App>,
    Path(sandbox_id): Path<String>,
) -> AppResult<Json<SandboxWorkspace>> {
    Ok(Json(lifecycle::cancel(&app, &sandbox_id).await?))
}

async fn resume(
    State(app): State<App>,
    Path(sandbox_id): Path<String>,
    body: axum::body::Bytes,
) -> AppResult<Json<SandboxResumed>> {
    let force = if body.is_empty() {
        false
    } else {
        let parsed: ResumeBody = serde_json::from_slice(&body)
            .map_err(|error| AppError::http(StatusCode::UNPROCESSABLE_ENTITY, error.to_string()))?;
        parsed.force
    };
    Ok(Json(lifecycle::resume(&app, &sandbox_id, force).await?))
}

async fn retrieve(
    State(app): State<App>,
    Path(sandbox_id): Path<String>,
) -> AppResult<Json<SandboxRetrievalResult>> {
    Ok(Json(lifecycle::retrieve(&app, &sandbox_id).await?))
}

async fn retrieval_patch(
    State(app): State<App>,
    Path((sandbox_id, retrieval_id)): Path<(String, String)>,
) -> AppResult<Json<SandboxPatch>> {
    Ok(Json(
        lifecycle::read_patch(&app, &sandbox_id, &retrieval_id).await?,
    ))
}

async fn retrieval_commits_patch(
    State(app): State<App>,
    Path((sandbox_id, retrieval_id)): Path<(String, String)>,
) -> AppResult<Json<SandboxPatch>> {
    Ok(Json(
        git::read_commits_patch(&app, &sandbox_id, &retrieval_id).await?,
    ))
}

async fn git_status(
    State(app): State<App>,
    Path(sandbox_id): Path<String>,
) -> AppResult<Json<SandboxGitStatus>> {
    Ok(Json(git::status(&app, &sandbox_id).await?))
}

async fn git_import(
    State(app): State<App>,
    Path((sandbox_id, retrieval_id)): Path<(String, String)>,
    ApiJson(input): ApiJson<ImportSandboxCommits>,
) -> AppResult<Json<SandboxGitImportResult>> {
    Ok(Json(
        git::import_commits(&app, &sandbox_id, &retrieval_id, input).await?,
    ))
}

async fn git_push(
    State(app): State<App>,
    Path((sandbox_id, retrieval_id)): Path<(String, String)>,
    ApiJson(input): ApiJson<PushSandboxBranch>,
) -> AppResult<Json<SandboxGitPushResult>> {
    Ok(Json(
        git::push_branch(&app, &sandbox_id, &retrieval_id, input).await?,
    ))
}

async fn git_open_pr(
    State(app): State<App>,
    Path((sandbox_id, retrieval_id)): Path<(String, String)>,
    ApiJson(input): ApiJson<OpenSandboxPullRequest>,
) -> AppResult<Json<SandboxGitPrResult>> {
    Ok(Json(
        git::open_pull_request(&app, &sandbox_id, &retrieval_id, input).await?,
    ))
}

async fn git_dismiss_publish_request(
    State(app): State<App>,
    Path((sandbox_id, retrieval_id)): Path<(String, String)>,
) -> AppResult<Json<SandboxGitStatus>> {
    Ok(Json(
        git::dismiss_publish_request(&app, &sandbox_id, &retrieval_id).await?,
    ))
}

async fn destroy(
    State(app): State<App>,
    Path(sandbox_id): Path<String>,
    ApiJson(input): ApiJson<DestroySandbox>,
) -> AppResult<Json<SandboxDestroyResult>> {
    Ok(Json(lifecycle::destroy(&app, &sandbox_id, input).await?))
}
