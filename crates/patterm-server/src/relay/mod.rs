//! The owner UI plane of peer protocol v3: a paired host's agents, terminals
//! and records shown and driven from this host's browsers.
//!
//! - [`allowlist`]: what may cross, default-deny, each entry naming its
//!   TypeScript origin.
//! - [`ids`]: qualifying a paired host's IDs (`workstation:process_7`) and
//!   unqualifying them for it.
//! - [`client`]: this host's side. A browser's typed request, socket
//!   operation or upload that names a paired host's record runs there.
//! - [`serve`]: the other side. `client.api`, `client.socket`, `client.upload`
//!   (and its streamed `client.upload.*` sessions), `workbench.read` and
//!   `bots.read`.
//! - [`terminals`]: the paired host's terminal frames and their resync.
//! - [`workbench`]: paired hosts' records merged into this host's
//!   workbench.

pub mod allowlist;
pub mod client;
pub mod conversations;
pub mod ids;
pub mod integrated;
pub mod notifications;
pub mod serve;
pub mod terminals;
pub mod workbench;

pub use client::{away, socket};

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use serde_json::Value;

use crate::app::{App, AppState};
use crate::database::Database;
use crate::error::AppResult;
use crate::pairing::{PeerError, Peers, hosts};
use crate::socket::{ClientId, Sockets};

/// The caller's deadline for relays (PEER-V3, Deadlines).
pub const RELAY_TIMEOUT: Duration = Duration::from_secs(30);
/// Reads, such as `workbench.read`.
pub const READ_TIMEOUT: Duration = Duration::from_secs(20);
/// How long to leave a busy host before asking it again.
const REPEAT_AFTER: Duration = Duration::from_secs(3);
/// Uploads.
pub const UPLOAD_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the paired hosts' names are trusted before they're read again.
const NAMES_TTL: Duration = Duration::from_secs(2);

pub const NOT_AVAILABLE: &str = "Not available yet";
pub const ONWARD: &str = "That record is on another host.";
pub const NOT_RELAYED: &str = "That request cannot reach another host.";

/// The relay's state, kept in [`Peers`].
#[derive(Default)]
pub struct State {
    app: OnceLock<Weak<AppState>>,
    sockets: OnceLock<Sockets>,
    router: OnceLock<axum::Router>,
    inner: Mutex<Inner>,
    subscription_gates: Mutex<terminals::SubscriptionGates>,
}

#[derive(Default)]
struct Inner {
    /// This host's client for each paired host's link generation
    /// (`serve`), by host ID.
    peer_clients: HashMap<String, (u64, ClientId)>,
    /// Connected hosts' accepted names and link generations, by host ID.
    connected: HashMap<String, (String, u64)>,
    /// Paired hosts by name, and this host's name, read at most every
    /// [`NAMES_TTL`].
    names: Option<(Instant, Names)>,
    names_revision: u64,
    terminals: terminals::Streams,
    /// Who controlled each paired host's terminal when its link closed, to
    /// have it back when the link returns.
    regrant: HashMap<String, ClientId>,
    /// Paired hosts' Integrated conversations this host's browsers watch.
    conversations: HashSet<String>,
    /// Who controlled each of those when the link closed.
    conversation_regrant: HashMap<String, ClientId>,
    /// The link generation on which each host refused conversation windows,
    /// being from before them.
    windows_refused: HashMap<String, u64>,
    /// The link generation on which each host refused window deltas.
    bases_refused: HashMap<String, u64>,
    /// Paired hosts' raw windows as last rebuilt here, oldest first.
    peer_windows: conversations::Windows,
    workbenches: workbench::Remotes,
}

/// Who is who, for a request that names records.
#[derive(Clone)]
pub struct Names {
    pub me: String,
    /// `(name, host_id, show_agents)` for each paired host.
    pub peers: Vec<(String, String, bool)>,
}

impl Names {
    pub fn host_named(&self, name: &str) -> Option<(&str, &str)> {
        self.peers
            .iter()
            .find(|(peer, _, _)| peer == name)
            .map(|(name, host_id, _)| (name.as_str(), host_id.as_str()))
    }
}

/// Makes the relay usable: frames go to `sockets`, and `client.api` runs
/// through `router`, the server's own routes. Call once at start-up,
/// before the links start.
pub fn start(peers: &Peers, sockets: Sockets, router: axum::Router) {
    let state = peers.relay();
    let _ = state.sockets.set(sockets);
    let _ = state.router.set(router);
}

impl Inner {
    fn invalidate_names(&mut self) {
        self.names = None;
        self.names_revision += 1;
    }

