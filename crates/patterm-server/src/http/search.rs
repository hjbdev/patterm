//! `GET /api/search`: keyword search over app records, for the owner.

use axum::http::StatusCode;
use laravel::http::Json;
use laravel::routing::Router;
use patterm_protocol::search::{SearchQuery, SearchResponse};

use super::ApiQuery;
use crate::search::{self, DEFAULT_LIMIT, MAX_LIMIT, Search};

pub fn routes(route: &mut Router) {
    route.get("/search", show);
}

async fn show(ApiQuery(query): ApiQuery<SearchQuery>) -> laravel::Result<Json<SearchResponse>> {
    let invalid = |message: &str| laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, message);
    if query.query.is_empty() {
        return Err(invalid("query is required"));
    }
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(invalid("limit must be 1 to 100"));
    }
    let kinds = query
        .kinds
        .as_deref()
        .map(|kinds| {
            kinds
                .split(',')
                .map(str::trim)
                .filter(|kind| !kind.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Ok(Json(
        search::search(Search {
            query: query.query,
            project_id: query.project_id.filter(|id| !id.is_empty()),
            kinds,
            limit,
        })
        .await?,
    ))
}
