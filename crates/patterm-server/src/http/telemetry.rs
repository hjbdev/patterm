//! `GET` and `PUT /api/settings/telemetry`, and what the client reports:
//! `POST /api/telemetry/record` and `POST /api/telemetry/feedback`. Also
//! [`count_route`], which counts calls to every other API route.

use std::time::Instant;

use laravel::container::Inject;
use laravel::http::{Json, Next, Request, Response, middleware};
use laravel::routing::Router;
use patterm_protocol::telemetry::{
    TelemetryAccepted, TelemetryFeedback, TelemetryRecord, TelemetrySettings,
    TelemetrySettingsUpdate,
};
use serde_json::{Map, json};

use super::ApiJson;
use crate::telemetry::Telemetry;

pub fn routes(route: &mut Router) {
    route.get("/settings/telemetry", settings);
    route.put("/settings/telemetry", update);
    route.post("/telemetry/record", record);
    route.post("/telemetry/feedback", feedback);
}

async fn settings(telemetry: Inject<Telemetry>) -> laravel::Result<Json<TelemetrySettings>> {
    Ok(Json(telemetry.settings().await?))
}

async fn update(
    telemetry: Inject<Telemetry>,
    ApiJson(input): ApiJson<TelemetrySettingsUpdate>,
) -> laravel::Result<Json<TelemetrySettings>> {
    Ok(Json(telemetry.update(input).await?))
}

async fn record(
    telemetry: Inject<Telemetry>,
    ApiJson(input): ApiJson<TelemetryRecord>,
) -> laravel::Result<Json<TelemetryAccepted>> {
    Ok(Json(telemetry.record(input).await?))
}

async fn feedback(
    telemetry: Inject<Telemetry>,
    ApiJson(input): ApiJson<TelemetryFeedback>,
) -> laravel::Result<Json<TelemetryAccepted>> {
    Ok(Json(telemetry.feedback(input).await?))
}

/// Counts each call to an API route, as `channel_called` with the route's
/// pattern, never its path: the TypeScript server counted its IPC channels.
/// Telemetry's own routes and the event socket are left out, as the
/// TypeScript server left out its own reports and the MCP channel.
#[middleware]
pub async fn count_route(
    telemetry: Inject<Telemetry>,
    request: Request,
    next: Next,
) -> laravel::Result<Response> {
    let channel = request
        .current_route()
        .map(|route| format!("{} {}", request.method(), route.uri()))
        .filter(|channel| !channel.contains("/telemetry/") && !channel.ends_with("/events"));
    let Some(channel) = channel.filter(|_| telemetry.enabled()) else {
        return Ok(next.run(request).await);
    };
    let started = Instant::now();
    let response = next.run(request).await;
    let mut properties = Map::new();
    properties.insert("channel".into(), json!(channel));
    telemetry.count(
        "channel_called",
        properties,
        response.status().as_u16() < 400,
        started.elapsed().as_secs_f64() * 1000.0,
    );
    Ok(response)
}