    fn name_on(&self, host_id: &str, generation: u64) -> Option<&str> {
        self.connected
            .get(host_id)
            .filter(|(_, current)| *current == generation)
            .map(|(name, _)| name.as_str())
    }

    /// Whether `generation` is still the link this host last connected to
    /// `host_id`.
    fn current(&self, host_id: &str, generation: u64) -> bool {
        self.connected
            .get(host_id)
            .is_some_and(|(_, current)| *current == generation)
    }
}

impl State {
    pub(crate) fn bind_app(&self, app: &App) {
        let _ = self.app.set(Arc::downgrade(app));
    }

    pub(crate) fn app(&self) -> Option<App> {
        self.app.get().and_then(Weak::upgrade)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        crate::util::lock(&self.inner)
    }

    fn sockets(&self) -> Option<&Sockets> {
        self.sockets.get()
    }
}

/// Whether a call that failed this way may work if it's made again on the same
/// link: the other host was too busy or slow to answer it.
fn worth_repeating(error: &PeerError) -> bool {
    match error {
        PeerError::Timeout | PeerError::Busy => true,
        PeerError::Remote { status, .. } => *status >= 500,
        PeerError::NotConnected | PeerError::Closed => false,
    }
}

/// A link generation was installed.
pub fn connected(app: &App, host_id: &str, name: &str, generation: u64) {
    let peers = &app.peers;
    peers.relay().bind_app(app);
    {
        let mut inner = peers.relay().lock();
        inner
            .connected
            .insert(host_id.to_owned(), (name.to_owned(), generation));
        inner.invalidate_names();
    }
    let app = Arc::clone(app);
    let host_id = host_id.to_owned();
    let name = name.to_owned();
    notifications::reset(&app.peers);
    workbench::reconnected(&app);
    tokio::spawn(async move {
        tokio::join!(
            workbench::refresh(&app, &host_id),
            terminals::reconnected(&app.peers, &host_id, generation),
            conversations::reconnected(&app.peers, &host_id, generation, &name),
        );
    });
}

/// A link generation closed, whether it ended or was retired by an unpair
/// or re-pair. If it is the one this host last connected, this host's
/// browsers lose control of its processes, and its records leave the
/// workbench unless it returns shortly. A newer generation keeps its own.
pub fn disconnected(peers: &Peers, host_id: &str, generation: u64) {
    let (name, client) = {
        let mut inner = peers.relay().lock();
        let name = if inner.current(host_id, generation) {
            inner.invalidate_names();
            inner.connected.remove(host_id).map(|(name, _)| name)
        } else {
            None
        };
        let client = inner
            .peer_clients
            .get(host_id)
            .filter(|(current, _)| *current == generation)
            .map(|(_, client)| *client);
        if client.is_some() {
            inner.peer_clients.remove(host_id);
        }
        if inner.windows_refused.get(host_id) == Some(&generation) {
            inner.windows_refused.remove(host_id);
        }
        if inner.bases_refused.get(host_id) == Some(&generation) {
            inner.bases_refused.remove(host_id);
        }
        (name, client)
    };
    if let Some(client) = client
        && let Some(sockets) = peers.relay().sockets()
    {
        sockets.disconnect_peer(client);
    }
    if let Some(name) = name {
        workbench::dropped(peers, host_id, generation);
        conversations::disconnected(peers, &name);
        terminals::disconnected(peers, &name);
    }
    notifications::reset(peers);
}

/// A host was unpaired: forget its records and the windows it sent, which a
/// reconnect keeps.
pub fn unpaired(peers: &Peers, host_id: &str) {
    workbench::forget(peers, host_id);
    let mut inner = peers.relay().lock();
    inner.peer_windows.retain(|(host, _, _)| host != host_id);
    inner.bases_refused.remove(host_id);
}

/// Whether `generation` is still the link this host last connected to
/// `host_id`. It changes, under the relay lock, before a closing link's
/// control and records are dropped.
pub(crate) fn current_name(peers: &Peers, host_id: &str, generation: u64, name: &str) -> bool {
    peers.relay().lock().name_on(host_id, generation) == Some(name)
}

/// A connected host's name.
pub(crate) fn name_of(peers: &Peers, host_id: &str) -> Option<String> {
    peers
        .relay()
        .lock()
        .connected
        .get(host_id)
        .map(|(name, _)| name.clone())
}

