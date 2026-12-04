//! A paired host's Integrated conversations, subscribed from here.
//!
//! The executing host runs `patterm:agent:subscribe` as this host's peer
//! client, so its conversation events reach that client and cross the link
//! as `conversation.event`. This host passes them on to its own subscribers
//! with qualified IDs. Subscriptions and control are bound to the link
//! generation: a reconnect subscribes again and asks each pane to re-read
//! its snapshot; nothing is replayed.

use serde_json::{Value, json};

use patterm_protocol::agents::ConversationEvents;
use patterm_protocol::socket::ServerEvent;

use super::{RELAY_TIMEOUT, current_name};
use crate::pairing::Peers;
use crate::socket::RemoteGrant;

/// Whether this is a paired host's conversation this host subscribes to.
pub fn is(peers: &Peers, process_id: &str) -> bool {
    peers.relay().lock().conversations.contains(process_id)
}

pub fn remember(peers: &Peers, process_id: &str) {
    peers
        .relay()
        .lock()
        .conversations
        .insert(process_id.to_owned());
}

pub fn forget(peers: &Peers, process_id: &str) -> bool {
    peers.relay().lock().conversations.remove(process_id)
}

/// A link generation to `host_id` closed: nobody here controls its agents
/// until it returns. Subscriptions stay, so a reconnect can restore them.
pub fn disconnected(peers: &Peers, name: &str) {
    let Some(sockets) = peers.relay().sockets().cloned() else {
        return;
    };
    let prefix = format!("{name}:");
    let mut regrant = Vec::new();
    for (process_id, _) in sockets.subscribed_with_prefix(&prefix) {
        if !is(peers, &process_id) {
            continue;
        }
        if let Some(client) = sockets.controller(&process_id) {
            regrant.push((process_id.clone(), client));
        }
        sockets.revoke(&process_id);
    }
    let mut inner = peers.relay().lock();
    inner.conversation_regrant.extend(regrant);
}

/// A new generation was installed: subscribe again to the conversations
/// this host still shows, restore control and ask each pane to re-read.
pub async fn reconnected(peers: &Peers, host_id: &str, generation: u64, name: &str) {
    let Some(sockets) = peers.relay().sockets().cloned() else {
        return;
    };
    let prefix = format!("{name}:");
    let ids: Vec<String> = sockets
        .subscribed_with_prefix(&prefix)
        .into_iter()
        .map(|(process_id, _)| process_id)
        .filter(|process_id| is(peers, process_id))
        .collect();
    for process_id in ids {
        let raw = process_id
            .strip_prefix(&prefix)
            .unwrap_or(&process_id)
            .to_owned();
        let reply = peers
            .request_via(
                host_id,
                generation,
                "client.conversation",
                Some(json!({ "process_id": raw, "subscribed": true })),
                RELAY_TIMEOUT,
            )
            .await;
        match reply {
            Ok(reply) => {
                let previous = {
                    let mut inner = peers.relay().lock();
                    if inner.name_on(host_id, generation) != Some(name) {
                        return;
                    }
                    inner.conversation_regrant.remove(&process_id)
                };
                let current = || current_name(peers, host_id, generation, name);
                if reply["controlling"] == Value::Bool(true) {
                    let granted = previous.is_some_and(|previous| {
                        sockets.grant_remote(previous, &process_id, true, current)
                            == RemoteGrant::Granted
                    });
                    if !granted
                        && let Some((_, client)) = sockets
                            .subscribed_with_prefix(&process_id)
                            .into_iter()
                            .next()
                    {
                        sockets.grant_remote(client, &process_id, true, current);
                    }
                } else {
                    sockets.revoke(&process_id);
                }
                resync(&sockets, &process_id);
            }
            Err(error) => {
                tracing::debug!(
                    process_id,
                    ?error,
                    "a paired host's conversation could not be subscribed again"
                );
            }
        }
    }
}

