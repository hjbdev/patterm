//! What a paired host may ask of this one. Default-deny: a method not in
//! this table gets 403. Under each owner UI method, `relay::allowlist`
//! decides again, route by route, operation by operation and tool by tool.

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::{PeerCaller, Peers, actions, hosts};
use crate::time::now_iso;

/// Runs one request from `caller`, a host authenticated by its link.
pub async fn dispatch(
    peers: &Peers,
    caller: &PeerCaller,
    method: &str,
    params: Value,
) -> laravel::Result<Value> {
    match method {
        // Management plane.
        "peer.ping" => {
            let me = hosts::identity().await?;
            Ok(json!({ "host_id": me.host_id, "name": me.name, "at": now_iso() }))
        }
        "projects.list" => Ok(serde_json::to_value(super::projects::projects().await?)?),
        "projects.link" => actions::serve_link(peers, caller, params).await,
        "projects.unlink" => actions::serve_unlink(peers, caller, params).await,
        // Agent plane.
        "agents.read" => crate::cross_host::serve_read(caller, params).await,
        "agents.routine" => crate::cross_host::serve_routine(caller, params).await,
        "agents.message" => crate::cross_host::receive(caller, params).await,
        // Owner UI plane (Part B).
        "client.api" => crate::relay::serve::api(peers, caller, params).await,
        "client.socket" => crate::relay::serve::socket(peers, caller, params).await,
        "client.tool" => crate::relay::serve::tool(peers, caller, params).await,
        "client.upload" => crate::relay::serve::upload(params).await,
        "workbench.read" => crate::relay::workbench::serve_read(params).await,
        "bots.read" => crate::relay::serve::bots().await,
        "notifications.state" => Ok(serde_json::to_value(
            patterm_protocol::notifications::NotificationState {
                unread: crate::notifications::unread().await?,
            },
        )?),
        "notifications.list" => {
            let query = read::<patterm_protocol::notifications::NotificationListQuery>(params)?;
            Ok(serde_json::to_value(
                crate::notifications::list(&query).await?,
            )?)
        }
        "notifications.read" => {
            let input = read::<patterm_protocol::notifications::NotificationRead>(params)?;
            let ids = crate::notifications::checked_ids(input.ids.as_deref())?;
            let updated = crate::notifications::mark_read(crate::notifications::Selection {
                ids,
                process_id: input.process_id.as_deref(),
                session_id: input.session_id.as_deref(),
                all: input.all.unwrap_or(false),
                ..crate::notifications::Selection::default()
            })
            .await?;
            Ok(serde_json::to_value(
                patterm_protocol::notifications::NotificationsUpdated { updated },
            )?)
        }
        "notifications.resolve" => {
            let input = read::<patterm_protocol::notifications::NotificationResolve>(params)?;
            let ids = crate::notifications::checked_ids(input.ids.as_deref())?;
            let updated = crate::notifications::resolve(crate::notifications::Selection {
                ids,
                process_id: input.process_id.as_deref(),
                ..crate::notifications::Selection::default()
            })
            .await?;
            Ok(serde_json::to_value(
                patterm_protocol::notifications::NotificationsUpdated { updated },
            )?)
        }
        // Seams until the M4 conversation relay.
        "client.conversation" => Err(crate::relay::serve::not_available()),
        _ => Err(laravel::abort_with(
            StatusCode::FORBIDDEN,
            format!("Unknown peer method: {method}"),
        )),
    }
}

fn read<T: serde::de::DeserializeOwned>(params: Value) -> laravel::Result<T> {
    serde_json::from_value(params).map_err(|error| {
        laravel::abort_with(StatusCode::BAD_REQUEST, format!("Invalid request: {error}"))
    })
}

/// Handles one event from an installed link's `generation`; it takes
/// effect only while that generation is current.
pub async fn event(
    peers: &Peers,
    host_id: &str,
    generation: u64,
    event: &str,
    payload: Option<Value>,
) -> laravel::Result<()> {
    match event {
        "peer.unpaired" | "peer.renamed" => {
            actions::event(peers, host_id, generation, event, payload).await
        }
        "notifications.changed" => {
            crate::relay::notifications::changed(peers, host_id, generation, payload).await
        }
        _ => crate::relay::event(peers, host_id, generation, event, payload).await,
    }
}
