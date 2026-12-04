//! `GET /api/processes/{process}/secrets`: an agent's secrets, without
//! values. The owner answers them over the socket (`secrets::socket`).

use laravel::http::Json;
use laravel::routing::{Params, Router};
use patterm_protocol::secrets::SessionSecrets;

pub fn routes(route: &mut Router) {
    route.get("/processes/{process}/secrets", list);
}

async fn list(Params(process): Params<String>) -> laravel::Result<Json<SessionSecrets>> {
    Ok(Json(crate::secrets::socket::session_list(&process).await?))
}
