//! Settings › About's updates: `GET`/`PUT /api/settings/updates`, and
//! `POST /api/updates/check` and `/api/updates/apply`.

use laravel::container::Inject;
use laravel::http::Json;
use laravel::routing::Router;
use patterm_protocol::updates::{UpdateApplied, UpdateApply, UpdateSettingsChange, UpdateState};

use super::ApiJson;
use crate::updates::Updates;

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
    ApiJson(input): ApiJson<UpdateApply>,
) -> laravel::Result<Json<UpdateApplied>> {
    Ok(Json(updates.apply(&input.version, &input.sha256).await?))
}