/// A live rename switches the wire prefix before releasing the old aliases.
pub fn renamed(peers: &Peers, host_id: &str, generation: u64, name: String) {
    let (old_name, ids) = {
        let mut inner = peers.relay().lock();
        let Some((old_name, current)) = inner.connected.get_mut(host_id) else {
            return;
        };
        if *current != generation || *old_name == name {
            return;
        }
        let old_name = std::mem::replace(old_name, name);
        inner.invalidate_names();
        let ids = terminals::take_aliases(&mut inner, &old_name);
        (old_name, ids)
    };
    terminals::renamed(peers, host_id, generation, &old_name, ids);
    notifications::reset(peers);
}

/// A binary frame from a connected generation, in arrival order.
pub fn receive_frame(peers: &Peers, host_id: &str, generation: u64, frame: Bytes) {
    let name = peers
        .relay()
        .lock()
        .name_on(host_id, generation)
        .map(str::to_owned);
    if let Some(name) = name {
        terminals::receive(peers, host_id, generation, &name, frame);
    }
}

/// The lane a `client.socket` request waits in. Interrupt runs beside the
/// process's ordered lane, as `Lane::Interrupt` does locally, so Stop can
/// reach a prompt still waiting for its native acknowledgement. Interrupts
/// for one process still wait for each other.
pub fn lane_key(params: &Value) -> Option<String> {
    let process_id = params["args"]["process_id"].as_str()?;
    if params["op"].as_str() == Some("patterm:agent:interrupt") {
        Some(format!("{process_id}\u{1f}interrupt"))
    } else {
        Some(process_id.to_owned())
    }
}

/// Paired hosts' names, and this host's.
pub async fn names(app: &App) -> AppResult<Names> {
    let peers = &app.peers;
    loop {
        let revision = {
            let inner = peers.relay().lock();
            if let Some((at, names)) = &inner.names
                && at.elapsed() < NAMES_TTL
            {
                return Ok(names.clone());
            }
            inner.names_revision
        };
        let names = Names {
            me: hosts::identity(&app.db).await?.name,
            peers: hosts::peers(&app.db)
                .await?
                .into_iter()
                .map(|peer| (peer.name, peer.host_id, peer.show_agents))
                .collect(),
        };
        let mut inner = peers.relay().lock();
        if inner.names_revision == revision {
            inner.names = Some((Instant::now(), names.clone()));
            return Ok(names);
        }
    }
}

/// Forgets routing names and visibility after a pairing setting changes.
pub fn names_changed(peers: &Peers) {
    peers.relay().lock().invalidate_names();
    notifications::reset(peers);
}

/// How requests and replies are rewritten for one paired host.
pub async fn view(db: &Database, peer_name: &str, host_id: &str, me: &str) -> AppResult<ids::View> {
    let links = crate::pairing::projects::links(db, Some(host_id))
        .await?
        .into_iter()
        .map(|link| (link.project_id, link.remote_project_id))
        .collect();
    Ok(ids::View {
        peer: peer_name.to_owned(),
        me: me.to_owned(),
        links,
    })
}

/// An event from a connected host's `generation`; it takes effect only
/// while that generation is current.
pub async fn event(
    app: &App,
    host_id: &str,
    generation: u64,
    event: &str,
    payload: Option<Value>,
) -> AppResult<()> {
    let peers = &app.peers;
    if peers.generation(host_id) != Some(generation) {
        return Ok(());
    }
    match event {
        "workbench.changed" => {
            workbench::refresh(app, host_id).await;
            Ok(())
        }
        "terminal.control" => {
            if !conversations::control(peers, host_id, generation, payload.as_ref()) {
                terminals::control_lost(peers, host_id, generation, payload.as_ref());
            }
            Ok(())
        }
        "terminal.lifecycle" => {
            terminals::lifecycle(peers, host_id, generation, payload);
            Ok(())
        }
        "terminal.client_request" => {
            terminals::client_request(peers, host_id, generation, payload);
            Ok(())
        }
        "data.changed" => {
            workbench::data_changed(peers, payload.as_ref());
            Ok(())
        }
        "conversation.event" => conversations::event(app, host_id, generation, payload).await,
        "bot.event" => forward_bot_event(app, host_id, generation, payload).await,
        _ => Ok(()),
    }
}

/// Forwards a local bot state, message, or presence event to connected peers.
pub fn announce_bot_event(peers: &Peers, event: &patterm_protocol::bots::BotEvent) {
    let connected = peers.connected_hosts();
    if connected.is_empty() {
        return;
    }
    let Ok(payload) = serde_json::to_value(event) else {
        return;
    };
    for host_id in connected {
        peers.emit(&host_id, "bot.event", Some(payload.clone()));
    }
}

