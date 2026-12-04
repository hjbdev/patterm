//! An agent's browser for the client: `GET /api/browser/{process_id}/state`
//! and `/frame`. Acting in it changes what every viewer sees, so those calls
//! go over the socket as the agent's controller (`browser::socket`).

use std::time::Duration;

use laravel::container::Inject;
use laravel::db;
use laravel::http::Json;
use laravel::routing::{Params, Router};
use patterm_protocol::browser::{BrowserFrame, BrowserFrameQuery, BrowserState};
use serde::Deserialize;

use super::ApiQuery;
use crate::browser::Browsers;
use crate::database::APP_READ;
use crate::mcp::refused;

pub fn routes(route: &mut Router) {
    route.get("/browser/{process_id}/state", state);
    route.get("/browser/{process_id}/frame", frame);
}

#[derive(Deserialize)]
struct Process {
    process_id: String,
}

async fn state(
    browsers: Inject<Browsers>,
    Params(process): Params<Process>,
) -> laravel::Result<Json<BrowserState>> {
    let session = session_for(&process.process_id).await?;
    Ok(Json(browsers.state(&session)))
}

async fn frame(
    browsers: Inject<Browsers>,
    Params(process): Params<Process>,
    ApiQuery(query): ApiQuery<BrowserFrameQuery>,
) -> laravel::Result<Json<BrowserFrame>> {
    let wait = query.wait_ms.unwrap_or(BrowserFrameQuery::DEFAULT_WAIT_MS);
    if wait > BrowserFrameQuery::MAX_WAIT_MS {
        return Err(refused("wait_ms must be at most 25000"));
    }
    let session = session_for(&process.process_id).await?;
    Ok(Json(
        browsers
            .frame(
                &session,
                query.after.unwrap_or(0),
                Duration::from_millis(wait),
            )
            .await,
    ))
}

/// The running session of the agent `process_id`.
pub async fn session_for(process_id: &str) -> laravel::Result<String> {
    if !(1..=200).contains(&process_id.encode_utf16().count()) {
        return Err(refused("process_id must be 1 to 200 characters"));
    }
    db::connection(APP_READ)?
        .query(
            "select id from sessions where process_id = ? and exited_at is null
             order by started_at desc limit 1",
        )
        .bind(process_id)
        .scalar::<Option<String>>()
        .await?
        .flatten()
        .ok_or_else(|| refused("That agent is not running"))
}
