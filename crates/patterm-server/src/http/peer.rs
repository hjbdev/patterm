//! What another Patterm host calls: `POST /api/peer/pair` with a pairing
//! code, and `GET /api/peer/link`, the WebSocket a paired host keeps open.
//! Neither is a browser route: the guard admits them only without `Origin`
//! or `Sec-Fetch-Site`, and they answer `{error}`, as the TypeScript server
//! did and as v2 hosts read it.

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};

use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::pairing::{self, actions, hosts};

const MAX_PAIR_BYTES: usize = 16 * 1024;

/// Public peer routes mounted outside browser sign-in: hosts present a code or
/// credential instead.
pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/peer/pair", post(pair))
        .route("/api/peer/link", get(link))
}

fn failure(status: StatusCode, message: &str) -> Response {
    let mut response = (status, Json(json!({ "error": message }))).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The `{error}` a refused pairing shows: an error raised for the user
/// keeps its message; anything else is logged and hidden.
fn refusal(error: AppError) -> Response {
    let status = error.status_code();
    if status.is_client_error() || status == StatusCode::SERVICE_UNAVAILABLE {
        let message = error.client_message();
        failure(status, &message)
    } else {
        tracing::error!(%error, "peer pairing request failed");
        failure(StatusCode::INTERNAL_SERVER_ERROR, "Server Error")
    }
}

async fn pair(
    State(app): State<App>,
    headers: axum::http::HeaderMap,
    body: Body,
) -> Response {
    if app.lifecycle.stopping() {
        return failure(StatusCode::SERVICE_UNAVAILABLE, "Server is stopping");
    }
    if headers
        .get(header::CONTENT_TYPE)
        .is_none_or(|value| value.as_bytes() != b"application/json")
    {
        return failure(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Expected application/json");
    }
    let Ok(bytes) = axum::body::to_bytes(body, MAX_PAIR_BYTES).await else {
        return failure(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large");
    };
    let Ok(body) = serde_json::from_slice::<Value>(&bytes) else {
        return failure(StatusCode::BAD_REQUEST, "Invalid JSON");
    };
    match actions::accept_pairing(&app, body).await {
        Ok(accepted) => Json(accepted).into_response(),
        Err(error) => refusal(error),
    }
}

async fn link(
    State(app): State<App>,
    headers: axum::http::HeaderMap,
    upgrade: WebSocketUpgrade,
) -> AppResult<Response> {
    if app.lifecycle.stopping() {
        return Ok(failure(StatusCode::FORBIDDEN, "Server is stopping"));
    }
    if let Some(blocked) = pairing::pairing_blocked(&app).await? {
        return Ok(failure(StatusCode::FORBIDDEN, &blocked));
    }
    let credential = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|token| !token.is_empty() && !token.contains(char::is_whitespace));
    let grant = match credential {
        Some(credential) => hosts::verify_credential(&app.db, credential).await?,
        None => None,
    };
    let Some(grant) = grant else {
        return Ok(failure(StatusCode::UNAUTHORIZED, "Unauthorized"));
    };
    let link_app = app.clone();
    Ok(upgrade
        .max_message_size(crate::pairing::MAX_FRAME_BYTES)
        .max_frame_size(crate::pairing::MAX_FRAME_BYTES)
        .on_upgrade(move |socket| {
            let peers = link_app.peers.clone();
            async move { peers.accept(&link_app, socket, grant).await }
        }))
}
