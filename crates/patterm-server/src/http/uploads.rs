//! `POST /api/upload`: stores a file the user attaches to a prompt.

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use patterm_protocol::uploads::{UploadQuery, Uploaded};

use super::ApiQuery;
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::uploads::{MAX_UPLOAD_BYTES, UploadError};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/upload", post(upload))
        .layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES))
}

async fn upload(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<UploadQuery>,
    body: Body,
) -> AppResult<Json<Uploaded>> {
    // Over 10 MiB is refused here, before anything goes to a paired host.
    let bytes = axum::body::to_bytes(body, MAX_UPLOAD_BYTES)
        .await
        .map_err(|_| AppError::http(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large"))?;
    let name = query.name.as_deref().unwrap_or("attachment");
    // A paired host's agent gets its file on its own machine.
    if let Some(process_id) = query.process_id.as_deref()
        && let Some(path) = crate::relay::client::upload(&app, process_id, name, &bytes).await?
    {
        return Ok(Json(Uploaded { path }));
    }
    let path = app
        .uploads
        .save(name, &bytes)
        .await
        .map_err(|error| match error {
            UploadError::Io(error) => AppError::internal(error),
            UploadError::TooLarge => {
                AppError::http(StatusCode::PAYLOAD_TOO_LARGE, error.to_string())
            }
            UploadError::Full => {
                AppError::http(StatusCode::UNPROCESSABLE_ENTITY, error.to_string())
            }
        })?;
    Ok(Json(Uploaded {
        path: path.to_string_lossy().into_owned(),
    }))
}
