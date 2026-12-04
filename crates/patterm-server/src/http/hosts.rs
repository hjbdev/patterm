//! Settings › Hosts: this host's name, pairing, and the projects linked with
//! each paired host. They replace the TypeScript server's hidden `hosts_*`
//! tools, and never relay to another host's owner plane.

use laravel::container::Inject;
use laravel::http::Json;
use laravel::routing::{Params, Router};
use patterm_protocol::hosts::{
    HostOverview, HostProjects, LinkProject, PairHost, PairingCode, ProjectLink, RenameHost,
    ShowAgents,
};

use super::ApiJson;
use crate::pairing::{Peers, actions, hosts};

pub fn routes(route: &mut Router) {
    route.get("/hosts", overview);
    route.put("/hosts/name", rename);
    route.post("/hosts/pair", pair);
    route.post("/hosts/pairing-code", create_code);
    route.delete("/hosts/pairing-code", cancel_code);
    route.delete("/hosts/peers/{host}", unpair);
    route.put("/hosts/peers/{host}/show-agents", show_agents);
    route.get("/hosts/peers/{host}/projects", projects);
    route.post("/hosts/peers/{host}/links", link);
    route.delete("/hosts/peers/{host}/links/{project}", unlink);
}

/// A host ID from the path, which must look like one.
fn host_id(value: &str) -> laravel::Result<&str> {
    if hosts::valid_host_id(value) {
        Ok(value)
    } else {
        Err(laravel::abort_with(
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid host ID",
        ))
    }
}

async fn overview(peers: Inject<Peers>) -> laravel::Result<Json<HostOverview>> {
    Ok(Json(actions::overview(&peers).await?))
}

async fn rename(
    peers: Inject<Peers>,
    ApiJson(input): ApiJson<RenameHost>,
) -> laravel::Result<Json<HostOverview>> {
    Ok(Json(actions::rename(&peers, &input.name).await?))
}

async fn pair(
    peers: Inject<Peers>,
    ApiJson(input): ApiJson<PairHost>,
) -> laravel::Result<Json<HostOverview>> {
    Ok(Json(actions::pair(&peers, input).await?))
}

async fn create_code(peers: Inject<Peers>) -> laravel::Result<Json<PairingCode>> {
    Ok(Json(actions::create_pairing_code(&peers).await?))
}

async fn cancel_code(peers: Inject<Peers>) -> laravel::Result<Json<serde_json::Value>> {
    actions::cancel_pairing_code(&peers);
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn unpair(
    peers: Inject<Peers>,
    Params(host): Params<String>,
) -> laravel::Result<Json<HostOverview>> {
    Ok(Json(actions::unpair(&peers, host_id(&host)?).await?))
}

async fn show_agents(
    peers: Inject<Peers>,
    Params(host): Params<String>,
    ApiJson(input): ApiJson<ShowAgents>,
) -> laravel::Result<Json<HostOverview>> {
    Ok(Json(
        actions::set_show_agents(&peers, host_id(&host)?, input.show_agents).await?,
    ))
}

async fn projects(
    peers: Inject<Peers>,
    Params(host): Params<String>,
) -> laravel::Result<Json<HostProjects>> {
    Ok(Json(actions::host_projects(&peers, host_id(&host)?).await?))
}

async fn link(
    peers: Inject<Peers>,
    Params(host): Params<String>,
    ApiJson(input): ApiJson<LinkProject>,
) -> laravel::Result<Json<Vec<ProjectLink>>> {
    Ok(Json(actions::link(&peers, host_id(&host)?, input).await?))
}

async fn unlink(
    peers: Inject<Peers>,
    Params((host, project)): Params<(String, String)>,
) -> laravel::Result<Json<Vec<ProjectLink>>> {
    Ok(Json(
        actions::unlink(&peers, host_id(&host)?, &project).await?,
    ))
}
