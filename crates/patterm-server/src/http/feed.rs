//! The feed: `GET /api/feed`, `POST /api/feed/seen` and
//! `POST /api/feed/{post}/dismiss`. Replies go over the socket.

use axum::Json;
use axum::extract::{Path, State};
use patterm_protocol::feed::{FeedPage, FeedQuery, FeedUpdated};

use super::{ApiQuery, ApiRouter};
use crate::app::App;
use crate::error::AppResult;
use crate::feed;

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .get("/api/feed", page)
        .post("/api/feed/seen", seen)
        .post("/api/feed/{post}/dismiss", dismiss)
}

async fn page(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<FeedQuery>,
) -> AppResult<Json<FeedPage>> {
    Ok(Json(feed::page(&app.db, query.limit).await?))
}

async fn seen(State(app): State<App>) -> AppResult<Json<FeedUpdated>> {
    feed::seen(&app.db).await?;
    Ok(Json(FeedUpdated { ok: true }))
}

async fn dismiss(
    State(app): State<App>,
    Path(post_id): Path<String>,
) -> AppResult<Json<FeedUpdated>> {
    feed::dismiss(&app, &post_id).await?;
    Ok(Json(FeedUpdated { ok: true }))
}
