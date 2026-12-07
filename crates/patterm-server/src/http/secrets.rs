//! `GET /api/processes/{process}/secrets`: an agent's secrets, without
//! values. The owner answers them over the socket (`secrets::socket`).

use axum::Json;
use axum::extract::{Path, State};
use patterm_protocol::secrets::SessionSecrets;

use super::ApiRouter;
use crate::app::App;
use crate::error::AppResult;

pub fn routes() -> ApiRouter {
    ApiRouter::new().get("/api/processes/{process}/secrets", list)
}

async fn list(
    State(app): State<App>,
    Path(process): Path<String>,
) -> AppResult<Json<SessionSecrets>> {
    Ok(Json(
        crate::secrets::socket::session_list(&app, &process).await?,
    ))
}
