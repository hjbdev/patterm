//! Figures for the client: the figures switch
//! (`GET`/`PUT /api/settings/figures`), HTML figures (`html_render`) and saved
//! HTML templates (`GET /api/settings/figure-templates`,
//! `GET /api/figures/{sha256}`, `GET /api/figures/{sha256}/document`,
//! `GET /api/figure-templates/page`, `GET /api/figure-templates/example`,
//! `GET /api/figure-video/{sha256}`), and MCP Apps (`/api/mcp-apps/{sha256}*`).

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use futures_util::StreamExt as _;
use patterm_protocol::figures::{
    FigureSettings, McpAppResourceReadRequest, McpAppResourceReadResponse, McpAppToolCallRequest,
    McpAppToolCallResponse, RenderedHtmlFigure, StoredFigure, StoredMcpAppFigure, TemplateExample,
    TemplateHistory, TemplatePage, TemplatePageQuery,
};
use tokio::io::AsyncReadExt as _;

use super::{ApiJson, ApiQuery, ApiRouter};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::figures::{self, TEMPLATE_NAME, mcp_apps, templates};

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .get("/api/settings/figures", settings)
        .put("/api/settings/figures", update_settings)
        .get("/api/settings/figure-templates", history)
        .get("/api/figures/{sha256}", stored)
        .get("/api/figures/{sha256}/document", rendered_document)
        .get("/api/figure-templates/page", template_page)
        .get("/api/figure-templates/example", template_example)
        .get("/api/figure-video/{sha256}", video)
        .get("/api/mcp-apps/{sha256}", mcp_app_stored)
        .post("/api/mcp-apps/{sha256}/tools/call", mcp_app_tool_call)
        .post(
            "/api/mcp-apps/{sha256}/resources/read",
            mcp_app_resource_read,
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

async fn rendered_document(
    State(app): State<App>,
    Path(sha256): Path<String>,
) -> AppResult<Json<RenderedHtmlFigure>> {
    figures::rendered_document(&app, &sha256)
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

async fn template_example(
    State(app): State<App>,
    ApiQuery(query): ApiQuery<TemplatePageQuery>,
) -> AppResult<Json<TemplateExample>> {
    if !TEMPLATE_NAME.is_match(&query.name) || query.version < 1 {
        return Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Name a saved template and a version from 1",
        ));
    }
    templates::example(&app, &query.name, query.version)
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

const CHUNK: usize = 256 * 1024;

/// A figure's local video, as bytes for the client to hand to the figure's
/// frame. The frame itself never asks: its opaque origin carries no sign-in.
async fn video(State(app): State<App>, Path(sha256): Path<String>) -> AppResult<Response> {
    let (file, mime, size) =
        app.figures.videos.locate(&sha256).await.ok_or_else(|| {
            AppError::http(StatusCode::NOT_FOUND, "This video is no longer stored")
        })?;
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

async fn mcp_app_stored(
    State(app): State<App>,
    Path(sha256): Path<String>,
) -> AppResult<Json<StoredMcpAppFigure>> {
    mcp_apps::stored(&app.db, &sha256)
        .await?
        .map(Json)
        .ok_or_else(|| {
            AppError::http(
                StatusCode::NOT_FOUND,
                "This MCP App is not saved on this host",
            )
        })
}

async fn mcp_app_tool_call(
    State(app): State<App>,
    Path(sha256): Path<String>,
    ApiJson(input): ApiJson<McpAppToolCallRequest>,
) -> AppResult<Json<McpAppToolCallResponse>> {
    Ok(Json(mcp_apps::call_app_tool(&app, &sha256, input).await?))
}

async fn mcp_app_resource_read(
    State(app): State<App>,
    Path(sha256): Path<String>,
    ApiJson(input): ApiJson<McpAppResourceReadRequest>,
) -> AppResult<Json<McpAppResourceReadResponse>> {
    Ok(Json(
        mcp_apps::read_app_resource(&app, &sha256, input).await?,
    ))
}
