//! HTTP routes for unified Psychoscript & prompt automations (`/api/automations`).

use axum::Json;
use axum::extract::{Path, State};
use patterm_protocol::automations::{
    AutomationCreate, AutomationDeleted, AutomationList, AutomationLogQuery, AutomationRecord,
    AutomationRunRecord, AutomationRuns, AutomationRunsQuery, AutomationUpdate,
};

use super::{ApiJson, ApiQuery, ApiRouter};
use crate::app::App;
use crate::automations::Creator;
use crate::error::AppResult;

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .get("/api/automations", list)
        .post("/api/automations", create)
        .get("/api/automations/{automation}", get)
        .put("/api/automations/{automation}", update)
        .delete("/api/automations/{automation}", delete)
        .post("/api/automations/{automation}/run", run_now)
        .get("/api/automations/{automation}/runs", runs)
        .get("/api/automation-runs", log)
        .get("/api/automation-runs/{run}", run)
}

async fn list(State(app): State<App>) -> AppResult<Json<AutomationList>> {
    Ok(Json(AutomationList {
        automations: app.automations.list(&app.db, None).await?,
    }))
}

async fn create(
    State(app): State<App>,
    ApiJson(input): ApiJson<AutomationCreate>,
) -> AppResult<Json<AutomationRecord>> {
    let created = app
        .automations
        .create(&app, input, Creator::User, None)
        .await?;
    Ok(Json(created))
}

async fn get(
    State(app): State<App>,
    Path(automation_id): Path<String>,
) -> AppResult<Json<AutomationRecord>> {
    Ok(Json(app.automations.get(&app.db, &automation_id).await?))
}

async fn update(
    State(app): State<App>,
    Path(automation_id): Path<String>,
    ApiJson(patch): ApiJson<AutomationUpdate>,
) -> AppResult<Json<AutomationRecord>> {
    Ok(Json(
        app.automations.update(&app, &automation_id, patch).await?,
    ))
}

async fn delete(
    State(app): State<App>,
    Path(automation_id): Path<String>,
) -> AppResult<Json<AutomationDeleted>> {
    app.automations.delete(&app, &automation_id).await?;
    Ok(Json(AutomationDeleted { ok: true }))
}

async fn run_now(
    State(app): State<App>,
    Path(automation_id): Path<String>,
) -> AppResult<Json<AutomationRunRecord>> {
    Ok(Json(app.automations.run_now(&app, &automation_id).await?))
}

async fn runs(
    State(app): State<App>,
    Path(automation_id): Path<String>,
    ApiQuery(query): ApiQuery<AutomationRunsQuery>,
) -> AppResult<Json<AutomationRuns>> {
    Ok(Json(AutomationRuns {
        runs: app
            .automations
            .runs(&app.db, &automation_id, query.limit.unwrap_or(50))
            .await?,
    }))
}

async fn log(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<AutomationLogQuery>,
) -> AppResult<Json<AutomationRuns>> {
    Ok(Json(AutomationRuns {
        runs: app.automations.log(&app.db, &query).await?,
    }))
}

async fn run(
    State(app): State<App>,
    Path(run_id): Path<String>,
) -> AppResult<Json<AutomationRunRecord>> {
    Ok(Json(app.automations.get_run(&app.db, &run_id).await?))
}
