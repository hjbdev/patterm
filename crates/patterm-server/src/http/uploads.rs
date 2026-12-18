//! `POST /api/upload`: stores a file the user attaches to a prompt.

use axum::Json;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, header};
use patterm_protocol::uploads::{UploadQuery, Uploaded};

use super::{ApiQuery, ApiRouter};
use crate::app::App;
use crate::error::AppResult;
use crate::relay::client::{UploadTarget, upload_stream, upload_target};
use crate::uploads::{MAX_UPLOAD_BYTES, UploadError};

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .post("/api/upload", upload)
        .map_router(|router| router.layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)))
}

async fn upload(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<UploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> AppResult<Json<Uploaded>> {
    let name = query.name.as_deref().unwrap_or("attachment");
    let declared_size = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    if declared_size.is_some_and(|size| size > MAX_UPLOAD_BYTES as u64) {
        return Err(UploadError::TooLarge.into_app_error());
    }
    // A paired host's agent gets its file on its own machine.
    let path = match upload_target(&app, query.process_id.as_deref(), query.host.as_deref()).await?
    {
        UploadTarget::Local => app
            .uploads
            .save_stream(name, declared_size, body)
            .await
            .map_err(UploadError::into_app_error)?
            .to_string_lossy()
            .into_owned(),
        UploadTarget::Peer(peer) => upload_stream(&app, &peer, name, declared_size, body).await?,
    };
    Ok(Json(Uploaded { path }))
}
