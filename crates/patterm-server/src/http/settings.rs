//! `GET` and `PUT /api/settings/{appearance,layout,sidebar,idle-compaction,notifications}`,
//! and the status labels: `GET` and `POST /api/settings/status-labels`, and
//! `DELETE /api/settings/status-labels/{id}`. A scope's tab layout: `GET`
//! and `PUT /api/settings/tab-layouts/{scope}`. The Get started checklist:
//! `GET /api/settings/onboarding?refresh=` and `PUT /api/settings/onboarding`.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, header};
use axum::response::IntoResponse;
use patterm_protocol::auto_permissions::{
    AutoPermissionDecisionsPage, AutoPermissionDecisionsQuery, AutoPermissionSettingsPatch,
    AutoPermissionSettingsView, AutoPermissionTestResult,
};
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

use super::{ApiJson, ApiQuery, ApiRouter};
use crate::app::App;
use crate::error::AppResult;
use crate::settings::{self, Setting};
use crate::{status_labels, tab_layouts};

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .get("/api/settings/appearance", show::<AppearanceSettings>)
        .put("/api/settings/appearance", update::<AppearanceSettings>)
        .get("/api/settings/layout", show::<WorkspaceLayout>)
        .put("/api/settings/layout", update::<WorkspaceLayout>)
        .get("/api/settings/sidebar", show::<SidebarState>)
        .put("/api/settings/sidebar", update::<SidebarState>)
        .get("/api/settings/status-labels", status_labels)
        .post("/api/settings/status-labels", save_status_label)
        .delete("/api/settings/status-labels/{label}", delete_status_label)
        .get("/api/settings/notifications", show::<NotificationSettings>)
        .put("/api/settings/notifications", update_notifications)
        .get("/api/settings/onboarding", onboarding)
        .put("/api/settings/onboarding", update_onboarding)
        .get("/api/settings/tab-layouts/{scope}", tab_layout)
        .put("/api/settings/tab-layouts/{scope}", save_tab_layout)
        // Read with each harness's idle time; saved as the settings alone.
        .get("/api/settings/idle-compaction", idle_compaction)
        .put(
            "/api/settings/idle-compaction",
            update::<IdleCompactionSettings>,
        )
        // Read with each provider's availability; saved field by field.
        .get("/api/settings/auto-summaries", auto_summaries)
        .put("/api/settings/auto-summaries", update_auto_summaries)
        .post("/api/settings/auto-summaries/test", test_auto_summaries)
        .post(
            "/api/settings/auto-summaries/control",
            control_auto_summaries,
        )
        // Built-in Patterm Auto mode (central permission approver).
        .get("/api/settings/auto-permissions", auto_permissions)
        .put("/api/settings/auto-permissions", update_auto_permissions)
        .post("/api/settings/auto-permissions/test", test_auto_permissions)
        .get(
            "/api/settings/auto-permissions/decisions",
            auto_permission_decisions,
        )
        .get(
            "/api/settings/auto-permissions/decisions/export",
            export_auto_permission_decisions,
        )
}

async fn auto_permissions(State(app): State<App>) -> AppResult<Json<AutoPermissionSettingsView>> {
    Ok(Json(app.auto_permissions.view(&app).await?))
}

async fn update_auto_permissions(
    State(app): State<App>,
    ApiJson(patch): ApiJson<AutoPermissionSettingsPatch>,
) -> AppResult<Json<AutoPermissionSettingsView>> {
    Ok(Json(app.auto_permissions.update(&app, patch).await?))
}

async fn test_auto_permissions(
    State(app): State<App>,
    ApiJson(patch): ApiJson<AutoPermissionSettingsPatch>,
) -> AppResult<Json<AutoPermissionTestResult>> {
    Ok(Json(app.auto_permissions.test(&app, patch).await?))
}

async fn auto_permission_decisions(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<AutoPermissionDecisionsQuery>,
) -> AppResult<Json<AutoPermissionDecisionsPage>> {
    Ok(Json(app.auto_permissions.decisions(&app.db, &query).await?))
}

async fn export_auto_permission_decisions(State(app): State<App>) -> AppResult<impl IntoResponse> {
    let body = app.auto_permissions.export_jsonl(&app.db).await?;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/x-ndjson; charset=utf-8"),
            ),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static(
                    "attachment; filename=\"patterm-auto-permission-decisions.jsonl\"",
                ),
            ),
        ],
        body,
    ))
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
        crate::auto_summaries::control(
            &app,
            &input.session_id,
            &input.operation,
            &input.project_id,
        )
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
