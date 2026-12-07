use axum::extract::{FromRequest, FromRequestParts, Query, Request};
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use serde::de::DeserializeOwned;

use crate::error::AppError;

/// The largest request body the API reads, as the TypeScript server's.
pub(crate) const MAX_BODY_BYTES: usize = 1024 * 1024;

/// A JSON request body read into a `patterm-protocol` type.
///
/// Refuses a body that isn't JSON with a 415, one that's too large with a 413,
/// and one that doesn't fit the type with a 422 naming the problem, rendered
/// as `{ "message": ... }`.
#[derive(Debug)]
pub struct ApiJson<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for ApiJson<T> {
    type Rejection = AppError;

    async fn from_request(request: Request, _state: &S) -> Result<Self, Self::Rejection> {
        let json = request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"));
        if !json {
            return Err(AppError::http(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Expected application/json",
            ));
        }
        let bytes = axum::body::to_bytes(request.into_body(), MAX_BODY_BYTES)
            .await
            .map_err(|_| {
                AppError::http(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large")
            })?;
        serde_json::from_slice(&bytes)
            .map(Self)
            .map_err(|error| AppError::http(StatusCode::UNPROCESSABLE_ENTITY, error.to_string()))
    }
}

/// A query string read into a `patterm-protocol` type, refused with a 422
/// `{ "message": ... }` when it doesn't fit, for the same reason as
/// [`ApiJson`].
#[derive(Debug)]
pub struct ApiQuery<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequestParts<S> for ApiQuery<T> {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Query::try_from_uri(&parts.uri)
            .map(|Query(query)| Self(query))
            .map_err(|rejection| {
                AppError::http(StatusCode::UNPROCESSABLE_ENTITY, rejection.body_text())
            })
    }
}

/// Whether this request was relayed by a paired host's `client.api`. A
/// merged view never merges again on the host that owns the records.
#[derive(Debug)]
pub struct PeerRelayed(pub bool);

impl<S: Send + Sync> FromRequestParts<S> for PeerRelayed {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts
                .extensions
                .get::<crate::relay::serve::Relayed>()
                .is_some(),
        ))
    }
}
