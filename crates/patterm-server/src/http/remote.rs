//! `GET` and `POST /api/access/remote`: Settings › Remote access. A saved
//! change applies when the server restarts, which it does itself under a
//! supervisor; agents and terminals keep running.

use std::time::Duration;

use laravel::container::Inject;
use laravel::http::Json;
use laravel::routing::Router;
use patterm_protocol::remote::{
    RemoteAccess, RemoteAccessMode, RemoteAccessSaved, RemoteAccessView,
};

use super::ApiJson;
use crate::access::ServerAccess;
use crate::config::ServerConfig;
use crate::lifecycle::Lifecycle;
use crate::mcp::refused;
use crate::remote::{self, RemoteStatus, Tailscale};

/// Long enough for the reply to reach the browser first.
const RESTART_AFTER: Duration = Duration::from_millis(250);

pub fn routes(route: &mut Router) {
    route.get("/access/remote", show);
    route.post("/access/remote", update);
}

async fn show(
    access: Inject<ServerAccess>,
    config: Inject<ServerConfig>,
    status: Inject<RemoteStatus>,
    tailscale: Inject<Tailscale>,
) -> laravel::Result<Json<RemoteAccessView>> {
    Ok(Json(view(&access, &config, &status, &tailscale).await))
}

async fn update(
    access: Inject<ServerAccess>,
    config: Inject<ServerConfig>,
    status: Inject<RemoteStatus>,
    tailscale: Inject<Tailscale>,
    lifecycle: Inject<Lifecycle>,
    ApiJson(input): ApiJson<RemoteAccess>,
) -> laravel::Result<Json<RemoteAccessSaved>> {
    if input.mode == RemoteAccessMode::Network {
        let ours = input.bind.as_deref().is_some_and(|bind| {
            remote::machine_addresses()
                .iter()
                .any(|address| address.to_string() == bind)
        });
        if !ours {
            return Err(refused("Choose one of this machine's addresses"));
        }
    }
    if input.mode == RemoteAccessMode::Tailscale {
        let state = tailscale.state().await.map_err(refused)?;
        if input.owner_login.is_some() && input.owner_login != state.owner_login {
            return Err(refused(
                "Only this machine's own Tailscale login can be the owner",
            ));
        }
    }
    access
        .set_remote_access(input)
        .map_err(|error| refused(error.to_string()))?;
    // The address and origin are fixed at startup.
    let restarting = config.supervised;
    if restarting {
        let lifecycle = Inject::clone(&lifecycle);
        tokio::spawn(async move {
            tokio::time::sleep(RESTART_AFTER).await;
            lifecycle.request_restart();
        });
    }
    Ok(Json(RemoteAccessSaved {
        view: view(&access, &config, &status, &tailscale).await,
        restarting,
    }))
}

async fn view(
    access: &ServerAccess,
    config: &ServerConfig,
    status: &RemoteStatus,
    tailscale: &Tailscale,
) -> RemoteAccessView {
    RemoteAccessView {
        saved: access.remote_access(),
        running: status.running(),
        password_set: access.password_set(),
        addresses: remote::machine_addresses()
            .iter()
            .map(ToString::to_string)
            .collect(),
        tailscale: remote::view(tailscale.state().await),
        can_restart: config.supervised,
    }
}
