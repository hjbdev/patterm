//! Figures for the client: the figures switch
//! (`GET`/`PUT /api/settings/figures`), HTML figures (`html_render`) and saved
//! HTML templates (`GET /api/settings/figure-templates`,
//! `GET /api/figures/{sha256}`, `GET /api/figures/{sha256}/document`,
//! `GET /api/figure-templates/page`, `GET /api/figure-templates/example`,
//! `GET /api/figure-video/{sha256}`), and MCP Apps (`/api/mcp-apps/{sha256}*`).
//!
//! Read-only native PsychoScript figure routes stay available so paired hosts
//! on older versions (such as 0.10.0-beta.2) can still read stored native
//! figures and templates.

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use base64::Engine as _;
use futures_util::StreamExt as _;
use patterm_protocol::figures::{
    FigureSettings, McpAppResourceReadRequest, McpAppResourceReadResponse, McpAppToolCallRequest,
    McpAppToolCallResponse, RenderedHtmlFigure, StoredFigure, StoredMcpAppFigure, TemplateExample,
    TemplateHistory, TemplatePage, TemplatePageQuery, TemplatePublisher, TemplateVersion,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt as _;

use super::{ApiJson, ApiQuery, ApiRouter};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::figures::{self, TEMPLATE_NAME, mcp_apps, templates};
use crate::relay::client::{UploadPeer, UploadTarget, upload_target};
use crate::relay::serve::MAX_VIDEO_RELAY_CHUNK_BYTES;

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
        .get("/api/settings/native-figure-templates", native_history)
        .get("/api/native-figures/{sha256}", native_stored)
        .get("/api/native-figure-templates/page", native_template_page)
        .get(
            "/api/native-figure-templates/example",
            native_template_example,
        )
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
const VIDEO_RELAY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Deserialize, Default)]
struct VideoQuery {
    #[serde(default)]
    host: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelayedVideoChunk {
    mime: String,
    total_bytes: u64,
    offset: u64,
    eof: bool,
    data: String,
}

fn allowed_video_mime(mime: &str) -> Option<&'static str> {
    match mime {
        "video/mp4" => Some("video/mp4"),
        "video/webm" => Some("video/webm"),
        _ => None,
    }
}

