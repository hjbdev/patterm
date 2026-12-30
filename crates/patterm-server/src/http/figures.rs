//! Figures for the client: the figures switch
//! (`GET`/`PUT /api/settings/figures`), and native figures and their
//! templates.
//!
//! The HTML pages before them stay readable for paired hosts on older
//! versions: every template version (`GET /api/settings/figure-templates`),
//! stored pages (`GET /api/figures/{sha256}`) and template pages
//! (`GET /api/figure-templates/page?name=&version=`). Their images are
//! transcript images (`GET /api/transcript-images/{sha256}`).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use patterm_protocol::figures::{
    FigureSettings, McpAppResourceReadRequest, McpAppResourceReadResponse, McpAppToolCallRequest,
    McpAppToolCallResponse, NativeTemplateExample, NativeTemplatePage, StoredFigure,
    StoredMcpAppFigure, StoredNativeFigure, TemplateHistory, TemplatePage, TemplatePageQuery,
};

use super::{ApiJson, ApiQuery, ApiRouter};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::figures::{self, TEMPLATE_NAME, mcp_apps, native, native_templates, templates};

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .get("/api/settings/figures", settings)
        .put("/api/settings/figures", update_settings)
        .get("/api/settings/figure-templates", history)
        .get("/api/figures/{sha256}", stored)
        .get("/api/figure-templates/page", template_page)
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
