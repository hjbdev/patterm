//! HTML figures for the client: the figures switch
//! (`GET`/`PUT /api/settings/figures`), every saved template version
//! (`GET /api/settings/figure-templates`), stored pages
//! (`GET /api/figures/{sha256}`), template pages
//! (`GET /api/figure-templates/page?name=&version=`), figure images
//! (`GET /api/figure-images/{sha256}`) and figure videos
//! (`GET /api/figure-video/{sha256}`).

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use futures_util::StreamExt as _;
use laravel::container::Inject;
use laravel::http::{Json, Response};
use laravel::routing::{Params, Router};
use patterm_protocol::figures::{
    FigureSettings, StoredFigure, TemplateHistory, TemplatePage, TemplatePageQuery,
};
use tokio::io::AsyncReadExt as _;

use super::{ApiJson, ApiQuery};
use crate::figures::{self, Figures, TEMPLATE_NAME, templates};

pub fn routes(route: &mut Router) {
    route.get("/settings/figures", settings);
    route.put("/settings/figures", update_settings);
    route.get("/settings/figure-templates", history);
    route.get("/figures/{sha256}", stored);
    route.get("/figure-templates/page", template_page);
    route.get("/figure-images/{sha256}", image);
    route.get("/figure-video/{sha256}", video);
}

async fn settings() -> laravel::Result<Json<FigureSettings>> {
    Ok(Json(FigureSettings {
        enabled: figures::enabled().await?,
    }))
}

async fn update_settings(
    ApiJson(input): ApiJson<FigureSettings>,
) -> laravel::Result<Json<FigureSettings>> {
    Ok(Json(FigureSettings {
        enabled: figures::set_enabled(input.enabled).await?,
    }))
}

async fn history() -> laravel::Result<Json<TemplateHistory>> {
    Ok(Json(TemplateHistory {
        versions: templates::history().await?,
    }))
}

async fn stored(Params(sha256): Params<String>) -> laravel::Result<Json<StoredFigure>> {
    figures::stored(&sha256).await?.map(Json).ok_or_else(|| {
        laravel::abort_with(StatusCode::NOT_FOUND, "This page is not saved on this host")
    })
}

async fn template_page(
    ApiQuery(query): ApiQuery<TemplatePageQuery>,
) -> laravel::Result<Json<TemplatePage>> {
    if !TEMPLATE_NAME.is_match(&query.name) || query.version < 1 {
        return Err(laravel::abort_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Name a saved template and a version from 1",
        ));
    }
    templates::page(&query.name, query.version)
        .await?
        .map(Json)
        .ok_or_else(|| {
            laravel::abort_with(
                StatusCode::NOT_FOUND,
                format!(
                    "Template {} version {} is not saved on this host",
                    query.name, query.version
                ),
            )
        })
}

/// A figure's local image, as bytes the client puts inside the page: the
/// frame can't read anything from Patterm. TS served these through the
/// hidden `integrated_image` tool, which waits for M4's transcript images.
async fn image(
    figures: Inject<Figures>,
    Params(sha256): Params<String>,
) -> laravel::Result<Response> {
    let (bytes, mime) = figures.images.read(&sha256).await.ok_or_else(|| {
        laravel::abort_with(StatusCode::NOT_FOUND, "This image is no longer stored")
    })?;
    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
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

const CHUNK: usize = 256 * 1024;

/// A figure's local video, as bytes for the client to hand to the figure's
/// frame. The frame itself never asks: its opaque origin carries no
/// sign-in. A client that stops reading, or leaves, ends the copy.
async fn video(
    figures: Inject<Figures>,
    Params(sha256): Params<String>,
) -> laravel::Result<Response> {
    let (file, mime, size) = figures.videos.locate(&sha256).await.ok_or_else(|| {
        laravel::abort_with(StatusCode::NOT_FOUND, "This video is no longer stored")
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
