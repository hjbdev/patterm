//! Settings › About's updates: `GET`/`PUT /api/settings/updates`, and
//! `POST /api/updates/check` and `/api/updates/apply`.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use axum::Json;
use axum::extract::State;
use patterm_protocol::updates::{UpdateApplied, UpdateApply, UpdateSettingsChange, UpdateState};
use regex::Regex;

use super::{ApiJson, ApiRouter};
use crate::app::App;
use crate::error::{AppError, AppResult};

static SHA256_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-f]{64}$").expect("sha256 regex is valid"));

fn validate(input: &UpdateApply) -> AppResult<()> {
    let mut errors: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if !input.confirmed {
        errors.insert(
            "confirmed".to_owned(),
            vec!["The confirmation must be accepted.".to_owned()],
        );
    }
    if input.version.trim().is_empty() {
        errors.insert(
            "version".to_owned(),
            vec!["The version field is required.".to_owned()],
        );
    }
    if input.sha256.trim().is_empty() || !SHA256_PATTERN.is_match(&input.sha256) {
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

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .get("/api/settings/updates", show)
        .put("/api/settings/updates", update)
        .post("/api/updates/check", check)
        .post("/api/updates/apply", apply)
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
    ApiJson(input): ApiJson<UpdateApply>,
) -> AppResult<Json<UpdateApplied>> {
    validate(&input)?;
    Ok(Json(
        app.updates
            .apply(&app, &input.version, &input.sha256)
            .await?,
    ))
}
