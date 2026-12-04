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
        // Seams until the M4 conversation relay.
        "client.conversation"
        | "notifications.state"
        | "notifications.list"
        | "notifications.read"
        | "notifications.resolve" => Err(crate::relay::serve::not_available()),
        _ => Err(laravel::abort_with(
            StatusCode::FORBIDDEN,
            format!("Unknown peer method: {method}"),
        )),
    }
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
            crate::relay::names_changed(peers);
            actions::event(peers, host_id, generation, event, payload).await
        }
        _ => crate::relay::event(peers, host_id, generation, event, payload).await,
    }
}
