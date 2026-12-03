use axum::extract::{FromRequest, Request};
use axum::http::{StatusCode, header};
use serde::de::DeserializeOwned;

/// The largest request body the API reads, as the TypeScript server's.
const MAX_BODY_BYTES: usize = 1024 * 1024;

/// A JSON request body read into a `patterm-protocol` type.
///
/// Laravel's own `Json` extractor needs Laravel's validation traits, which
/// the protocol crate doesn't depend on. This one refuses a body that isn't
/// JSON with a 415, one that's too large with a 413, and one that doesn't fit
/// the type with a 422 naming the problem, all as Laravel errors, so they
/// render as `{ "message": ... }`.
#[derive(Debug)]
pub struct ApiJson<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for ApiJson<T> {
    type Rejection = laravel::Error;

    async fn from_request(request: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let json = request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"));
        if !json {
            return Err(laravel::abort_with(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Expected application/json",
            ));
        }
        let bytes = axum::body::to_bytes(request.into_body(), MAX_BODY_BYTES)
            .await
            .map_err(|_| {
                laravel::abort_with(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large")
            })?;
        serde_json::from_slice(&bytes).map(Self).map_err(|error| {
            laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, error.to_string())
        })
    }
}
