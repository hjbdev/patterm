//! Settings › About's updates: `GET`/`PUT /api/settings/updates`, and
//! `POST /api/updates/check` and `/api/updates/apply`.

use laravel::container::Inject;
use laravel::http::Json;
use laravel::routing::Router;
use laravel::validation::Validate;
use patterm_protocol::updates::{UpdateApplied, UpdateSettingsChange, UpdateState};
use serde::Deserialize;

use super::ApiJson;
use crate::updates::Updates;

/// Browser form input for installing an update. The wire type stays the
/// generated one; these rules check the confirmation before it becomes one.
#[derive(Debug, Deserialize, Validate)]
#[serde(deny_unknown_fields)]
struct ApplyUpdate {
    #[serde(default)]
    #[validate(accepted, label = "confirmation")]
    confirmed: bool,
    #[serde(default)]
    #[validate(required, label = "version")]
    version: String,
    #[serde(default)]
    #[validate(required, regex(r"^[0-9a-f]{64}$"), label = "sha256")]
    sha256: String,
}

pub fn routes(route: &mut Router) {
    route.get("/settings/updates", show);
    route.put("/settings/updates", update);
    route.post("/updates/check", check);
    route.post("/updates/apply", apply);
}

async fn show(updates: Inject<Updates>) -> laravel::Result<Json<UpdateState>> {
    Ok(Json(updates.state().await?))
}

async fn update(
    updates: Inject<Updates>,
    ApiJson(change): ApiJson<UpdateSettingsChange>,
) -> laravel::Result<Json<UpdateState>> {
    Ok(Json(updates.update_settings(change).await?))
}

async fn check(updates: Inject<Updates>) -> laravel::Result<Json<UpdateState>> {
    Ok(Json(updates.check().await?))
}

async fn apply(
    updates: Inject<Updates>,
    ApiJson(input): ApiJson<ApplyUpdate>,
) -> laravel::Result<Json<UpdateApplied>> {
    input.validate().await?;
    Ok(Json(updates.apply(&input.version, &input.sha256).await?))
}
