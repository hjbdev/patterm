//! `GET` and `PUT /api/settings/{appearance,layout,sidebar}`.

use laravel::http::Json;
use laravel::routing::Router;
use patterm_protocol::settings::{AppearanceSettings, SidebarState, WorkspaceLayout};

use super::ApiJson;
use crate::settings::{self, Setting};

pub fn routes(route: &mut Router) {
    route.get("/settings/appearance", show::<AppearanceSettings>);
    route.put("/settings/appearance", update::<AppearanceSettings>);
    route.get("/settings/layout", show::<WorkspaceLayout>);
    route.put("/settings/layout", update::<WorkspaceLayout>);
    route.get("/settings/sidebar", show::<SidebarState>);
    route.put("/settings/sidebar", update::<SidebarState>);
}

async fn show<S: Setting>() -> laravel::Result<Json<S>> {
    Ok(Json(settings::read::<S>().await?))
}

async fn update<S: Setting>(ApiJson(setting): ApiJson<S>) -> laravel::Result<Json<S>> {
    Ok(Json(settings::update(setting).await?))
}
