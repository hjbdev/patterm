//! `GET /api/usage`: the Usage page's summary, with each quota window's chart
//! series; and `GET` and `PUT /api/settings/usage-plans`, the subscription
//! prices it compares usage with.

use laravel::http::Json;
use laravel::routing::Router;
use patterm_protocol::usage::{UsagePlanSettings, UsageQuery, UsageSummary};

use super::{ApiJson, ApiQuery};
use crate::mcp::refused;
use crate::settings;
use crate::usage::{Usage, time::now_ms};

pub fn routes(route: &mut Router) {
    route.get("/usage", summary);
    route.get("/settings/usage-plans", plans);
    route.put("/settings/usage-plans", update_plans);
}

async fn summary(ApiQuery(query): ApiQuery<UsageQuery>) -> laravel::Result<Json<UsageSummary>> {
    let days = query.days.unwrap_or(30);
    if ![1, 7, 30, 90].contains(&days) {
        return Err(refused("days must be 1, 7, 30 or 90"));
    }
    let usage = laravel::resolve::<Usage>().await?;
    Ok(Json(usage.cached_summary(days, now_ms(), true).await?))
}

async fn plans() -> laravel::Result<Json<UsagePlanSettings>> {
    Ok(Json(settings::read::<UsagePlanSettings>().await?))
}

async fn update_plans(
    ApiJson(plans): ApiJson<UsagePlanSettings>,
) -> laravel::Result<Json<UsagePlanSettings>> {
    Ok(Json(settings::update(plans).await?))
}
