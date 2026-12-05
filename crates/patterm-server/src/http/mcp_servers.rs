//! Settings → MCP servers: `GET` and `POST /api/mcp-servers`,
//! `DELETE /api/mcp-servers/{id}`, `POST /api/mcp-servers/import`, and per
//! server `POST .../test`, `POST` and `DELETE .../sign-in`, `POST
//! .../sign-out`, `GET` and `PUT .../tools`; `POST
//! /api/mcp-sign-in/{complete,paste}`. Outside `/api`, a sign-in's browser
//! redirect lands on `GET /oauth/mcp/callback`.

use axum::extract::{Path, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use axum::routing::{self, get, post};
use axum::{Json, Router};
use patterm_protocol::mcp_servers::{
    McpCallbackPaste, McpCallbackUrl, McpImportResult, McpServerDeleted, McpServerList,
    McpServerView, McpSignInStart, McpSignedIn, McpTestResult, McpToolPermissions, SaveMcpServer,
    SetMcpToolPermission, StartMcpSignIn,
};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{ApiJson, ApiQuery};
use crate::app::App;
use crate::error::AppResult;
use crate::mcp::external::settings;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/mcp-servers", get(list).post(save))
        .route("/api/mcp-servers/import", post(import_all))
        .route("/api/mcp-servers/{server}", routing::delete(delete))
        .route("/api/mcp-servers/{server}/test", post(test))
        .route(
            "/api/mcp-servers/{server}/sign-in",
            post(start_sign_in).delete(cancel_sign_in),
        )
        .route("/api/mcp-servers/{server}/sign-out", post(sign_out))
        .route(
            "/api/mcp-servers/{server}/tools",
            get(tool_permissions).put(set_tool_permission),
        )
        .route("/api/mcp-sign-in/complete", post(complete_sign_in))
        .route("/api/mcp-sign-in/paste", post(paste_callback))
}

async fn list(State(app): State<App>) -> AppResult<Json<McpServerList>> {
    Ok(Json(settings::list(&app).await?))
}

/// Adds a server, or edits the one its `id` names.
async fn save(
    State(app): State<App>,
    ApiJson(input): ApiJson<SaveMcpServer>,
) -> AppResult<Json<McpServerView>> {
    Ok(Json(settings::save(&app, input).await?))
}

async fn delete(
    State(app): State<App>,
    Path(id): Path<String>,
) -> AppResult<Json<McpServerDeleted>> {
    Ok(Json(settings::delete(&app, &id).await?))
}

async fn import_all(State(app): State<App>) -> AppResult<Json<McpImportResult>> {
    Ok(Json(settings::import_all(&app).await?))
}

async fn test(State(app): State<App>, Path(id): Path<String>) -> AppResult<Json<McpTestResult>> {
    Ok(Json(settings::test(&app, &id).await?))
}

async fn start_sign_in(
    State(app): State<App>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<StartMcpSignIn>,
) -> AppResult<Json<McpSignInStart>> {
    Ok(Json(settings::start_sign_in(&app, &id, input.via).await?))
}

async fn cancel_sign_in(
    State(app): State<App>,
    Path(id): Path<String>,
) -> AppResult<Json<Map<String, Value>>> {
    settings::cancel_sign_in(&app, &id).await?;
    Ok(Json(Map::new()))
}

async fn sign_out(
    State(app): State<App>,
    Path(id): Path<String>,
) -> AppResult<Json<Map<String, Value>>> {
    settings::sign_out(&app, &id).await?;
    Ok(Json(Map::new()))
}

async fn complete_sign_in(
    State(app): State<App>,
    ApiJson(input): ApiJson<McpCallbackUrl>,
) -> AppResult<Json<McpSignedIn>> {
    Ok(Json(settings::complete_sign_in(&app, &input.url).await?))
}

async fn paste_callback(
    State(app): State<App>,
    ApiJson(input): ApiJson<McpCallbackUrl>,
) -> AppResult<Json<McpCallbackPaste>> {
    Ok(Json(settings::paste_callback(&app, &input.url).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolsQuery {
    #[serde(default)]
    refresh: bool,
}

async fn tool_permissions(
    State(app): State<App>,
    Path(key): Path<String>,
    ApiQuery(query): ApiQuery<ToolsQuery>,
) -> AppResult<Json<McpToolPermissions>> {
    Ok(Json(
        settings::tool_permissions(&app, &key, query.refresh).await?,
    ))
}

async fn set_tool_permission(
    State(app): State<App>,
    Path(key): Path<String>,
    ApiJson(input): ApiJson<SetMcpToolPermission>,
) -> AppResult<Json<Map<String, Value>>> {
    settings::set_tool_permission(&app, &key, &input.tool_name, input.policy).await?;
    Ok(Json(Map::new()))
}

/// Where a sign-in's browser redirect lands. The pending sign-in's state is
/// the credential, so it needs no Patterm sign-in, as in TS.
///
/// The address is rebuilt from the allowed origin the request came in on,
/// not the configured one, so a redirect only completes the sign-in on the
/// origin its `redirect_uri` named.
pub async fn callback(State(app): State<App>, request: Request) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let origins = app.config.allowed_origins();
    let origin = origins
        .iter()
        .find(|origin| crate::config::host_of(origin) == host)
        .map_or(app.config.public_origin.as_str(), String::as_str);
    let url = format!(
        "{}{}",
        origin.trim_end_matches('/'),
        request
            .uri()
            .path_and_query()
            .map_or("/", |path| path.as_str())
    );
    let page = match app.external.get() {
        Ok(external) => external.oauth.callback_page(&url).await,
        Err(_) => patterm_mcp_client::CallbackPage {
            status: 503,
            body: "Patterm is still starting. Try the sign-in again.".to_owned(),
        },
    };
    let status = StatusCode::from_u16(page.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = (
        status,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        page.body,
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
