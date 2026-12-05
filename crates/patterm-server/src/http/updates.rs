//! Settings › About's updates: `GET`/`PUT /api/settings/updates`, and
//! `POST /api/updates/check` and `/api/updates/apply`.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use patterm_protocol::updates::{UpdateApplied, UpdateSettingsChange, UpdateState};
use regex::Regex;
use serde::Deserialize;

use super::ApiJson;
use crate::app::App;
use crate::error::{AppError, AppResult};

static SHA256_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-f]{64}$").expect("sha256 regex is valid"));

/// Browser form input for installing an update. The wire type stays the
/// generated one; these rules check the confirmation before it becomes one.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyUpdate {
    #[serde(default)]
    confirmed: bool,
    #[serde(default)]
    version: String,
    #[serde(default)]
    sha256: String,
}

impl ApplyUpdate {
    fn validate(&self) -> AppResult<()> {
        let mut errors: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if !self.confirmed {
            errors.insert(
                "confirmed".to_owned(),
                vec!["The confirmation must be accepted.".to_owned()],
            );
        }
        if self.version.trim().is_empty() {
            errors.insert(
                "version".to_owned(),
                vec!["The version field is required.".to_owned()],
            );
        }
        if self.sha256.trim().is_empty() || !SHA256_PATTERN.is_match(&self.sha256) {
            errors.insert(
                "sha256".to_owned(),
                vec!["The sha256 field format is invalid.".to_owned()],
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
        .route("/api/settings/updates", get(show).put(update))
        .route("/api/updates/check", post(check))
        .route("/api/updates/apply", post(apply))
}

async fn show(State(app): State<App>) -> AppResult<Json<UpdateState>> {
    Ok(Json(app.updates.state(&app.db).await?))
}

async fn update(
    State(app): State<App>,
    ApiJson(change): ApiJson<UpdateSettingsChange>,
) -> AppResult<Json<UpdateState>> {
    Ok(Json(app.updates.update_settings(&app, change).await?))
}

async fn check(State(app): State<App>) -> AppResult<Json<UpdateState>> {
    Ok(Json(app.updates.check(&app).await?))
}

async fn apply(
    State(app): State<App>,
    ApiJson(input): ApiJson<ApplyUpdate>,
) -> AppResult<Json<UpdateApplied>> {
    input.validate()?;
    Ok(Json(
        app.updates
            .apply(&app, &input.version, &input.sha256)
            .await?,
    ))
}