async fn fetch_relayed_video_chunk(
    app: &App,
    peer: &UploadPeer,
    sha256: &str,
    offset: u64,
) -> AppResult<(RelayedVideoChunk, Vec<u8>)> {
    let reply = app
        .peers
        .request_via(
            &peer.host_id,
            peer.generation,
            "client.figure_video.chunk",
            Some(json!({
                "sha256": sha256,
                "offset": offset,
                "max_bytes": MAX_VIDEO_RELAY_CHUNK_BYTES,
            })),
            VIDEO_RELAY_TIMEOUT,
        )
        .await
        .map_err(|error| error.for_owner(&peer.name))?;
    let chunk: RelayedVideoChunk = serde_json::from_value(reply)
        .map_err(|_| AppError::http(StatusCode::BAD_GATEWAY, "Malformed relayed video chunk"))?;
    if chunk.offset != offset || chunk.total_bytes > crate::figures::videos::MAX_VIDEO_BYTES {
        return Err(AppError::http(
            StatusCode::BAD_GATEWAY,
            "Invalid relayed video metadata",
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(chunk.data.as_bytes())
        .map_err(|_| AppError::http(StatusCode::BAD_GATEWAY, "Invalid relayed video bytes"))?;
    if bytes.len() > MAX_VIDEO_RELAY_CHUNK_BYTES {
        return Err(AppError::http(
            StatusCode::BAD_GATEWAY,
            "Relayed video chunk exceeded limit",
        ));
    }
    Ok((chunk, bytes))
}

fn video_response(body: Body, mime: &'static str, size: u64) -> Response {
    let mut response = Response::new(body);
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
    response
}

/// A figure's local video, as bytes for the client to hand to the figure's
/// frame. The frame itself never asks: its opaque origin carries no sign-in.
/// Paired-host videos stream in bounded chunks via `client.figure_video.chunk`.
async fn video(
    State(app): State<App>,
    Path(sha256): Path<String>,
    ApiQuery(query): ApiQuery<VideoQuery>,
) -> AppResult<Response> {
    if !figures::is_sha256(&sha256) {
        return Err(AppError::http(
            StatusCode::NOT_FOUND,
            "This video is no longer stored",
        ));
    }
    if let UploadTarget::Peer(peer) = upload_target(&app, None, query.host.as_deref()).await? {
        // Only the initial chunk runs while the HTTP handler holds an API
        // in-flight slot; subsequent chunks stream after the handler returns
        // and must never lend a slot that has already been released.
        let (first, first_bytes) = {
            let _lent = app.in_flight.lend_place();
            fetch_relayed_video_chunk(&app, &peer, &sha256, 0).await
        }?;
        let mime = allowed_video_mime(&first.mime)
            .ok_or_else(|| AppError::http(StatusCode::BAD_GATEWAY, "Unsupported video type"))?;
        let total = first.total_bytes;
        let next_offset = first_bytes.len() as u64;
        let done = first.eof || next_offset >= total;
        let initial = Some(first_bytes);
        let stream = futures_util::stream::unfold(
            (app.clone(), peer, sha256, initial, next_offset, total, done),
            async move |(app, peer, sha256, mut pending, offset, total, done)| {
                if let Some(bytes) = pending.take() {
                    if !bytes.is_empty() {
                        return Some((
                            Ok::<_, std::io::Error>(bytes),
                            (app, peer, sha256, None, offset, total, done),
                        ));
                    }
                    if done {
                        return None;
                    }
                }
                if done || offset >= total {
                    return None;
                }
                match fetch_relayed_video_chunk(&app, &peer, &sha256, offset).await {
                    Ok((chunk, bytes)) => {
                        if chunk.total_bytes != total || bytes.is_empty() {
                            if offset >= total {
                                return None;
                            }
                            return Some((
                                Err(std::io::Error::other("Relayed video stream ended early")),
                                (app, peer, sha256, None, total, total, true),
                            ));
                        }
                        let next = offset + bytes.len() as u64;
                        let finished = chunk.eof || next >= total;
                        Some((Ok(bytes), (app, peer, sha256, None, next, total, finished)))
                    }
                    Err(error) => Some((
                        Err(std::io::Error::other(error.to_string())),
                        (app, peer, sha256, None, total, total, true),
                    )),
                }
            },
        )
        .fuse();
        return Ok(video_response(Body::from_stream(stream), mime, total));
    }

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
    Ok(video_response(Body::from_stream(chunks), mime, size))
}

#[derive(sqlx::FromRow)]
struct NativeTemplateRow {
    name: String,
    version: i64,
    description: String,
    script: String,
    example_json: String,
    sha256: String,
    published_by_role: String,
    published_by_name: Option<String>,
    published_at: String,
}

impl NativeTemplateRow {
    fn version(&self) -> TemplateVersion {
        TemplateVersion {
            name: self.name.clone(),
            version: u32::try_from(self.version).unwrap_or_default(),
            description: self.description.clone(),
            sha256: self.sha256.clone(),
            published_by: TemplatePublisher {
                role: self.published_by_role.clone(),
                name: self.published_by_name.clone(),
            },
            published_at: self.published_at.clone(),
        }
    }
}

async fn native_history(State(app): State<App>) -> AppResult<Json<TemplateHistory>> {
    let rows = sqlx::query_as::<_, NativeTemplateRow>(
        "select name, version, description, script, example_json, sha256, published_by_role, published_by_name, published_at \
         from native_figure_templates order by name, version desc",
    )
    .fetch_all(app.db.read())
    .await?;
    Ok(Json(TemplateHistory {
        versions: rows.iter().map(NativeTemplateRow::version).collect(),
    }))
}

#[derive(Serialize)]
struct NativeTemplatePage {
    script: String,
    sha256: String,
}

#[derive(Serialize)]
struct NativeTemplateExample {
    name: String,
    version: u32,
    script: String,
    sha256: String,
    data: Value,
}

async fn native_stored(
    State(app): State<App>,
    Path(sha256): Path<String>,
) -> AppResult<Json<Value>> {
    if !figures::is_sha256(&sha256) {
        return Err(AppError::http(
            StatusCode::NOT_FOUND,
            "This native figure is not saved on this host",
        ));
    }
    let payload: Option<String> =
        sqlx::query_scalar("select payload_json from native_figures where sha256 = ?")
            .bind(&sha256)
            .fetch_optional(app.db.read())
            .await?;
    payload
        .and_then(|json| serde_json::from_str::<Value>(&json).ok())
        .map(Json)
        .ok_or_else(|| {
            AppError::http(
                StatusCode::NOT_FOUND,
                "This native figure is not saved on this host",
            )
        })
}

async fn native_template_row(
    app: &App,
    name: &str,
    version: u32,
) -> AppResult<Option<NativeTemplateRow>> {
    Ok(sqlx::query_as::<_, NativeTemplateRow>(
        "select name, version, description, script, example_json, sha256, published_by_role, published_by_name, published_at \
         from native_figure_templates where name = ? and version = ?",
    )
    .bind(name)
    .bind(i64::from(version))
    .fetch_optional(app.db.read())
    .await?)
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
    native_template_row(&app, &query.name, query.version)
        .await?
        .map(|row| {
            Json(NativeTemplatePage {
                script: row.script,
                sha256: row.sha256,
            })
        })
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
    let Some(row) = native_template_row(&app, &query.name, query.version).await? else {
        return Err(AppError::http(
            StatusCode::NOT_FOUND,
            format!(
                "Native template {} version {} is not saved on this host",
                query.name, query.version
            ),
        ));
    };
    Ok(Json(NativeTemplateExample {
        name: row.name,
        version: u32::try_from(row.version).unwrap_or_default(),
        script: row.script,
        sha256: row.sha256,
        data: serde_json::from_str(&row.example_json)?,
    }))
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
