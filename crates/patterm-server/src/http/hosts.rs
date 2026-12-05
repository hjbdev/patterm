//! Settings › Hosts: this host's name, pairing, and the projects linked with
//! each paired host. They replace the TypeScript server's hidden `hosts_*`
//! tools, and never relay to another host's owner plane.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use patterm_protocol::hosts::{
    HostOverview, HostProjects, LinkProject, PairHost, PairingCode, ProjectLink, RenameHost,
    ShowAgents,
};

use super::{ApiJson, ApiRouter};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::pairing::{actions, hosts};

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .get("/api/hosts", overview)
        .put("/api/hosts/name", rename)
        .post("/api/hosts/pair", pair)
        .post("/api/hosts/pairing-code", create_code)
        .delete("/api/hosts/pairing-code", cancel_code)
        .delete("/api/hosts/peers/{host}", unpair)
        .put("/api/hosts/peers/{host}/show-agents", show_agents)
        .get("/api/hosts/peers/{host}/projects", projects)
        .post("/api/hosts/peers/{host}/links", link)
        .delete("/api/hosts/peers/{host}/links/{project}", unlink)
}

/// A host ID from the path, which must look like one.
fn host_id(value: &str) -> AppResult<&str> {
    if hosts::valid_host_id(value) {
        Ok(value)
    } else {
        Err(AppError::http(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid host ID",
        ))
    }
}

async fn overview(State(app): State<App>) -> AppResult<Json<HostOverview>> {
    Ok(Json(actions::overview(&app).await?))
}

async fn rename(
    State(app): State<App>,
    ApiJson(input): ApiJson<RenameHost>,
) -> AppResult<Json<HostOverview>> {
    Ok(Json(actions::rename(&app, &input.name).await?))
}

async fn pair(
    State(app): State<App>,
    ApiJson(input): ApiJson<PairHost>,
) -> AppResult<Json<HostOverview>> {
    Ok(Json(actions::pair(&app, input).await?))
}

async fn create_code(State(app): State<App>) -> AppResult<Json<PairingCode>> {
    Ok(Json(actions::create_pairing_code(&app).await?))
}

async fn cancel_code(State(app): State<App>) -> AppResult<Json<serde_json::Value>> {
    actions::cancel_pairing_code(&app.peers);
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn unpair(
    State(app): State<App>,
    Path(host): Path<String>,
) -> AppResult<Json<HostOverview>> {
    Ok(Json(actions::unpair(&app, host_id(&host)?).await?))
}

async fn show_agents(
    State(app): State<App>,
    Path(host): Path<String>,
    ApiJson(input): ApiJson<ShowAgents>,
) -> AppResult<Json<HostOverview>> {
    Ok(Json(
        actions::set_show_agents(&app, host_id(&host)?, input.show_agents).await?,
    ))
}

async fn projects(
    State(app): State<App>,
    Path(host): Path<String>,
) -> AppResult<Json<HostProjects>> {
    Ok(Json(actions::host_projects(&app, host_id(&host)?).await?))
}

async fn link(
    State(app): State<App>,
    Path(host): Path<String>,
    ApiJson(input): ApiJson<LinkProject>,
) -> AppResult<Json<Vec<ProjectLink>>> {
    Ok(Json(actions::link(&app, host_id(&host)?, input).await?))
}

async fn unlink(
    State(app): State<App>,
    Path((host, project)): Path<(String, String)>,
) -> AppResult<Json<Vec<ProjectLink>>> {
    Ok(Json(
        actions::unlink(&app, host_id(&host)?, &project).await?,
    ))
}
