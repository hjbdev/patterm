//! `GET` and `POST /api/access/remote`: Settings › Remote access. A saved
//! change applies when the server restarts, which it does itself under a
//! supervisor; agents and terminals keep running.

use std::time::Duration;

use axum::Json;
use axum::extract::State;
use patterm_protocol::remote::{
    RemoteAccess, RemoteAccessMode, RemoteAccessSaved, RemoteAccessView,
};

use super::{ApiJson, ApiRouter};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::remote;

/// Long enough for the reply to reach the browser first.
const RESTART_AFTER: Duration = Duration::from_millis(250);

pub fn routes() -> ApiRouter {
    ApiRouter::new()
        .get("/api/access/remote", show)
        .post("/api/access/remote", update)
}

async fn show(State(app): State<App>) -> AppResult<Json<RemoteAccessView>> {
    Ok(Json(view(&app).await))
}

async fn update(
    State(app): State<App>,
    ApiJson(input): ApiJson<RemoteAccess>,
) -> AppResult<Json<RemoteAccessSaved>> {
    if input.mode == RemoteAccessMode::Network {
        let ours = input.bind.as_deref().is_some_and(|bind| {
            remote::machine_addresses()
                .iter()
                .any(|address| address.to_string() == bind)
        });
        if !ours {
            return Err(AppError::refused("Choose one of this machine's addresses"));
        }
    }
    if input.mode == RemoteAccessMode::Tailscale {
        let state = app.tailscale.state().await.map_err(AppError::refused)?;
        if input.owner_login.is_some() && input.owner_login != state.owner_login {
            return Err(AppError::refused(
                "Only this machine's own Tailscale login can be the owner",
            ));
        }
    }
    app.access
        .set_remote_access(input)
        .map_err(|error| AppError::refused(error.to_string()))?;
    // The address and origin are fixed at startup.
    let restarting = app.config.supervised;
    if restarting {
        let lifecycle_app = app.clone();
        tokio::spawn(async move {
            tokio::time::sleep(RESTART_AFTER).await;
            lifecycle_app.lifecycle.request_restart();
        });
    }
    Ok(Json(RemoteAccessSaved {
        view: view(&app).await,
        restarting,
    }))
}

async fn view(app: &App) -> RemoteAccessView {
    RemoteAccessView {
        saved: app.access.remote_access(),
        running: app.remote_status.running(),
        password_set: app.access.password_set(),
        addresses: remote::machine_addresses()
            .iter()
            .map(ToString::to_string)
            .collect(),
        tailscale: remote::view(app.tailscale.state().await),
        can_restart: app.config.supervised,
    }
}
