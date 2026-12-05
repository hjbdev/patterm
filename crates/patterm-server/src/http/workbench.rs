//! `GET /api/workbench`, with the `epoch` and `version` a client holds, and
//! `GET /api/workbench/record` for a process the snapshot no longer lists.

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use patterm_protocol::workbench::{
    WorkbenchRead, WorkbenchRecord, WorkbenchRecordQuery, WorkbenchSince,
};

use super::ApiQuery;
use crate::app::App;
use crate::error::AppResult;
use crate::workbench;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/workbench", get(read))
        .route("/api/workbench/record", get(record))
}

async fn read(
    State(app): State<App>,
    ApiQuery(since): ApiQuery<WorkbenchSince>,
) -> AppResult<Json<WorkbenchRead>> {
    Ok(Json(app.workbench.read(&app, since).await?))
}

async fn record(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<WorkbenchRecordQuery>,
) -> AppResult<Json<WorkbenchRecord>> {
    Ok(Json(workbench::record(&app.db, query).await?))
}