/// Qualifies a peer's `bot.event` for this host's browsers and broadcasts it
/// locally without announcing it back across the link.
async fn forward_bot_event(
    app: &App,
    host_id: &str,
    generation: u64,
    payload: Option<Value>,
) -> AppResult<()> {
    let peers = &app.peers;
    if peers.generation(host_id) != Some(generation) {
        return Ok(());
    }
    let Some(payload) = payload else {
        return Ok(());
    };
    let names = names(app).await?;
    let Some((peer_name, _, show)) = names
        .peers
        .iter()
        .find(|(_, candidate, _)| candidate == host_id)
    else {
        return Ok(());
    };
    if !show {
        return Ok(());
    }
    let view = view(&app.db, peer_name, host_id, &names.me).await?;
    if peers.generation(host_id) != Some(generation) {
        return Ok(());
    }
    let qualified = view.qualify(payload);
    let Ok(event) = serde_json::from_value::<patterm_protocol::bots::BotEvent>(qualified) else {
        return Ok(());
    };
    app.sockets
        .broadcast(&patterm_protocol::socket::ServerEvent::AssistantEvent(
            event,
        ));
    Ok(())
}

/// This host's last browser stopped watching these paired hosts' processes:
/// release terminal streams and conversation subscriptions on their hosts.
pub fn released(peers: &Peers, released: Vec<String>) {
    let terminals = conversations::released(peers, released);
    terminals::released(peers, terminals);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn interrupt_takes_its_own_lane() {
        let key = |op: &str| {
            lane_key(&json!({
                "op": op,
                "args": { "process_id": "process_7" },
            }))
        };
        assert_eq!(key("patterm:agent:send").as_deref(), Some("process_7"));
        assert_eq!(
            key("patterm:agent:permission").as_deref(),
            Some("process_7"),
            "ordinary same-process commands keep their order"
        );
        assert_eq!(
            key("patterm:agent:interrupt").as_deref(),
            Some("process_7\u{1f}interrupt")
        );
        assert_ne!(key("patterm:agent:send"), key("patterm:agent:interrupt"));
    }

    // A reconnect keeps a host's windows as bases; an unpair drops them,
    // and only that host's.
    #[tokio::test]
    async fn peer_windows_outlive_reconnects_but_not_unpairing() {
        let peers = Peers::default();
        let window = |n: usize| crate::agents::PeerWindow {
            token: n.to_string(),
            window: Arc::new(
                serde_json::from_value(json!({"processId":"p","epoch":"e","harness":"codex",
                    "snapshot":{"revision":1,"status":"idle","messages":[],"permissions":[],
                    "questions":[],"forms":[],"tasks":[],"queue":[],
                    "controls":{"selectors":[],"commands":[]}}}))
                .expect("fixture"),
            ),
            bytes: 1,
        };
        connected_for_test(&peers, "host_a", 1);
        connected_for_test(&peers, "host_b", 1);
        conversations::keep_window_on(&peers, "host_a", 1, "p", Some(window(1)));
        conversations::keep_window_on(&peers, "host_b", 1, "p", Some(window(2)));
        disconnected(&peers, "host_a", 1);
        assert!(conversations::window(&peers, "host_a", "p").is_some());
        // A reply that lands after its link closed is not kept.
        conversations::keep_window_on(&peers, "host_a", 1, "q", Some(window(3)));
        assert!(conversations::window(&peers, "host_a", "q").is_none());
        conversations::keep_window(&peers, "host_a", "q", Some(window(3)));
        assert!(conversations::window(&peers, "host_a", "q").is_none());
        unpaired(&peers, "host_a");
        assert!(conversations::window(&peers, "host_a", "p").is_none());
        // Paired again: the old link's late replies neither restore its
        // window nor drop the successor's.
        connected_for_test(&peers, "host_a", 2);
        conversations::keep_window_on(&peers, "host_a", 1, "p", Some(window(1)));
        assert!(conversations::window(&peers, "host_a", "p").is_none());
        conversations::keep_window_on(&peers, "host_a", 2, "p", Some(window(4)));
        conversations::keep_window_on(&peers, "host_a", 1, "p", None);
        assert_eq!(
            conversations::window(&peers, "host_a", "p").map(|w| w.token),
            Some("4".to_owned())
        );
        assert_eq!(
            conversations::window(&peers, "host_b", "p").map(|w| w.token),
            Some("2".to_owned())
        );
    }

    fn connected_for_test(peers: &Peers, host_id: &str, generation: u64) {
        peers
            .relay()
            .lock()
            .connected
            .insert(host_id.to_owned(), ("workstation".to_owned(), generation));
    }
}
