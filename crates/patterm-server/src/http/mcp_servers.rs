//! Settings → MCP servers: `GET` and `POST /api/mcp-servers`,
//! `DELETE /api/mcp-servers/{id}`, `POST /api/mcp-servers/import`, and per
//! server `POST .../test`, `POST` and `DELETE .../sign-in`, `POST
//! .../sign-out`, `GET` and `PUT .../tools`; `POST
//! /api/mcp-sign-in/{complete,paste}`. Outside `/api`, a sign-in's browser
//! redirect lands on `GET /oauth/mcp/callback`.

use axum::http::{HeaderValue, header};
use laravel::container::Inject;
use laravel::http::{Json, Request, Response};
use laravel::routing::{Params, Router};
use patterm_protocol::mcp_servers::{
    McpCallbackPaste, McpCallbackUrl, McpImportResult, McpServerDeleted, McpServerList,
    McpServerView, McpSignInStart, McpSignedIn, McpTestResult, McpToolPermissions, SaveMcpServer,
    SetMcpToolPermission, StartMcpSignIn,
};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{ApiJson, ApiQuery};
use crate::config::ServerConfig;
use crate::mcp::Tools;
use crate::mcp::external::service::External;
use crate::mcp::external::settings;

pub fn routes(route: &mut Router) {
    route.get("/mcp-servers", list);
    route.post("/mcp-servers", save);
    route.post("/mcp-servers/import", import_all);
    route.delete("/mcp-servers/{server}", delete);
    route.post("/mcp-servers/{server}/test", test);
    route.post("/mcp-servers/{server}/sign-in", start_sign_in);
    route.delete("/mcp-servers/{server}/sign-in", cancel_sign_in);
    route.post("/mcp-servers/{server}/sign-out", sign_out);
    route.get("/mcp-servers/{server}/tools", tool_permissions);
    route.put("/mcp-servers/{server}/tools", set_tool_permission);
    route.post("/mcp-sign-in/complete", complete_sign_in);
    route.post("/mcp-sign-in/paste", paste_callback);
}

async fn list() -> laravel::Result<Json<McpServerList>> {
    Ok(Json(settings::list().await?))
}

/// Adds a server, or edits the one its `id` names.
async fn save(ApiJson(input): ApiJson<SaveMcpServer>) -> laravel::Result<Json<McpServerView>> {
    Ok(Json(settings::save(input).await?))
}

async fn delete(Params(id): Params<String>) -> laravel::Result<Json<McpServerDeleted>> {
    Ok(Json(settings::delete(&id).await?))
}

async fn import_all() -> laravel::Result<Json<McpImportResult>> {
    Ok(Json(settings::import_all().await?))
}

async fn test(Params(id): Params<String>) -> laravel::Result<Json<McpTestResult>> {
    Ok(Json(settings::test(&id).await?))
}

async fn start_sign_in(
    Params(id): Params<String>,
    ApiJson(input): ApiJson<StartMcpSignIn>,
) -> laravel::Result<Json<McpSignInStart>> {
    Ok(Json(settings::start_sign_in(&id, input.via).await?))
}

async fn cancel_sign_in(Params(id): Params<String>) -> laravel::Result<Json<Map<String, Value>>> {
    settings::cancel_sign_in(&id).await?;
    Ok(Json(Map::new()))
}

async fn sign_out(Params(id): Params<String>) -> laravel::Result<Json<Map<String, Value>>> {
    settings::sign_out(&id).await?;
    Ok(Json(Map::new()))
}

async fn complete_sign_in(
    ApiJson(input): ApiJson<McpCallbackUrl>,
) -> laravel::Result<Json<McpSignedIn>> {
    Ok(Json(settings::complete_sign_in(&input.url).await?))
}

async fn paste_callback(
    ApiJson(input): ApiJson<McpCallbackUrl>,
) -> laravel::Result<Json<McpCallbackPaste>> {
    Ok(Json(settings::paste_callback(&input.url).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolsQuery {
    #[serde(default)]
    refresh: bool,
}

async fn tool_permissions(
    tools: Inject<Tools>,
    Params(key): Params<String>,
    ApiQuery(query): ApiQuery<ToolsQuery>,
) -> laravel::Result<Json<McpToolPermissions>> {
    Ok(Json(
        settings::tool_permissions(&tools, &key, query.refresh).await?,
    ))
}

async fn set_tool_permission(
    Params(key): Params<String>,
    ApiJson(input): ApiJson<SetMcpToolPermission>,
) -> laravel::Result<Json<Map<String, Value>>> {
    settings::set_tool_permission(&key, &input.tool_name, input.policy).await?;
    Ok(Json(Map::new()))
}

/// Where a sign-in's browser redirect lands. The pending sign-in's state is
/// the credential, so it needs no Patterm sign-in, as in TS.
///
/// The address is rebuilt from the allowed origin the request came in on,
/// not the configured one, so a redirect only completes the sign-in on the
/// origin its `redirect_uri` named.
pub async fn callback(config: Inject<ServerConfig>, request: Request) -> Response {
    let host = request.header(header::HOST).unwrap_or_default();
    let origins = config.allowed_origins();
    let origin = origins
        .iter()
        .find(|origin| crate::config::host_of(origin) == host)
        .map_or(config.public_origin.as_str(), String::as_str);
    let url = format!(
        "{}{}",
        origin.trim_end_matches('/'),
        request
            .uri()
            .path_and_query()
            .map_or("/", |path| path.as_str())
    );
    let page = match External::resolve().await {
        Ok(external) => external.oauth.callback_page(&url).await,
        Err(_) => patterm_mcp_client::CallbackPage {
            status: 503,
            body: "Patterm is still starting. Try the sign-in again.".to_owned(),
        },
    };
    let status = axum::http::StatusCode::from_u16(page.status)
        .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = Response::new((
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        page.body,
    ))
    .with_status(status);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
