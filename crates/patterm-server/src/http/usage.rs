//! `GET /api/usage`: the Usage page's summary, with each quota window's chart
//! series; and `GET` and `PUT /api/settings/usage-plans`, the subscription
//! prices it compares usage with.

use axum::Json;
use axum::extract::State;
use patterm_protocol::usage::{UsagePlanSettings, UsageQuery, UsageSummary};

use super::{ApiJson, ApiQuery, ApiRouter};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::settings;
use crate::usage::time::now_ms;

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .get("/api/usage", summary)
        .get("/api/settings/usage-plans", plans)
        .put("/api/settings/usage-plans", update_plans)
}

async fn summary(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<UsageQuery>,
) -> AppResult<Json<UsageSummary>> {
    let days = query.days.unwrap_or(30);
    if ![1, 7, 30, 90].contains(&days) {
        return Err(AppError::refused("days must be 1, 7, 30 or 90"));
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
