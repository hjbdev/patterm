//! `GET /api/processes/{process}/secrets`: an agent's secrets, without
//! values. The owner answers them over the socket (`secrets::socket`).

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use patterm_protocol::secrets::SessionSecrets;

use crate::app::App;
use crate::error::AppResult;

pub fn routes() -> Router<App> {
    Router::new().route("/api/processes/{process}/secrets", get(list))
}

async fn list(
    State(app): State<App>,
    Path(process): Path<String>,
) -> AppResult<Json<SessionSecrets>> {
    Ok(Json(
        crate::secrets::socket::session_list(&app, &process).await?,
    ))
}