/// The last browser here stopped watching a paired host's conversation:
/// stop the subscription there, if the link is still up.
pub fn released(peers: &Peers, released: Vec<String>) -> Vec<String> {
    let (conversations, terminals): (Vec<String>, Vec<String>) = {
        let mut inner = peers.relay().lock();
        released
            .into_iter()
            .partition(|process_id| inner.conversations.remove(process_id.as_str()))
    };
    if conversations.is_empty() {
        return terminals;
    }
    let targets = {
        let inner = peers.relay().lock();
        conversations
            .into_iter()
            .filter_map(|process_id| {
                let (name, id) = process_id.split_once(':')?;
                let (host_id, generation) = inner
                    .connected
                    .iter()
                    .find(|(_, (current, _))| current == name)
                    .map(|(host_id, (_, generation))| (host_id.clone(), *generation))?;
                Some((host_id, generation, id.to_owned()))
            })
            .collect::<Vec<_>>()
    };
    if !targets.is_empty() {
        let peers = peers.clone();
        laravel::task::spawn(async move {
            for (host_id, generation, process_id) in targets {
                let reply = peers
                    .request_via(
                        &host_id,
                        generation,
                        "client.conversation",
                        Some(json!({ "process_id": process_id, "subscribed": false })),
                        RELAY_TIMEOUT,
                    )
                    .await;
                if let Err(error) = reply {
                    tracing::debug!(
                        process_id,
                        ?error,
                        "a paired host's conversation could not be released"
                    );
                }
            }
        });
    }
    terminals
}

/// A paired host says control of one of its conversations changed.
pub fn control(peers: &Peers, host_id: &str, generation: u64, payload: Option<&Value>) -> bool {
    let Some(payload) = payload else {
        return false;
    };
    let Some(raw) = payload["process_id"].as_str() else {
        return false;
    };
    let Some(name) = peers
        .relay()
        .lock()
        .name_on(host_id, generation)
        .map(str::to_owned)
    else {
        return false;
    };
    let process_id = format!("{name}:{raw}");
    if !is(peers, &process_id) {
        return false;
    }
    let Some(sockets) = peers.relay().sockets().cloned() else {
        return true;
    };
    if payload["controlling"] != Value::Bool(true) {
        sockets.revoke(&process_id);
        return true;
    }
    if sockets.controller(&process_id).is_some() {
        return true;
    }
    let current = || current_name(peers, host_id, generation, &name);
    let previous = peers
        .relay()
        .lock()
        .conversation_regrant
        .remove(&process_id);
    let granted = previous.is_some_and(|previous| {
        sockets.grant_remote(previous, &process_id, true, current) == RemoteGrant::Granted
    });
    if !granted
        && let Some((_, client)) = sockets
            .subscribed_with_prefix(&process_id)
            .into_iter()
            .next()
    {
        sockets.grant_remote(client, &process_id, true, current);
    }
    true
}

/// One batch from the paired host, with its IDs qualified for this host.
pub async fn event(
    peers: &Peers,
    host_id: &str,
    generation: u64,
    payload: Option<Value>,
) -> laravel::Result<()> {
    let (Some(sockets), Some(payload)) = (peers.relay().sockets().cloned(), payload) else {
        return Ok(());
    };
    let Some(name) = peers
        .relay()
        .lock()
        .name_on(host_id, generation)
        .map(str::to_owned)
    else {
        return Ok(());
    };
    let Some(raw) = payload["processId"].as_str().map(str::to_owned) else {
        return Ok(());
    };
    let process_id = format!("{name}:{raw}");
    if !is(peers, &process_id) {
        return Ok(());
    }
    let names = super::names(peers).await?;
    let view = super::view(&name, host_id, &names.me).await?;
    let Ok(events) = serde_json::from_value::<ConversationEvents>(view.qualify(payload)) else {
        return Ok(());
    };
    if events.process_id != process_id {
        return Ok(());
    }
    sockets.send_to_subscribers(&process_id, &ServerEvent::ConversationEvents(events));
    Ok(())
}

fn resync(sockets: &crate::socket::Sockets, process_id: &str) {
    sockets.send_to_subscribers(
        process_id,
        &ServerEvent::ConversationEvents(ConversationEvents {
            process_id: process_id.to_owned(),
            epoch: String::new(),
            resync: true,
            events: Vec::new(),
        }),
    );
}
