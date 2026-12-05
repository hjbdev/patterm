//! An agent's browser for the client: `GET /api/browser/{process_id}/state`
//! and `/frame`. Acting in it changes what every viewer sees, so those calls
//! go over the socket as the agent's controller (`browser::socket`).

use std::time::Duration;

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use patterm_protocol::browser::{BrowserFrame, BrowserFrameQuery, BrowserState};

use super::ApiQuery;
use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::mcp::refused;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/browser/{process_id}/state", get(state))
        .route("/api/browser/{process_id}/frame", get(frame))
}

async fn state(
    State(app): State<App>,
    Path(process_id): Path<String>,
) -> AppResult<Json<BrowserState>> {
    let session = session_for(&app.db, &process_id).await?;
    Ok(Json(app.browsers.state(&session)))
}

async fn frame(
    State(app): State<App>,
    Path(process_id): Path<String>,
    ApiQuery(query): ApiQuery<BrowserFrameQuery>,
) -> AppResult<Json<BrowserFrame>> {
    let wait = query.wait_ms.unwrap_or(BrowserFrameQuery::DEFAULT_WAIT_MS);
    if wait > BrowserFrameQuery::MAX_WAIT_MS {
        return Err(refused("wait_ms must be at most 25000"));
    }
    let session = session_for(&app.db, &process_id).await?;
    Ok(Json(
        app.browsers
            .frame(
                &session,
                query.after.unwrap_or(0),
                Duration::from_millis(wait),
            )
            .await,
    ))
}

/// The running session of the agent `process_id`.
pub async fn session_for(db: &Database, process_id: &str) -> AppResult<String> {
    if !(1..=200).contains(&process_id.encode_utf16().count()) {
        return Err(refused("process_id must be 1 to 200 characters"));
    }
    let session: Option<String> = sqlx::query_scalar(
        "select id from sessions where process_id = ? and exited_at is null
         order by started_at desc limit 1",
    )
    .bind(process_id)
    .fetch_optional(db.read())
    .await?;
    session.ok_or_else(|| refused("That agent is not running"))
}
