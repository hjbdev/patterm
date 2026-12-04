//! `/api/routines` and `/api/routine-runs`: the owner's Scheduled page. The
//! owner reaches every project's routines and runs.

use laravel::container::Inject;
use laravel::http::Json;
use laravel::routing::{Params, Router};
use patterm_protocol::routines::{
    RoutineChanges, RoutineDeleted, RoutineList, RoutineLogQuery, RoutineRecord, RoutineRunRecord,
    RoutineRuns, RoutineRunsQuery,
};

use super::{ApiJson, ApiQuery};
use crate::routines::{Actor, Problem, Routines, Within};

pub fn routes(route: &mut Router) {
    route.get("/routines", list);
    route.post("/routines", create);
    route.put("/routines/{routine}", update);
    route.delete("/routines/{routine}", delete);
    route.post("/routines/{routine}/run", run_now);
    route.get("/routines/{routine}/runs", runs);
    route.get("/routine-runs", log);
    route.get("/routine-runs/{run}", run);
}

fn page(
    value: Option<i64>,
    default: i64,
    min: i64,
    max: i64,
    field: &'static str,
) -> laravel::Result<i64> {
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

async fn list(routines: Inject<Routines>) -> laravel::Result<Json<RoutineList>> {
    Ok(Json(RoutineList {
        routines: routines.list(None).await.map_err(Problem::for_http)?,
    }))
}

async fn create(
    routines: Inject<Routines>,
    ApiJson(changes): ApiJson<RoutineChanges>,
) -> laravel::Result<Json<RoutineRecord>> {
    Ok(Json(
        routines
            .create(changes, &Actor::User)
            .await
            .map_err(Problem::for_http)?,
    ))
}

async fn update(
    routines: Inject<Routines>,
    Params(routine_id): Params<String>,
    ApiJson(changes): ApiJson<RoutineChanges>,
) -> laravel::Result<Json<RoutineRecord>> {
    Ok(Json(
        routines
            .update(&routine_id, changes, Within::Workspace)
            .await
            .map_err(Problem::for_http)?,
    ))
}

async fn delete(
    routines: Inject<Routines>,
    Params(routine_id): Params<String>,
) -> laravel::Result<Json<RoutineDeleted>> {
    routines
        .delete(&routine_id, Within::Workspace)
        .await
        .map_err(Problem::for_http)?;
    Ok(Json(RoutineDeleted { ok: true }))
}

async fn run_now(
    routines: Inject<Routines>,
    Params(routine_id): Params<String>,
) -> laravel::Result<Json<RoutineRunRecord>> {
    Ok(Json(
        routines
            .run_now(&routine_id, Within::Workspace)
            .await
            .map_err(Problem::for_http)?,
    ))
}

async fn runs(
    routines: Inject<Routines>,
    Params(routine_id): Params<String>,
    ApiQuery(query): ApiQuery<RoutineRunsQuery>,
) -> laravel::Result<Json<RoutineRuns>> {
    let limit = page(query.limit, 20, 1, 100, "limit")?;
    Ok(Json(RoutineRuns {
        runs: routines
            .runs(&routine_id, limit)
            .await
            .map_err(Problem::for_http)?,
    }))
}

async fn log(
    routines: Inject<Routines>,
    ApiQuery(query): ApiQuery<RoutineLogQuery>,
) -> laravel::Result<Json<RoutineRuns>> {
    let limit = page(query.limit, 20, 1, 100, "limit")?;
    let offset = page(query.offset, 0, 0, i64::MAX, "offset")?;
    let routine_id = query.routine_id.filter(|id| !id.is_empty());
    Ok(Json(RoutineRuns {
        runs: routines
            .reports(limit, offset, routine_id.as_deref(), None)
            .await
            .map_err(Problem::for_http)?,
    }))
}

async fn run(
    routines: Inject<Routines>,
    Params(run_id): Params<String>,
) -> laravel::Result<Json<RoutineRunRecord>> {
    Ok(Json(
        routines.get_run(&run_id).await.map_err(Problem::for_http)?,
    ))
}
