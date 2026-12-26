//! `GET /api/events`: the WebSocket upgrade, and the listener that sends
//! domain events to it.

use axum::body::Body;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Query, State};
use axum::http::{Request, StatusCode};
use axum::response::Response;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::socket::ServerEvent;
use serde::Deserialize;

use super::session::OwnerAuth;
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::events::DataChanged;
use crate::socket;

/// The largest request a client may send, as on the TypeScript server.
const MAX_REQUEST_BYTES: usize = 1024 * 1024;

#[derive(Deserialize)]
pub struct Opening {
    /// Names one running client, so its new connection replaces one the
    /// server hasn't noticed is dead.
    client: Option<String>,
}

pub async fn connect(
    State(app): State<App>,
    Query(opening): Query<Opening>,
    upgrade: WebSocketUpgrade,
    request: Request<Body>,
) -> AppResult<Response> {
    if app.lifecycle.stopping() || !app.sockets.accepting() {
        return Err(AppError::http(
            StatusCode::SERVICE_UNAVAILABLE,
            "Patterm can't take another connection now",
        ));
    }
    let Some(auth) = request.extensions().get::<OwnerAuth>().cloned() else {
        return Err(AppError::http(
            StatusCode::UNAUTHORIZED,
            "Sign in to Patterm",
        ));
    };
    let upgrade_app = app.clone();
    Ok(upgrade
        .max_message_size(MAX_REQUEST_BYTES)
        .on_upgrade(move |websocket| {
            let wanted = auth.password_version;
            let access_app = upgrade_app.clone();
            // Admission rechecks the exact generation `require_sign_in`
            // validated, in the socket registry that `close_all` walks, before
            // any request is served.
            let still_valid = move || access_app.access.password_version() == wanted;
            socket::serve(websocket, upgrade_app, opening.client, still_valid)
        }))
}

pub async fn send_data_changes(app: &App, event: &DataChanged) {
    // Workbench changes reach clients as patches.
    let topics: Vec<_> = event
        .topics
        .iter()
        .copied()
        .filter(|topic| *topic != ChangeTopic::Workbench)
        .collect();
    if !topics.is_empty() {
        app.sockets.broadcast(&ServerEvent::DataChanged { topics });
    }
}
