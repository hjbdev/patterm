//! `/api/projects/{project}/history` and `/api/history`: the history
//! browser's reads, and resuming an imported conversation as a live agent.

use std::sync::LazyLock;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use patterm_history::{
    ConversationList, ConversationPage, ConversationSearch, Families, FamiliesQuery, FamilySearch,
    GetQuery, ImportBatch, ImportFile, ImportRequest, ListQuery, MediaData, MediaList, Provider,
    ResumedConversation, Trigger,
};
use patterm_protocol::agents::AgentHandedOff;
use patterm_protocol::history::{
    HistoryFamiliesQuery, HistoryHandoff, HistoryImport, HistoryImportEnqueued,
    HistoryImportQueueSnapshot, HistoryListQuery, HistoryPageQuery, HistoryProvider,
    HistoryResetImports, HistoryResume, HistoryResumed, HistorySearchQuery, MediaQuery,
};
use regex::Regex;
use serde::Serialize;

use super::{ApiJson, ApiQuery, ApiRouter};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::history::{Action, sources};

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .get("/api/projects/{project}/history", list)
        .get("/api/projects/{project}/history/families", families)
        .get("/api/projects/{project}/history/search", search)
        .get("/api/projects/{project}/media", media)
        .get("/api/projects/{project}/media/{sha256}", media_data)
        .get("/api/history/conversations/{conversation}", conversation)
        .get("/api/history/import-status", import_status)
        .post("/api/history/import", trigger_import)
        .post("/api/history/reset-imports", reset_imports)
        .post("/api/history/resume", resume)
        .post("/api/history/handoff", handoff)
}

#[derive(Serialize)]
struct HistoryImportStatus {
    batches: Vec<ImportBatch>,
    files: Vec<ImportFile>,
    queue: HistoryImportQueueSnapshot,
}

static SHA256: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^[0-9a-f]{64}$").expect("a valid pattern"));

fn failed(error: patterm_history::Error) -> AppError {
    AppError::msg(error.to_string())
}

fn provider(provider: Option<HistoryProvider>) -> Option<Provider> {
    provider.map(|provider| match provider {
        HistoryProvider::Claude => Provider::Claude,
        HistoryProvider::Codex => Provider::Codex,
        HistoryProvider::Opencode => Provider::Opencode,
        HistoryProvider::Agy => Provider::Agy,
    })
}

/// A page size the client asked for, kept within `1..=max`.
fn limit(asked: Option<u32>, default: u32, max: u32) -> i64 {
    i64::from(asked.unwrap_or(default).clamp(1, max))
}

async fn list(
    State(app): State<App>,
    Path(project_id): Path<String>,
    ApiQuery(query): ApiQuery<HistoryListQuery>,
) -> AppResult<Json<ConversationList>> {
    let history = app.history.get()?;
    let sessions = if query.resumable {
        sources::session_states(&app.db, &project_id).await?
    } else {
        Vec::new()
    };
    let list = history
        .history
        .reader()
        .list(
            &ListQuery {
                project_id: Some(project_id),
                provider: provider(query.provider),
                session_id: query.session_id,
                resumable: query.resumable,
                limit: limit(query.limit, 30, 100),
                offset: i64::from(query.offset.unwrap_or(0)),
            },
            &sessions,
        )
        .await
        .map_err(failed)?;
    Ok(Json(list))
}

/// Subagent threads sit under the conversation of the agent that started
/// them, combined with the threads CLIs record themselves.
async fn families(
    State(app): State<App>,
    Path(project_id): Path<String>,
    ApiQuery(query): ApiQuery<HistoryFamiliesQuery>,
) -> AppResult<Json<Families>> {
    let history = app.history.get()?;
    let links = sources::parent_links(&app.db, &project_id).await?;
    let families = history
        .history
        .reader()
        .families(
            &FamiliesQuery {
                project_id,
                provider: provider(query.provider),
                limit: query.limit.unwrap_or(40).clamp(1, 100) as usize,
                offset: query.offset.unwrap_or(0) as usize,
            },
            &links,
        )
        .await
        .map_err(failed)?;
    Ok(Json(families))
}

async fn search(
    State(app): State<App>,
    Path(project_id): Path<String>,
    ApiQuery(query): ApiQuery<HistorySearchQuery>,
) -> AppResult<Json<FamilySearch>> {
    if query.query.is_empty() {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "query must not be empty",
        ));
    }
    let history = app.history.get()?;
    let sessions = if query.resumable {
        sources::session_states(&app.db, &project_id).await?
    } else {
        Vec::new()
    };
    let links = sources::parent_links(&app.db, &project_id).await?;
    let found = history
        .history
        .reader()
        .search_families(
            &ConversationSearch {
                query: query.query,
                project_id,
                provider: provider(query.provider),
                resumable: query.resumable,
                include_duplicates: query.include_duplicates.unwrap_or(true),
                include_approval_reviews: query.include_approval_reviews.unwrap_or(true),
                limit: limit(query.limit, 30, 50),
            },
            &sessions,
            &links,
        )
        .await
        .map_err(failed)?;
    Ok(Json(found))
}

