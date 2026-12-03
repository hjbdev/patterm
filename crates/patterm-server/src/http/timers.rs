//! `POST /api/timers`: the owner sets a reminder for one of its agents or
//! shells.

use laravel::container::Inject;
use laravel::http::Json;
use laravel::routing::Router;
use patterm_protocol::timers::{SetTimer, Timer};

use super::ApiJson;
use crate::timers::Timers;

/// Sent when the owner leaves the message empty.
const DEFAULT_BODY: &str = "[system] Your timer has completed. Please resume from the current state and inspect what changed next.";

pub fn routes(route: &mut Router) {
    route.post("/timers", set);
}

async fn set(
    timers: Inject<Timers>,
    ApiJson(input): ApiJson<SetTimer>,
) -> laravel::Result<Json<Timer>> {
    if !(input.seconds.is_finite() && input.seconds >= 0.0) {
        return Err(laravel::abort_with(
            laravel::http::StatusCode::UNPROCESSABLE_ENTITY,
            "seconds must be zero or more",
        ));
    }
    if input.owner_process_id.is_empty() {
        return Err(laravel::abort_with(
            laravel::http::StatusCode::UNPROCESSABLE_ENTITY,
            "owner_process_id is required",
        ));
    }
    let body = input
        .body
        .map(|body| body.trim().to_owned())
        .filter(|body| !body.is_empty())
        .unwrap_or_else(|| DEFAULT_BODY.to_owned());
    Ok(Json(
        timers
            .set_delay(
                input.seconds,
                Some(input.owner_process_id),
                body,
                input.label,
            )
            .await?,
    ))
}
