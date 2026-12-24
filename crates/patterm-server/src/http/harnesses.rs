//! The installed agent CLIs, their presets and models, and transcript
//! images: what the TypeScript server's `patterm:settings:harness-presets:*`,
//! `patterm:harness:models:*` and `integrated_image` calls did.
//!
//! - `GET /api/harnesses`, `POST /api/harnesses/discover`
//! - `GET` and `PUT /api/settings/harness-presets`
//! - `GET /api/harnesses/models`, `POST /api/harnesses/models/refresh`
//! - `POST /api/harnesses/opencode/restart` (`opencode_service_restart`)
//! - `GET /api/transcript-images/{sha256}`

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use patterm_protocol::harnesses::{
    Discovery, HarnessList, HarnessModelCatalog, HarnessPresetSettings, OpenCodeServiceRestarted,
    TranscriptImage,
};

use super::{ApiJson, ApiRouter};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::harnesses::models;
use crate::harnesses::{self, presets};
use crate::transcript_images;

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .get("/api/harnesses", list)
        .post("/api/harnesses/discover", discover)
        .get("/api/harnesses/models", models)
        .post("/api/harnesses/models/refresh", refresh_models)
        .post("/api/harnesses/opencode/restart", restart_opencode)
        .get("/api/settings/harness-presets", presets)
        .put("/api/settings/harness-presets", replace_presets)
        .get("/api/transcript-images/{sha256}", transcript_image)
}

async fn list(State(app): State<App>) -> AppResult<Json<HarnessList>> {
    Ok(Json(HarnessList {
        harnesses: harnesses::list(&app.db).await?,
    }))
}

async fn discover(State(app): State<App>) -> AppResult<Json<Discovery>> {
    Ok(Json(harnesses::rediscover(&app).await?))
}

async fn models(State(app): State<App>) -> AppResult<Json<HarnessModelCatalog>> {
    Ok(Json(models::read(&app.db).await?))
}

/// Finds the CLIs again before asking them, since one may have moved.
async fn refresh_models(State(app): State<App>) -> AppResult<Json<HarnessModelCatalog>> {
    harnesses::rediscover(&app).await?;
    Ok(Json(app.model_catalog.refresh(&app).await?))
}

/// Interrupts every running OpenCode turn, including outside Patterm.
async fn restart_opencode(State(app): State<App>) -> AppResult<Json<OpenCodeServiceRestarted>> {
    Ok(Json(crate::agents::opencode::restart_service(&app).await?))
}

async fn presets(State(app): State<App>) -> AppResult<Json<HarnessPresetSettings>> {
    Ok(Json(presets::read(&app.db).await?))
}

async fn replace_presets(
    State(app): State<App>,
    ApiJson(settings): ApiJson<HarnessPresetSettings>,
) -> AppResult<Json<HarnessPresetSettings>> {
    Ok(Json(presets::replace(&app, settings).await?))
}

async fn transcript_image(
    State(app): State<App>,
    Path(sha256): Path<String>,
) -> AppResult<Json<TranscriptImage>> {
    let directory = transcript_images::directory(&app.config.data_dir);
    let mut image = transcript_images::read(&directory, &sha256).await;
    if image.is_none() {
        // Feed posts keep their images past the transcript store's week.
        let feed = crate::feed::image_directory(&app.config.data_dir);
        image = transcript_images::read(&feed, &sha256).await;
    }
    image
        .map(Json)
        .ok_or_else(|| AppError::http(StatusCode::NOT_FOUND, "This image is no longer stored"))
}
