//! `GET /api/search`: keyword search over app records, for the owner.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use patterm_protocol::search::{SearchQuery, SearchResponse};

use super::ApiQuery;
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::search::{self, DEFAULT_LIMIT, MAX_LIMIT, Search};

pub fn routes() -> Router<App> {
    Router::new().route("/api/search", get(show))
}

async fn show(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<SearchQuery>,
) -> AppResult<Json<SearchResponse>> {
    let invalid = |message: &str| AppError::http(StatusCode::UNPROCESSABLE_ENTITY, message);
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
        search::search(
            &app,
            Search {
                query: query.query,
                project_id: query.project_id.filter(|id| !id.is_empty()),
                kinds,
                limit,
            },
        )
        .await?,
    ))
}
