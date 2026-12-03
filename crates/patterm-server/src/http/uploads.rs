//! `POST /api/upload`: stores a file the user attaches to a prompt.

use axum::body::Body;
use axum::http::StatusCode;
use laravel::container::Inject;
use laravel::http::Json;
use laravel::http::middleware::LimitBody;
use laravel::routing::Router;
use patterm_protocol::uploads::{UploadQuery, Uploaded};

use super::ApiQuery;
use crate::uploads::{MAX_UPLOAD_BYTES, UploadError, Uploads};

pub fn routes(route: &mut Router) {
    route
        .post("/upload", upload)
        .middleware(LimitBody::bytes(MAX_UPLOAD_BYTES));
}

async fn upload(
    uploads: Inject<Uploads>,
    ApiQuery(query): ApiQuery<UploadQuery>,
    body: Body,
) -> laravel::Result<Json<Uploaded>> {
    if query
        .process_id
        .as_deref()
        .is_some_and(|id| id.contains(':'))
    {
        return Err(laravel::abort_with(
            StatusCode::CONFLICT,
            "Uploading to a paired host's agent is unavailable",
        ));
    }
    let bytes = axum::body::to_bytes(body, MAX_UPLOAD_BYTES)
        .await
        .map_err(|_| {
            laravel::abort_with(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large")
        })?;
    let name = query.name.as_deref().unwrap_or("attachment");
    let path = uploads
        .save(name, &bytes)
        .await
        .map_err(|error| match error {
            UploadError::Io(error) => laravel::Error::from(error),
            refused => laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, refused.to_string()),
        })?;
    Ok(Json(Uploaded {
        path: path.to_string_lossy().into_owned(),
    }))
}
