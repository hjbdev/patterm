//! `GET` and `PUT /api/settings/{appearance,layout,sidebar}`, and the
//! status labels: `GET` and `POST /api/settings/status-labels`, and
//! `DELETE /api/settings/status-labels/{id}`.

use laravel::http::Json;
use laravel::routing::{Params, Router};
use patterm_protocol::settings::{AppearanceSettings, SidebarState, WorkspaceLayout};
use patterm_protocol::status_labels::{SaveStatusLabel, StatusLabelSettings};

use super::ApiJson;
use crate::settings::{self, Setting};
use crate::status_labels;

pub fn routes(route: &mut Router) {
    route.get("/settings/appearance", show::<AppearanceSettings>);
    route.put("/settings/appearance", update::<AppearanceSettings>);
    route.get("/settings/layout", show::<WorkspaceLayout>);
    route.put("/settings/layout", update::<WorkspaceLayout>);
    route.get("/settings/sidebar", show::<SidebarState>);
    route.put("/settings/sidebar", update::<SidebarState>);
    route.get("/settings/status-labels", status_labels);
    route.post("/settings/status-labels", save_status_label);
    route.delete("/settings/status-labels/{label}", delete_status_label);
}

async fn status_labels() -> laravel::Result<Json<StatusLabelSettings>> {
    Ok(Json(status_labels::settings().await?))
}

/// Adds a label, or edits the one its `id` names.
async fn save_status_label(
    ApiJson(input): ApiJson<SaveStatusLabel>,
) -> laravel::Result<Json<StatusLabelSettings>> {
    Ok(Json(status_labels::save(input).await?))
}

async fn delete_status_label(
    Params(id): Params<String>,
) -> laravel::Result<Json<StatusLabelSettings>> {
    Ok(Json(status_labels::delete(&id).await?))
}

async fn show<S: Setting>() -> laravel::Result<Json<S>> {
    Ok(Json(settings::read::<S>().await?))
}

async fn update<S: Setting>(ApiJson(setting): ApiJson<S>) -> laravel::Result<Json<S>> {
    Ok(Json(settings::update(setting).await?))
}
