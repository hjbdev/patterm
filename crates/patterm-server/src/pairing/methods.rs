//! What a paired host may ask of this one. Default-deny: a method not in
//! this table gets 403. Under each owner UI method, `relay::allowlist`
//! decides again, route by route and operation by operation.

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::{PeerCaller, actions, hosts};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::time::now_iso;

/// Runs one request from `caller`, a host authenticated by its link.
pub async fn dispatch(
    app: &App,
    caller: &PeerCaller,
    method: &str,
    params: Value,
) -> AppResult<Value> {
    match method {
        // Management plane.
        "peer.ping" => {
            let me = hosts::identity(&app.db).await?;
            Ok(json!({ "host_id": me.host_id, "name": me.name, "at": now_iso() }))
        }
        "projects.list" => Ok(serde_json::to_value(
            super::projects::projects(&app.db).await?,
        )?),
        "projects.link" => actions::serve_link(app, caller, params).await,
        "projects.unlink" => actions::serve_unlink(app, caller, params).await,
        // Agent plane.
        "agents.read" => crate::cross_host::serve_read(app, caller, params).await,
        "agents.routine" => crate::cross_host::serve_routine(app, caller, params).await,
        "agents.message" => crate::cross_host::receive(app, caller, params).await,
        // Owner UI plane (Part B).
        "client.api" => crate::relay::serve::api(app, caller, params).await,
        "client.socket" => crate::relay::serve::socket(app, caller, params).await,
        "client.upload" => crate::relay::serve::upload(app, params).await,
        "client.upload.begin" => crate::relay::serve::upload_begin(app, caller, params).await,
        "client.upload.chunk" => crate::relay::serve::upload_chunk(app, caller, params).await,
        "client.upload.finish" => crate::relay::serve::upload_finish(app, caller, params).await,
        "client.upload.abort" => crate::relay::serve::upload_abort(app, caller, params).await,
        "client.figure_video.chunk" => crate::relay::serve::figure_video_chunk(app, params).await,
        "client.conversation" => crate::relay::serve::conversation(app, caller, params).await,
        "workbench.read" => crate::relay::workbench::serve_read(app, params).await,
        "bots.read" => crate::relay::serve::bots(app).await,
        "notifications.state" => Ok(serde_json::to_value(
            patterm_protocol::notifications::NotificationState {
                unread: crate::notifications::unread(&app.db).await?,
            },
        )?),
        "notifications.list" => {
            let query = read::<patterm_protocol::notifications::NotificationListQuery>(params)?;
            Ok(serde_json::to_value(
                crate::notifications::list(&app.db, &query).await?,
            )?)
        }
        "notifications.read" => {
            let input = read::<patterm_protocol::notifications::NotificationRead>(params)?;
            let ids = crate::notifications::checked_ids(input.ids.as_deref())?;
            let updated = crate::notifications::mark_read(
                app,
                crate::notifications::Selection {
                    ids,
                    process_id: input.process_id.as_deref(),
                    session_id: input.session_id.as_deref(),
                    all: input.all.unwrap_or(false),
                    ..crate::notifications::Selection::default()
                },
            )
            .await?;
            Ok(serde_json::to_value(
                patterm_protocol::notifications::NotificationsUpdated { updated },
            )?)
        }
        "notifications.resolve" => {
            let input = read::<patterm_protocol::notifications::NotificationResolve>(params)?;
            let ids = crate::notifications::checked_ids(input.ids.as_deref())?;
            let updated = crate::notifications::resolve(
                app,
                crate::notifications::Selection {
                    ids,
                    process_id: input.process_id.as_deref(),
                    ..crate::notifications::Selection::default()
                },
            )
            .await?;
            Ok(serde_json::to_value(
                patterm_protocol::notifications::NotificationsUpdated { updated },
            )?)
        }
        _ => Err(AppError::http(
            StatusCode::FORBIDDEN,
            format!("Unknown peer method: {method}"),
        )),
    }
}

fn read<T: serde::de::DeserializeOwned>(params: Value) -> AppResult<T> {
    serde_json::from_value(params).map_err(|error| {
        AppError::http(StatusCode::BAD_REQUEST, format!("Invalid request: {error}"))
    })
}

/// Handles one event from an installed link's `generation`; it takes
/// effect only while that generation is current.
pub async fn event(
    app: &App,
    host_id: &str,
    generation: u64,
    event: &str,
    payload: Option<Value>,
) -> AppResult<()> {
    match event {
        "peer.unpaired" | "peer.renamed" => {
            actions::event(app, host_id, generation, event, payload).await
        }
        "notifications.changed" => {
            crate::relay::notifications::changed(app, host_id, generation, payload).await
        }
        _ => crate::relay::event(app, host_id, generation, event, payload).await,
    }
}
