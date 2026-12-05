//! `/api/routines` and `/api/routine-runs`: the owner's Scheduled page. The
//! owner reaches every project's routines and runs.

use axum::extract::{Path, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use patterm_protocol::routines::{
    RoutineChanges, RoutineDeleted, RoutineList, RoutineLogQuery, RoutineRecord, RoutineRunRecord,
    RoutineRuns, RoutineRunsQuery,
};

use super::{ApiJson, ApiQuery};
use crate::app::App;
use crate::error::AppResult;
use crate::routines::{Actor, Problem, Within};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/routines", get(list).post(create))
        .route("/api/routines/{routine}", put(update).delete(delete))
        .route("/api/routines/{routine}/run", post(run_now))
        .route("/api/routines/{routine}/runs", get(runs))
        .route("/api/routine-runs", get(log))
        .route("/api/routine-runs/{run}", get(run))
}

fn page(
    value: Option<i64>,
    default: i64,
    min: i64,
    max: i64,
    field: &'static str,
) -> AppResult<i64> {
    let value = value.unwrap_or(default);
    if (min..=max).contains(&value) {
        Ok(value)
    } else {
        Err(Problem::Invalid {
            field,
            problem: format!("must be between {min} and {max}"),
        }
        .for_http())
    }
}

async fn list(State(app): State<App>) -> AppResult<Json<RoutineList>> {
    Ok(Json(RoutineList {
        routines: app
            .routines
            .list(&app.db, None)
            .await
            .map_err(Problem::for_http)?,
    }))
}

async fn create(
    State(app): State<App>,
    ApiJson(changes): ApiJson<RoutineChanges>,
) -> AppResult<Json<RoutineRecord>> {
    Ok(Json(
        app.routines
            .create(&app, changes, &Actor::User)
            .await
            .map_err(Problem::for_http)?,
    ))
}

async fn update(
    State(app): State<App>,
    Path(routine_id): Path<String>,
    ApiJson(changes): ApiJson<RoutineChanges>,
) -> AppResult<Json<RoutineRecord>> {
    Ok(Json(
        app.routines
            .update(&app, &routine_id, changes, Within::Workspace)
            .await
            .map_err(Problem::for_http)?,
    ))
}

async fn delete(
    State(app): State<App>,
    Path(routine_id): Path<String>,
) -> AppResult<Json<RoutineDeleted>> {
    app.routines
        .delete(&app, &routine_id, Within::Workspace)
        .await
        .map_err(Problem::for_http)?;
    Ok(Json(RoutineDeleted { ok: true }))
}

async fn run_now(
    State(app): State<App>,
    Path(routine_id): Path<String>,
) -> AppResult<Json<RoutineRunRecord>> {
    Ok(Json(
        app.routines
            .run_now(&app, &routine_id, Within::Workspace)
            .await
            .map_err(Problem::for_http)?,
    ))
}

async fn runs(
    State(app): State<App>,
    Path(routine_id): Path<String>,
    ApiQuery(query): ApiQuery<RoutineRunsQuery>,
) -> AppResult<Json<RoutineRuns>> {
    let limit = page(query.limit, 20, 1, 100, "limit")?;
    Ok(Json(RoutineRuns {
        runs: app
            .routines
            .runs(&app.db, &routine_id, limit)
            .await
            .map_err(Problem::for_http)?,
    }))
}

async fn log(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<RoutineLogQuery>,
) -> AppResult<Json<RoutineRuns>> {
    let limit = page(query.limit, 20, 1, 100, "limit")?;
    let offset = page(query.offset, 0, 0, i64::MAX, "offset")?;
    let routine_id = query.routine_id.filter(|id| !id.is_empty());
    Ok(Json(RoutineRuns {
        runs: app
            .routines
            .reports(&app.db, limit, offset, routine_id.as_deref(), None)
            .await
            .map_err(Problem::for_http)?,
    }))
}

async fn run(
    State(app): State<App>,
    Path(run_id): Path<String>,
) -> AppResult<Json<RoutineRunRecord>> {
    Ok(Json(
        app.routines
            .get_run(&app.db, &run_id)
            .await
            .map_err(Problem::for_http)?,
    ))
}
