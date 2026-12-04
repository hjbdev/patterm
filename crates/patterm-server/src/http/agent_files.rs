//! `GET /api/agents/{process}/files`: the @ picker's search in an
//! Integrated agent's working directory (`integrated_files_search`).

use laravel::container::Inject;
use laravel::http::{Json, StatusCode};
use laravel::routing::{Params, Router};
use patterm_protocol::agents::{FilesQuery, WorktreeFile};

use super::ApiQuery;
use crate::agents::files::WorktreeFiles;

pub fn routes(route: &mut Router) {
    route.get("/agents/{process}/files", files);
}

async fn files(
    files: Inject<WorktreeFiles>,
    Params(process_id): Params<String>,
    ApiQuery(query): ApiQuery<FilesQuery>,
) -> laravel::Result<Json<Vec<WorktreeFile>>> {
    let text = query.query.unwrap_or_default();
    if text.encode_utf16().count() > 200 {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The query must be at most 200 characters",
        ));
    }
    if query.limit.is_some_and(|limit| !(1..=50).contains(&limit)) {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The limit must be between 1 and 50",
        ));
    }
    Ok(Json(files.search(&process_id, &text, query.limit).await?))
}
