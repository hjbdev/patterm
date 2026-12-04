//! `/api/projects/{project}/history` and `/api/history`: the history
//! browser's reads, and resuming an imported conversation as a live agent.

use std::sync::{Arc, LazyLock};

use axum::http::StatusCode;
use laravel::http::Json;
use laravel::routing::{Params, Router};
use patterm_history::{
    ConversationList, ConversationPage, ConversationSearch, Families, FamiliesQuery, FamilySearch,
    GetQuery, ListQuery, MediaData, MediaList, Provider, ResumedConversation,
};
use patterm_protocol::history::{
    HistoryFamiliesQuery, HistoryListQuery, HistoryPageQuery, HistoryProvider, HistoryResume,
    HistoryResumed, HistorySearchQuery, MediaQuery,
};
use regex::Regex;

use super::{ApiJson, ApiQuery};
use crate::history::{HistoryService, Running, sources};

pub fn routes(route: &mut Router) {
    route.get("/projects/{project}/history", list);
    route.get("/projects/{project}/history/families", families);
    route.get("/projects/{project}/history/search", search);
    route.get("/projects/{project}/media", media);
    route.get("/projects/{project}/media/{sha256}", media_data);
    route.get("/history/conversations/{conversation}", conversation);
    route.post("/history/resume", resume);
}

static SHA256: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^[0-9a-f]{64}$").expect("a valid pattern"));

async fn running() -> laravel::Result<Arc<Running>> {
    laravel::resolve::<HistoryService>().await?.get()
}

fn failed(error: patterm_history::Error) -> laravel::Error {
    laravel::Error::msg(error.to_string())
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
    Params(project_id): Params<String>,
    ApiQuery(query): ApiQuery<HistoryListQuery>,
) -> laravel::Result<Json<ConversationList>> {
    let history = running().await?;
    let sessions = if query.resumable {
        sources::session_states(&project_id).await?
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
/// them once sessions record their native conversations (M4); until then
/// only the threads CLIs record themselves nest.
async fn families(
    Params(project_id): Params<String>,
    ApiQuery(query): ApiQuery<HistoryFamiliesQuery>,
) -> laravel::Result<Json<Families>> {
    let history = running().await?;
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
            &[],
        )
        .await
        .map_err(failed)?;
    Ok(Json(families))
}

async fn search(
    Params(project_id): Params<String>,
    ApiQuery(query): ApiQuery<HistorySearchQuery>,
) -> laravel::Result<Json<FamilySearch>> {
    if query.query.is_empty() {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "query must not be empty".to_owned(),
        ));
    }
    let history = running().await?;
    let sessions = if query.resumable {
        sources::session_states(&project_id).await?
    } else {
        Vec::new()
    };
    let semantic = history.semantic.query(&query.query).await;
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
            semantic
                .as_ref()
                .map(|(vector, deadline)| history.semantic.semantic_query(vector, *deadline)),
            &[],
        )
        .await
        .map_err(failed)?;
    Ok(Json(found))
}

/// Continues an imported conversation as a top-level agent, replacing an
/// empty one when the client names it.
async fn resume(ApiJson(input): ApiJson<HistoryResume>) -> laravel::Result<Json<HistoryResumed>> {
    let resumed = crate::agents::resume::resume(crate::agents::resume::Conversation {
        conversation_id: input.conversation_id,
        project_id: input.project_id,
        actor_id: None,
        parent_process_id: None,
        name: None,
        initial_prompt: None,
        replace_process_id: input.replace_process_id,
    })
    .await?;
    Ok(Json(resumed))
}

async fn conversation(
    Params(conversation_id): Params<String>,
    ApiQuery(query): ApiQuery<HistoryPageQuery>,
) -> laravel::Result<Json<ConversationPage>> {
    let history = running().await?;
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

/// A session's images include those of the conversation it resumes, once
/// sessions record it (M4).
async fn media(
    Params(project_id): Params<String>,
    ApiQuery(query): ApiQuery<MediaQuery>,
) -> laravel::Result<Json<MediaList>> {
    let history = running().await?;
    let resumed = match &query.session_id {
        Some(session_id) => ResumedConversation {
            provider: sources::session_harness(&project_id, session_id).await?,
            resume_id: None,
        },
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
    Params((project_id, sha256)): Params<(String, String)>,
) -> laravel::Result<Json<MediaData>> {
    let gone = || {
        laravel::abort_with(
            StatusCode::NOT_FOUND,
            "This image is no longer stored".to_owned(),
        )
    };
    if !SHA256.is_match(&sha256) {
        return Err(gone());
    }
    let history = running().await?;
    history
        .history
        .reader()
        .media_data(&project_id, &sha256)
        .await
        .map_err(failed)?
        .map(Json)
        .ok_or_else(gone)
}
