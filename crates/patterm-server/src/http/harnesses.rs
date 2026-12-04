//! The installed agent CLIs, their presets and models, and transcript
//! images: what the TypeScript server's `patterm:settings:harness-presets:*`,
//! `patterm:harness:models:*` and `integrated_image` calls did.
//!
//! - `GET /api/harnesses`, `POST /api/harnesses/discover`
//! - `GET` and `PUT /api/settings/harness-presets`
//! - `GET /api/harnesses/models`, `POST /api/harnesses/models/refresh`
//! - `POST /api/harnesses/opencode/restart` (`opencode_service_restart`)
//! - `GET /api/transcript-images/{sha256}`

use axum::http::StatusCode;
use laravel::container::Inject;
use laravel::http::Json;
use laravel::routing::{Params, Router};
use patterm_protocol::harnesses::{
    Discovery, HarnessList, HarnessModelCatalog, HarnessPresetSettings, OpenCodeServiceRestarted,
    TranscriptImage,
};

use super::ApiJson;
use crate::config::ServerConfig;
use crate::harnesses::models::{self, ModelCatalog};
use crate::harnesses::{self, presets};
use crate::transcript_images;

pub fn routes(route: &mut Router) {
    route.get("/harnesses", list);
    route.post("/harnesses/discover", discover);
    route.get("/harnesses/models", models);
    route.post("/harnesses/models/refresh", refresh_models);
    route.post("/harnesses/opencode/restart", restart_opencode);
    route.get("/settings/harness-presets", presets);
    route.put("/settings/harness-presets", replace_presets);
    route.get("/transcript-images/{sha256}", transcript_image);
}

async fn list() -> laravel::Result<Json<HarnessList>> {
    Ok(Json(HarnessList {
        harnesses: harnesses::list().await?,
    }))
}

async fn discover() -> laravel::Result<Json<Discovery>> {
    let environment = crate::shell_environment::resolved().await;
    Ok(Json(harnesses::discover(&environment).await?))
}

async fn models() -> laravel::Result<Json<HarnessModelCatalog>> {
    Ok(Json(models::read().await?))
}

async fn refresh_models(
    catalog: Inject<ModelCatalog>,
) -> laravel::Result<Json<HarnessModelCatalog>> {
    Ok(Json(catalog.refresh().await?))
}

/// Interrupts every running OpenCode turn, including outside Patterm.
async fn restart_opencode() -> laravel::Result<Json<OpenCodeServiceRestarted>> {
    Ok(Json(crate::agents::opencode::restart_service().await?))
}

async fn presets() -> laravel::Result<Json<HarnessPresetSettings>> {
    Ok(Json(presets::read().await?))
}

async fn replace_presets(
    ApiJson(settings): ApiJson<HarnessPresetSettings>,
) -> laravel::Result<Json<HarnessPresetSettings>> {
    Ok(Json(presets::replace(settings).await?))
}

async fn transcript_image(
    config: Inject<ServerConfig>,
    Params(sha256): Params<String>,
) -> laravel::Result<Json<TranscriptImage>> {
    let directory = transcript_images::directory(&config.data_dir);
    transcript_images::read(&directory, &sha256)
        .await
        .map(Json)
        .ok_or_else(|| laravel::abort_with(StatusCode::NOT_FOUND, "This image is no longer stored"))
}
