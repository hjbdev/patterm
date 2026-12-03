//! `GET /api/workbench`, with the `epoch` and `version` a client holds, and
//! `GET /api/workbench/record` for a process the snapshot no longer lists.

use laravel::container::Inject;
use laravel::http::Json;
use laravel::routing::Router;
use patterm_protocol::workbench::{
    WorkbenchRead, WorkbenchRecord, WorkbenchRecordQuery, WorkbenchSince,
};

use super::ApiQuery;
use crate::workbench::{self, Workbench};

pub fn routes(route: &mut Router) {
    route.get("/workbench", read);
    route.get("/workbench/record", record);
}

async fn read(
    workbench: Inject<Workbench>,
    ApiQuery(since): ApiQuery<WorkbenchSince>,
) -> laravel::Result<Json<WorkbenchRead>> {
    Ok(Json(workbench.read(since).await?))
}

async fn record(
    ApiQuery(query): ApiQuery<WorkbenchRecordQuery>,
) -> laravel::Result<Json<WorkbenchRecord>> {
    Ok(Json(workbench::record(query).await?))
}
