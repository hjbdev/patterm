//! `GET /api/events`: the WebSocket upgrade, and the listener that sends
//! domain events to it.

use axum::extract::ws::WebSocketUpgrade;
use axum::http::StatusCode;
use laravel::container::Inject;
use laravel::context::Context;
use laravel::event::Event;
use laravel::http::Request;
use patterm_protocol::socket::ServerEvent;

use patterm_protocol::changes::ChangeTopic;

use super::session::OwnerAuth;
use crate::access::ServerAccess;
use crate::events::DataChanged;
use crate::socket::{self, Sockets};

/// The largest request a client may send, as on the TypeScript server.
const MAX_REQUEST_BYTES: usize = 1024 * 1024;

pub async fn connect(
    access: Inject<ServerAccess>,
    sockets: Inject<Sockets>,
    upgrade: WebSocketUpgrade,
    request: Request,
) -> laravel::Result<axum::response::Response> {
    if !sockets.accepting() {
        return Err(laravel::abort_with(
            StatusCode::SERVICE_UNAVAILABLE,
            "Patterm can't take another connection now",
        ));
    }
    let Some(auth) = request.extension::<OwnerAuth>().cloned() else {
        return Err(laravel::abort_with(
            StatusCode::UNAUTHORIZED,
            "Sign in to Patterm",
        ));
    };
    let context =
        Context::current().ok_or_else(|| laravel::abort(StatusCode::INTERNAL_SERVER_ERROR))?;
    let sockets = Sockets::clone(&sockets);
    let access = Inject::clone(&access);
    Ok(upgrade
        .max_message_size(MAX_REQUEST_BYTES)
        .on_upgrade(move |websocket| {
            let wanted = auth.password_version;
            // Admission rechecks the exact generation `require_sign_in`
            // validated, in the socket registry that `close_all` walks, before
            // any request is served.
            let still_valid = move || access.password_version() == wanted;
            context
                .clone()
                .scope(socket::serve(websocket, sockets, context, still_valid))
        }))
}

pub async fn send_data_changes(event: Event<DataChanged>, sockets: Inject<Sockets>) {
    // Workbench changes reach clients as patches.
    let topics: Vec<_> = event
        .topics
        .iter()
        .copied()
        .filter(|topic| *topic != ChangeTopic::Workbench)
        .collect();
    if !topics.is_empty() {
        sockets.broadcast(&ServerEvent::DataChanged { topics });
    }
}
