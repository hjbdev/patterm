//! `GET` and `PUT /api/settings/{appearance,layout,sidebar,idle-compaction,notifications}`,
//! and the status labels: `GET` and `POST /api/settings/status-labels`, and
//! `DELETE /api/settings/status-labels/{id}`. A scope's tab layout: `GET`
//! and `PUT /api/settings/tab-layouts/{scope}`. The Get started checklist:
//! `GET /api/settings/onboarding?refresh=` and `PUT /api/settings/onboarding`.

use laravel::http::Json;
use laravel::routing::{Params, Router};
use patterm_protocol::auto_summaries::{
    AutoSummarySettings, AutoSummarySettingsPatch, AutoSummaryStatus,
};
use patterm_protocol::notifications::NotificationSettings;
use patterm_protocol::onboarding::{
    OnboardingQuery, OnboardingStatus, OnboardingUpdated, UpdateOnboarding,
};
use patterm_protocol::settings::{
    AppearanceSettings, IdleCompaction, IdleCompactionSettings, SidebarState, WorkspaceLayout,
};
use patterm_protocol::status_labels::{SaveStatusLabel, StatusLabelSettings};
use patterm_protocol::tab_layouts::{SaveTabLayout, StoredTabLayout};

use super::{ApiJson, ApiQuery};
use crate::settings::{self, Setting};
use crate::{status_labels, tab_layouts};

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
    route.get("/settings/notifications", show::<NotificationSettings>);
    route.put("/settings/notifications", update_notifications);
    route.get("/settings/onboarding", onboarding);
    route.put("/settings/onboarding", update_onboarding);
    route.get("/settings/tab-layouts/{scope}", tab_layout);
    route.put("/settings/tab-layouts/{scope}", save_tab_layout);
    // Read with each harness's idle time; saved as the settings alone.
    route.get("/settings/idle-compaction", idle_compaction);
    route.put(
        "/settings/idle-compaction",
        update::<IdleCompactionSettings>,
    );
    // Read with each provider's availability; saved field by field.
    route.get("/settings/auto-summaries", auto_summaries);
    route.put("/settings/auto-summaries", update_auto_summaries);
    route.post("/settings/auto-summaries/test", test_auto_summaries);
    route.post("/settings/auto-summaries/control", control_auto_summaries);
}

async fn auto_summaries() -> laravel::Result<Json<AutoSummaryStatus>> {
    Ok(Json(crate::auto_summaries::status().await?))
}

async fn update_auto_summaries(
    ApiJson(patch): ApiJson<AutoSummarySettingsPatch>,
) -> laravel::Result<Json<AutoSummarySettings>> {
    Ok(Json(crate::auto_summaries::update(patch).await?))
}

async fn test_auto_summaries(
    ApiJson(patch): ApiJson<AutoSummarySettingsPatch>,
) -> laravel::Result<Json<serde_json::Value>> {
    Ok(Json(crate::auto_summaries::test(patch).await?))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SummaryControl {
    session_id: String,
    project_id: String,
    #[serde(default = "inspect")]
    operation: String,
}

fn inspect() -> String {
    "inspect".to_owned()
}

async fn control_auto_summaries(
    ApiJson(input): ApiJson<SummaryControl>,
) -> laravel::Result<Json<serde_json::Value>> {
    Ok(Json(
        crate::auto_summaries::control(&input.session_id, &input.operation, &input.project_id)
            .await?,
    ))
}

async fn idle_compaction() -> laravel::Result<Json<IdleCompaction>> {
    Ok(Json(crate::agents::compaction::describe().await?))
}

/// Saved whole; turning subagent notifications off reads theirs.
async fn update_notifications(
    ApiJson(input): ApiJson<NotificationSettings>,
) -> laravel::Result<Json<NotificationSettings>> {
    Ok(Json(crate::notifications::update_settings(input).await?))
}

async fn onboarding(
    ApiQuery(query): ApiQuery<OnboardingQuery>,
) -> laravel::Result<Json<OnboardingStatus>> {
    Ok(Json(crate::onboarding::status(query.refresh).await?))
}

async fn update_onboarding(
    ApiJson(input): ApiJson<UpdateOnboarding>,
) -> laravel::Result<Json<OnboardingUpdated>> {
    Ok(Json(crate::onboarding::update(input.dismissed).await?))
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

async fn tab_layout(Params(scope): Params<String>) -> laravel::Result<Json<StoredTabLayout>> {
    Ok(Json(tab_layouts::get(&scope).await?))
}

async fn save_tab_layout(
    Params(scope): Params<String>,
    ApiJson(layout): ApiJson<SaveTabLayout>,
) -> laravel::Result<Json<StoredTabLayout>> {
    Ok(Json(tab_layouts::save(&scope, layout).await?))
}

async fn show<S: Setting>() -> laravel::Result<Json<S>> {
    Ok(Json(settings::read::<S>().await?))
}

async fn update<S: Setting>(ApiJson(setting): ApiJson<S>) -> laravel::Result<Json<S>> {
    Ok(Json(settings::update(setting).await?))
}
