//! HTML figures for the client: the figures switch
//! (`GET`/`PUT /api/settings/figures`), every saved template version
//! (`GET /api/settings/figure-templates`), stored pages
//! (`GET /api/figures/{sha256}`), template pages
//! (`GET /api/figure-templates/page?name=&version=`) and figure videos
//! (`GET /api/figure-video/{sha256}`). Figure images are transcript images
//! (`GET /api/transcript-images/{sha256}`).

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use futures_util::StreamExt as _;
use patterm_protocol::figures::{
    FigureSettings, NativeTemplateExample, NativeTemplatePage, StoredFigure, StoredNativeFigure,
    TemplateHistory, TemplatePage, TemplatePageQuery,
};
use tokio::io::AsyncReadExt as _;

use super::{ApiJson, ApiQuery, ApiRouter};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::figures::{self, TEMPLATE_NAME, native, native_templates, templates};

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .get("/api/settings/figures", settings)
        .put("/api/settings/figures", update_settings)
        .get("/api/settings/figure-templates", history)
        .get("/api/figures/{sha256}", stored)
        .get("/api/figure-templates/page", template_page)
        .get("/api/figure-video/{sha256}", video)
        .get("/api/settings/native-figure-templates", native_history)
        .get("/api/native-figures/{sha256}", native_stored)
        .get("/api/native-figure-templates/page", native_template_page)
        .get(
            "/api/native-figure-templates/example",
            native_template_example,
        )
}

async fn settings(State(app): State<App>) -> AppResult<Json<FigureSettings>> {
    Ok(Json(FigureSettings {
        enabled: figures::enabled(&app.db).await?,
    }))
}

async fn update_settings(
    State(app): State<App>,
    ApiJson(input): ApiJson<FigureSettings>,
) -> AppResult<Json<FigureSettings>> {
    Ok(Json(FigureSettings {
        enabled: figures::set_enabled(&app, input.enabled).await?,
    }))
}

async fn history(State(app): State<App>) -> AppResult<Json<TemplateHistory>> {
    Ok(Json(TemplateHistory {
        versions: templates::history(&app.db).await?,
    }))
}

async fn stored(
    State(app): State<App>,
    Path(sha256): Path<String>,
) -> AppResult<Json<StoredFigure>> {
    figures::stored(&app.db, &sha256)
        .await?
        .map(Json)
        .ok_or_else(|| AppError::http(StatusCode::NOT_FOUND, "This page is not saved on this host"))
}

async fn template_page(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<TemplatePageQuery>,
) -> AppResult<Json<TemplatePage>> {
    if !TEMPLATE_NAME.is_match(&query.name) || query.version < 1 {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Name a saved template and a version from 1",
        ));
    }
    templates::page(&app.db, &query.name, query.version)
        .await?
        .map(Json)
        .ok_or_else(|| {
            AppError::http(
                StatusCode::NOT_FOUND,
                format!(
                    "Template {} version {} is not saved on this host",
                    query.name, query.version
                ),
            )
        })
}

async fn native_history(State(app): State<App>) -> AppResult<Json<TemplateHistory>> {
    Ok(Json(TemplateHistory {
        versions: native_templates::history(&app.db).await?,
    }))
}

async fn native_stored(
    State(app): State<App>,
    Path(sha256): Path<String>,
) -> AppResult<Json<StoredNativeFigure>> {
    native::stored(&app.db, &sha256)
        .await?
        .map(Json)
        .ok_or_else(|| {
            AppError::http(
                StatusCode::NOT_FOUND,
                "This native figure is not saved on this host",
            )
        })
}

async fn native_template_page(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<TemplatePageQuery>,
) -> AppResult<Json<NativeTemplatePage>> {
    if !TEMPLATE_NAME.is_match(&query.name) || query.version < 1 {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Name a saved native template and a version from 1",
        ));
    }
    native_templates::page(&app.db, &query)
        .await?
        .map(Json)
        .ok_or_else(|| {
            AppError::http(
                StatusCode::NOT_FOUND,
                format!(
                    "Native template {} version {} is not saved on this host",
                    query.name, query.version
                ),
            )
        })
}

async fn native_template_example(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<TemplatePageQuery>,
) -> AppResult<Json<NativeTemplateExample>> {
    if !TEMPLATE_NAME.is_match(&query.name) || query.version < 1 {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Name a saved native template and a version from 1",
        ));
    }
    native_templates::example(&app.db, &query.name, query.version)
        .await?
        .map(Json)
        .ok_or_else(|| {
            AppError::http(
                StatusCode::NOT_FOUND,
                format!(
                    "Native template {} version {} is not saved on this host",
                    query.name, query.version
                ),
            )
        })
}

const CHUNK: usize = 256 * 1024;

/// A figure's local video, as bytes for the client to hand to the figure's
/// frame. The frame itself never asks: its opaque origin carries no
/// sign-in. A client that stops reading, or leaves, ends the copy.
async fn video(State(app): State<App>, Path(sha256): Path<String>) -> AppResult<Response> {
    let (file, mime, size) =
        app.figures.videos.locate(&sha256).await.ok_or_else(|| {
            AppError::http(StatusCode::NOT_FOUND, "This video is no longer stored")
        })?;
    // A read error ends the copy, and the stream stays ended however often
    // the server polls it after that.
    let chunks = futures_util::stream::unfold(Some(file), async |file| {
        let mut file = file?;
        let mut buffer = vec![0; CHUNK];
        match file.read(&mut buffer).await {
            Ok(0) => None,
            Ok(read) => {
                buffer.truncate(read);
                Some((Ok::<_, std::io::Error>(buffer), Some(file)))
            }
            Err(error) => Some((Err(error), None)),
        }
    })
    .fuse();
    let mut response = Response::new(Body::from_stream(chunks));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    Ok(response)
}
