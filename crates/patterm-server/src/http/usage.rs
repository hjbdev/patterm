//! `GET /api/usage`: the Usage page's summary, with each quota window's chart
//! series; and `GET` and `PUT /api/settings/usage-plans`, the subscription
//! prices it compares usage with.

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use patterm_protocol::usage::{UsagePlanSettings, UsageQuery, UsageSummary};

use super::{ApiJson, ApiQuery};
use crate::app::App;
use crate::error::AppResult;
use crate::mcp::refused;
use crate::settings;
use crate::usage::time::now_ms;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/usage", get(summary))
        .route("/api/settings/usage-plans", get(plans).put(update_plans))
}

async fn summary(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<UsageQuery>,
) -> AppResult<Json<UsageSummary>> {
    let days = query.days.unwrap_or(30);
    if ![1, 7, 30, 90].contains(&days) {
        return Err(refused("days must be 1, 7, 30 or 90"));
    }
    Ok(Json(
        app.usage.cached_summary(&app, days, now_ms(), true).await?,
    ))
}

async fn plans(State(app): State<App>) -> AppResult<Json<UsagePlanSettings>> {
    Ok(Json(
        settings::read::<UsagePlanSettings>(&app.db).await?,
    ))
}

async fn update_plans(
    State(app): State<App>,
    ApiJson(plans): ApiJson<UsagePlanSettings>,
) -> AppResult<Json<UsagePlanSettings>> {
    Ok(Json(settings::update(&app, plans).await?))
}