/// Continues an imported conversation as a top-level agent, replacing an
/// empty one when the client names it.
async fn resume(
    State(app): State<App>,
    ApiJson(input): ApiJson<HistoryResume>,
) -> AppResult<Json<HistoryResumed>> {
    let resumed = crate::agents::resume::resume(
        &app,
        crate::agents::resume::Conversation {
            conversation_id: input.conversation_id,
            project_id: input.project_id,
            actor_id: None,
            parent_process_id: None,
            name: None,
            initial_prompt: None,
            replace_process_id: input.replace_process_id,
        },
    )
    .await?;
    Ok(Json(resumed))
}

/// Continues an imported conversation on another harness/model with a compact
/// handoff seed and spliced prior transcript.
async fn handoff(
    State(app): State<App>,
    ApiJson(input): ApiJson<HistoryHandoff>,
) -> AppResult<Json<AgentHandedOff>> {
    let handed_off = crate::agents::handoff::handoff_history(&app, input).await?;
    Ok(Json(handed_off))
}

async fn conversation(
    State(app): State<App>,
    Path(conversation_id): Path<String>,
    ApiQuery(query): ApiQuery<HistoryPageQuery>,
) -> AppResult<Json<ConversationPage>> {
    let history = app.history.get()?;
    let page = history
        .history
        .reader()
        .get(&GetQuery {
            conversation_id,
            anchor_message_id: query.anchor_message_id,
            limit: limit(query.limit, 80, 200),
            offset: i64::from(query.offset.unwrap_or(0)),
        })
        .await
        .map_err(failed)?;
    Ok(Json(page))
}

/// A session's images include those of the conversation it resumes.
async fn media(
    State(app): State<App>,
    Path(project_id): Path<String>,
    ApiQuery(query): ApiQuery<MediaQuery>,
) -> AppResult<Json<MediaList>> {
    let history = app.history.get()?;
    let resumed = match &query.session_id {
        Some(session_id) => sources::resumed_conversation(&app.db, &project_id, session_id).await?,
        None => ResumedConversation::default(),
    };
    let list = history
        .history
        .reader()
        .media(
            &patterm_history::MediaQuery {
                project_id,
                session_id: query.session_id,
                kind: query.kind,
                limit: limit(query.limit, 48, 100),
                offset: i64::from(query.offset.unwrap_or(0)),
            },
            &resumed,
        )
        .await
        .map_err(failed)?;
    Ok(Json(list))
}

async fn media_data(
    State(app): State<App>,
    Path((project_id, sha256)): Path<(String, String)>,
) -> AppResult<Json<MediaData>> {
    let gone = || AppError::http(StatusCode::NOT_FOUND, "This image is no longer stored");
    if !SHA256.is_match(&sha256) {
        return Err(gone());
    }
    let history = app.history.get()?;
    history
        .history
        .reader()
        .media_data(&project_id, &sha256)
        .await
        .map_err(failed)?
        .map(Json)
        .ok_or_else(gone)
}

async fn import_status(State(app): State<App>) -> AppResult<Json<HistoryImportStatus>> {
    let history = app.history.get()?;
    let queue = history.queue.public_snapshot();
    let active: Vec<String> = history.queue.active_batch().into_iter().collect();
    let status = history
        .history
        .reader()
        .import_status(20, &active)
        .await
        .map_err(failed)?;
    Ok(Json(HistoryImportStatus {
        batches: status.batches,
        files: status.files,
        queue,
    }))
}

async fn trigger_import(
    State(app): State<App>,
    ApiJson(input): ApiJson<HistoryImport>,
) -> AppResult<Json<HistoryImportEnqueued>> {
    let trigger = match input.trigger.as_deref() {
        None | Some("manual") => Trigger::Manual,
        Some("startup") => Trigger::Startup,
        Some("watcher") => Trigger::Watcher,
        Some(_) => {
            return Err(AppError::http(
                StatusCode::UNPROCESSABLE_ENTITY,
                "trigger must be manual, startup, or watcher",
            ));
        }
    };
    if let Some(ref path) = input.path
        && (path.trim().is_empty() || path.len() > 4096)
    {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "path must be 1 to 4096 bytes",
        ));
    }
    let history = app.history.get()?;
    let enqueued = history.queue.enqueue(Action::Import(ImportRequest {
        provider: provider(input.provider),
        path: input.path,
        project_id: input.project_id,
        trigger,
    }));
    if enqueued.status == "stopped" {
        return Err(AppError::http(
            StatusCode::SERVICE_UNAVAILABLE,
            "History import queue is not running",
        ));
    }
    Ok(Json(enqueued))
}

async fn reset_imports(
    State(app): State<App>,
    ApiJson(input): ApiJson<HistoryResetImports>,
) -> AppResult<Json<HistoryImportEnqueued>> {
    let history = app.history.get()?;
    let enqueued = history.queue.enqueue(Action::ResetImports {
        reimport: input.reimport,
    });
    if enqueued.status == "stopped" {
        return Err(AppError::http(
            StatusCode::SERVICE_UNAVAILABLE,
            "History import queue is not running",
        ));
    }
    Ok(Json(enqueued))
}
