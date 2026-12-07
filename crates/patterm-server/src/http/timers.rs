//! `POST /api/timers`: the owner sets a reminder for one of its agents or
//! shells.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use patterm_protocol::timers::{SetTimer, Timer};

use super::{ApiJson, ApiRouter};
use crate::app::App;
use crate::error::{AppError, AppResult};

/// Sent when the owner leaves the message empty.
const DEFAULT_BODY: &str = "[system] Your timer has completed. Please resume from the current state and inspect what changed next.";

pub fn routes() -> ApiRouter {
    ApiRouter::new().post("/api/timers", set)
}

async fn set(State(app): State<App>, ApiJson(input): ApiJson<SetTimer>) -> AppResult<Json<Timer>> {
    if !(input.seconds.is_finite() && input.seconds >= 0.0) {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "seconds must be zero or more",
        ));
    }
    if input.owner_process_id.is_empty() {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "owner_process_id is required",
        ));
    }
    let body = input
        .body
        .map(|body| body.trim().to_owned())
        .filter(|body| !body.is_empty())
        .unwrap_or_else(|| DEFAULT_BODY.to_owned());
    Ok(Json(
        app.timers
            .set_delay(
                &app,
                input.seconds,
                Some(input.owner_process_id),
                body,
                input.label,
            )
            .await?,
    ))
}
