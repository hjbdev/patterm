//! `GET` and `PUT /api/settings/telemetry`, and what the client reports:
//! `POST /api/telemetry/record` and `POST /api/telemetry/feedback`. Also
//! [`count_route`], which counts calls to every other API route.

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Instant;

use axum::extract::{MatchedPath, Request, State};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::get;
use axum::{Json, Router};
use patterm_protocol::telemetry::{
    TelemetryAccepted, TelemetryFeedback, TelemetryHost, TelemetryRecord, TelemetrySettings,
    TelemetrySettingsUpdate,
};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, json};

use super::ApiJson;
use crate::app::App;
use crate::error::{AppError, AppResult};

static API_KEY_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:phc_[A-Za-z0-9_-]{1,196})?\s*$").expect("api key regex is valid")
});

/// Browser form input for [`TelemetrySettingsUpdate`]. The wire type stays
/// the generated one; these rules check the project key before it becomes
/// one.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TelemetryForm {
    enabled: bool,
    api_key: String,
    host: String,
}

impl TelemetryForm {
    fn validate(&self) -> AppResult<()> {
        let mut errors: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if !API_KEY_PATTERN.is_match(&self.api_key) {
            errors.insert(
                "apiKey".to_owned(),
                vec!["The project API key format is invalid.".to_owned()],
            );
        }
        if !matches!(self.host.as_str(), "us" | "eu") {
            errors.insert(
                "host".to_owned(),
                vec!["The region must be us or eu.".to_owned()],
            );
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(AppError::validation_errors(errors))
        }
    }
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/settings/telemetry", get(settings).put(update))
        .route("/api/telemetry/record", axum::routing::post(record))
        .route("/api/telemetry/feedback", axum::routing::post(feedback))
}

async fn settings(State(app): State<App>) -> AppResult<Json<TelemetrySettings>> {
    Ok(Json(app.telemetry.settings(&app.db).await?))
}

async fn update(
    State(app): State<App>,
    ApiJson(input): ApiJson<TelemetryForm>,
) -> AppResult<Json<TelemetrySettings>> {
    input.validate()?;
    Ok(Json(
        app.telemetry
            .update(
                &app,
                TelemetrySettingsUpdate {
                    enabled: input.enabled,
                    api_key: input.api_key.trim().to_owned(),
                    host: match input.host.as_str() {
                        "eu" => TelemetryHost::Eu,
                        _ => TelemetryHost::Us,
                    },
                },
            )
            .await?,
    ))
}

async fn record(
    State(app): State<App>,
    ApiJson(input): ApiJson<TelemetryRecord>,
) -> AppResult<Json<TelemetryAccepted>> {
    Ok(Json(app.telemetry.record(&app, input).await?))
}

async fn feedback(
    State(app): State<App>,
    ApiJson(input): ApiJson<TelemetryFeedback>,
) -> AppResult<Json<TelemetryAccepted>> {
    Ok(Json(app.telemetry.feedback(&app, input).await?))
}

/// Counts each call to an API route, as `channel_called` with the route's
/// pattern, never its path: the TypeScript server counted its IPC channels.
/// Telemetry's own routes and the event socket are left out, as the
/// TypeScript server left out its own reports and the MCP channel.
pub async fn count_route(State(app): State<App>, request: Request, next: Next) -> Response {
    let channel = request
        .extensions()
        .get::<MatchedPath>()
        .map(|matched| format!("{} {}", request.method(), matched.as_str()))
        .filter(|channel| !channel.contains("/telemetry/") && !channel.ends_with("/events"));
    let Some(channel) = channel.filter(|_| app.telemetry.enabled()) else {
        return next.run(request).await;
    };
    let started = Instant::now();
    let response = next.run(request).await;
    let mut properties = Map::new();
    properties.insert("channel".into(), json!(channel));
    app.telemetry.count(
        "channel_called",
        properties,
        response.status().as_u16() < 400,
        started.elapsed().as_secs_f64() * 1000.0,
    );
    response
}
