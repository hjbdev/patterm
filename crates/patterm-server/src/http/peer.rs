//! What another Patterm host calls: `POST /api/peer/pair` with a pairing
//! code, and `GET /api/peer/link`, the WebSocket a paired host keeps open.
//! Neither is a browser route: the guard admits them only without `Origin`
//! or `Sec-Fetch-Site`, and they answer `{error}`, as the TypeScript server
//! did and as v2 hosts read it.

use axum::body::Body;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::IntoResponse as _;
use laravel::container::Inject;
use laravel::context::Context;
use laravel::http::Response;
use laravel::routing::Router;
use serde_json::{Value, json};

use crate::lifecycle::Lifecycle;
use crate::pairing::{self, Peers, actions, hosts};

const MAX_PAIR_BYTES: usize = 16 * 1024;

/// Mounted under `/api`, outside sign-in: hosts present a code or a
/// credential instead.
pub fn routes(route: &mut Router) {
    route.post("/peer/pair", pair);
    route.get("/peer/link", link);
}

fn failure(status: StatusCode, message: &str) -> Response {
    let mut response =
        Response::new(laravel::http::Json(json!({ "error": message }))).with_status(status);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The `{error}` a refused pairing shows: an error raised for the user
/// keeps its message; anything else is reported and hidden.
fn refusal(error: laravel::Error) -> Response {
    let status = error.status();
    if status.is_client_error() || status == StatusCode::SERVICE_UNAVAILABLE {
        let message = error.to_string();
        failure(status, &message)
    } else {
        laravel::report(error);
        failure(StatusCode::INTERNAL_SERVER_ERROR, "Server Error")
    }
}

async fn pair(
    peers: Inject<Peers>,
    lifecycle: Inject<Lifecycle>,
    headers: axum::http::HeaderMap,
    body: Body,
) -> laravel::Result<Response> {
    if lifecycle.stopping() {
        return Ok(failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "Server is stopping",
        ));
    }
    if headers
        .get(header::CONTENT_TYPE)
        .is_none_or(|value| value.as_bytes() != b"application/json")
    {
        return Ok(failure(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Expected application/json",
        ));
    }
    let Ok(bytes) = axum::body::to_bytes(body, MAX_PAIR_BYTES).await else {
        return Ok(failure(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body is too large",
        ));
    };
    let Ok(body) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(failure(StatusCode::BAD_REQUEST, "Invalid JSON"));
    };
    match actions::accept_pairing(&peers, body).await {
        Ok(accepted) => Ok(Response::new(laravel::http::Json(accepted))),
        Err(error) => Ok(refusal(error)),
    }
}

async fn link(
    peers: Inject<Peers>,
    lifecycle: Inject<Lifecycle>,
    headers: axum::http::HeaderMap,
    upgrade: WebSocketUpgrade,
) -> laravel::Result<axum::response::Response> {
    if lifecycle.stopping() {
        return Ok(failure(StatusCode::FORBIDDEN, "Server is stopping").into_response());
    }
    if let Some(blocked) = pairing::pairing_blocked().await? {
        return Ok(failure(StatusCode::FORBIDDEN, &blocked).into_response());
    }
    let credential = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|token| !token.is_empty() && !token.contains(char::is_whitespace));
    let grant = match credential {
        Some(credential) => hosts::verify_credential(credential).await?,
        None => None,
    };
    let Some(grant) = grant else {
        return Ok(failure(StatusCode::UNAUTHORIZED, "Unauthorized").into_response());
    };
    let context =
        Context::current().ok_or_else(|| laravel::abort(StatusCode::INTERNAL_SERVER_ERROR))?;
    let peers = Peers::clone(&peers);
    let response = upgrade
        .max_message_size(crate::pairing::MAX_FRAME_BYTES)
        .max_frame_size(crate::pairing::MAX_FRAME_BYTES)
        .on_upgrade(move |socket| {
            let scoped = context.clone();
            scoped.scope(async move { peers.accept(socket, grant).await })
        });
    Ok(response)
}
