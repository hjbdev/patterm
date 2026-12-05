//! `GET` and `PUT /api/settings/{appearance,layout,sidebar,idle-compaction,notifications}`,
//! and the status labels: `GET` and `POST /api/settings/status-labels`, and
//! `DELETE /api/settings/status-labels/{id}`. A scope's tab layout: `GET`
//! and `PUT /api/settings/tab-layouts/{scope}`. The Get started checklist:
//! `GET /api/settings/onboarding?refresh=` and `PUT /api/settings/onboarding`.

use axum::extract::{Path, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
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
use crate::app::App;
use crate::error::AppResult;
use crate::settings::{self, Setting};
use crate::{status_labels, tab_layouts};

pub fn routes() -> Router<App> {
    Router::new()
        .route(
            "/api/settings/appearance",
            get(show::<AppearanceSettings>).put(update::<AppearanceSettings>),
        )
        .route(
            "/api/settings/layout",
            get(show::<WorkspaceLayout>).put(update::<WorkspaceLayout>),
        )
        .route(
            "/api/settings/sidebar",
            get(show::<SidebarState>).put(update::<SidebarState>),
        )
        .route(
            "/api/settings/status-labels",
            get(status_labels).post(save_status_label),
        )
        .route(
            "/api/settings/status-labels/{label}",
            delete(delete_status_label),
        )
        .route(
            "/api/settings/notifications",
            get(show::<NotificationSettings>).put(update_notifications),
        )
        .route(
            "/api/settings/onboarding",
            get(onboarding).put(update_onboarding),
        )
        .route(
            "/api/settings/tab-layouts/{scope}",
            get(tab_layout).put(save_tab_layout),
        )
        // Read with each harness's idle time; saved as the settings alone.
        .route(
            "/api/settings/idle-compaction",
            get(idle_compaction).put(update::<IdleCompactionSettings>),
        )
        // Read with each provider's availability; saved field by field.
        .route(
            "/api/settings/auto-summaries",
            get(auto_summaries).put(update_auto_summaries),
        )
        .route(
            "/api/settings/auto-summaries/test",
            post(test_auto_summaries),
        )
        .route(
            "/api/settings/auto-summaries/control",
            post(control_auto_summaries),
        )
}

async fn auto_summaries(State(app): State<App>) -> AppResult<Json<AutoSummaryStatus>> {
    Ok(Json(crate::auto_summaries::status(&app).await?))
}

async fn update_auto_summaries(
    State(app): State<App>,
    ApiJson(patch): ApiJson<AutoSummarySettingsPatch>,
) -> AppResult<Json<AutoSummarySettings>> {
    Ok(Json(crate::auto_summaries::update(&app, patch).await?))
}

async fn test_auto_summaries(
    State(app): State<App>,
    ApiJson(patch): ApiJson<AutoSummarySettingsPatch>,
) -> AppResult<Json<serde_json::Value>> {
    Ok(Json(crate::auto_summaries::test(&app, patch).await?))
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
    State(app): State<App>,
    ApiJson(input): ApiJson<SummaryControl>,
) -> AppResult<Json<serde_json::Value>> {
    Ok(Json(
        crate::auto_summaries::control(&app, &input.session_id, &input.operation, &input.project_id)
            .await?,
    ))
}

async fn idle_compaction(State(app): State<App>) -> AppResult<Json<IdleCompaction>> {
    Ok(Json(crate::agents::compaction::describe(&app.db).await?))
}

/// Saved whole; turning subagent notifications off reads theirs.
async fn update_notifications(
    State(app): State<App>,
    ApiJson(input): ApiJson<NotificationSettings>,
) -> AppResult<Json<NotificationSettings>> {
    Ok(Json(
        crate::notifications::update_settings(&app, input).await?,
    ))
}

async fn onboarding(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<OnboardingQuery>,
) -> AppResult<Json<OnboardingStatus>> {
    Ok(Json(crate::onboarding::status(&app, query.refresh).await?))
}

async fn update_onboarding(
    State(app): State<App>,
    ApiJson(input): ApiJson<UpdateOnboarding>,
) -> AppResult<Json<OnboardingUpdated>> {
    Ok(Json(
        crate::onboarding::update(&app, input.dismissed).await?,
    ))
}

async fn status_labels(State(app): State<App>) -> AppResult<Json<StatusLabelSettings>> {
    Ok(Json(status_labels::settings(&app.db).await?))
}

/// Adds a label, or edits the one its `id` names.
async fn save_status_label(
    State(app): State<App>,
    ApiJson(input): ApiJson<SaveStatusLabel>,
) -> AppResult<Json<StatusLabelSettings>> {
    Ok(Json(status_labels::save(&app, input).await?))
}

async fn delete_status_label(
    State(app): State<App>,
    Path(id): Path<String>,
) -> AppResult<Json<StatusLabelSettings>> {
    Ok(Json(status_labels::delete(&app, &id).await?))
}

async fn tab_layout(
    State(app): State<App>,
    Path(scope): Path<String>,
) -> AppResult<Json<StoredTabLayout>> {
    Ok(Json(tab_layouts::get(&app.db, &scope).await?))
}

async fn save_tab_layout(
    State(app): State<App>,
    Path(scope): Path<String>,
    ApiJson(layout): ApiJson<SaveTabLayout>,
) -> AppResult<Json<StoredTabLayout>> {
    Ok(Json(tab_layouts::save(&app, &scope, layout).await?))
}

async fn show<S: Setting>(State(app): State<App>) -> AppResult<Json<S>> {
    Ok(Json(settings::read::<S>(&app.db).await?))
}

async fn update<S: Setting>(
    State(app): State<App>,
    ApiJson(setting): ApiJson<S>,
) -> AppResult<Json<S>> {
    Ok(Json(settings::update(&app, setting).await?))
}
