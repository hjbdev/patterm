//! `POST /api/upload`: stores a file the user attaches to a prompt.

use axum::Json;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use patterm_protocol::uploads::{UploadQuery, Uploaded};

use super::{ApiQuery, ApiRouter};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::uploads::{MAX_VIDEO_BYTES, UploadError};

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .post("/api/upload", upload)
        .map_router(|router| router.layer(DefaultBodyLimit::max(MAX_VIDEO_BYTES)))
}

async fn upload(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<UploadQuery>,
    body: Body,
) -> AppResult<Json<Uploaded>> {
    // Over the video limit is refused here, before anything goes to a
    // paired host; the store applies the 10 MiB limit to anything else.
    let bytes = axum::body::to_bytes(body, MAX_VIDEO_BYTES)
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
