//! Paired hosts and the peer link between them (peer protocol v3).
//!
//! One WebSocket per pair at `/api/peer/link`. The host that paired dials;
//! the other accepts. Both send `hello` first, and nothing else is read
//! until the other's arrives. Once installed, a link is symmetric: either
//! side sends requests, which the other answers through the default-deny
//! table in [`methods`], and events. Each installed link is a generation;
//! unpairing or re-pairing retires a host's generations under the fence,
//! which every installation also takes.

pub mod actions;
pub mod hosts;
pub mod methods;
pub mod projects;
mod transport;

mod dial;
mod link;

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::hosts::{PeerDirection, PeerLinkState, PeerLinkStatus};
use serde_json::{Value, json};
use tokio::sync::{Notify, Semaphore, oneshot, watch};
use tokio::time::Instant;

use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::events;
use crate::time::now_iso;
use crate::util::lock;
pub use hosts::Codes;
pub use transport::MAX_FRAME_BYTES;
use transport::{Hold, Outgoing, Received};

/// Hosts upgrade together, so v3 talks only to v3.
pub const PROTOCOL_VERSION: i64 = 3;
pub const PEER_LINK_PATH: &str = "/api/peer/link";
pub const PEER_PAIR_PATH: &str = "/api/peer/pair";

pub(super) const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const HEARTBEAT: Duration = Duration::from_secs(5);
/// Pings that may go unanswered. A large message can hold a pong up on a slow
/// network, so this allows 15 seconds.
pub(super) const MAX_MISSED_PINGS: u32 = 3;
pub(super) const BACKOFF_MS: [u64; 6] = [1_000, 2_000, 5_000, 10_000, 30_000, 60_000];
/// The last step for a host that can't be reached, so that it's back soon
/// after the network is. One that turns this host away goes on to the rest.
pub(super) const UNREACHABLE_STEP: usize = 3;
/// How long a closing link waits for the other side's close frame.
pub(super) const CLOSE_GRACE: Duration = Duration::from_secs(2);

pub const CLOSE_PROTOCOL: u16 = 4000;
pub const CLOSE_INCOMPATIBLE: u16 = 4001;
pub const CLOSE_REPLACED: u16 = 4002;
pub const CLOSE_UNPAIRED: u16 = 4003;

/// Ingress: a request's frame bytes count from receipt until its reply is
/// sent, waiting or running.
pub(super) const PEER_RUNNING: usize = 16;
const PEER_REQUESTS: usize = 64;
const PEER_BYTES: usize = 32 * 1024 * 1024;
const SERVER_REQUESTS: usize = 256;
const SERVER_BYTES: usize = 128 * 1024 * 1024;
/// Egress: calls waiting for an answer, and bytes queued to the socket.
const EGRESS_REQUESTS: usize = 64;
const EGRESS_BYTES: usize = 32 * 1024 * 1024;
/// Bytes the other host may have left to read when more terminal output is
/// put on the link. Replies and events wait behind what's already there.
const TERMINAL_AHEAD_BYTES: usize = 64 * 1024;

/// A request's deadline when it names none, and the bounds on one it names.
pub(super) const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
pub(super) const MAX_TIMEOUT: Duration = Duration::from_secs(120);

pub(super) const BUSY: &str = "Too many requests are waiting; try again.";
pub(super) const WAITED: &str = "The request waited too long; try again.";

/// The host a request came from, taken from its authenticated link, never
/// from its params.
#[derive(Clone, Debug)]
pub struct PeerCaller {
    pub host_id: String,
    pub name: String,
    /// The link generation the request arrived on. Writes commit only
    /// while it is still current; see [`Peers::commit`]. What a request
    /// acquires (control, subscriptions) is attached only while it is
    /// current.
    pub generation: u64,
}

/// Why a call to another host didn't get an answer, or the answer was a
/// refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeerError {
    /// The call never left this host.
    NotConnected,
    Timeout,
    /// This host's own egress bound.
    Busy,
    /// The link closed before an answer came: the call may have run there.
    Closed,
    /// The other host's handler refused or failed, with the status it
    /// would give a local client.
    Remote {
        status: u16,
        message: String,
    },
}

impl PeerError {
    /// The error an owner's route answers with, by the status mapping.
    pub fn for_owner(self, name: &str) -> AppError {
        match self {
            Self::NotConnected | Self::Closed => {
                AppError::http(StatusCode::BAD_GATEWAY, self.message(name))
            }
            Self::Timeout => AppError::http(
                StatusCode::GATEWAY_TIMEOUT,
                format!("{name} did not answer in time."),
            ),
            Self::Busy => AppError::http(
                StatusCode::SERVICE_UNAVAILABLE,
                format!("Too many requests to {name} are waiting; try again."),
            ),
            Self::Remote { status, message } if (400..500).contains(&status) => AppError::http(
                StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
                message,
            ),
            Self::Remote { .. } => AppError::http(
                StatusCode::BAD_GATEWAY,
                format!("The request failed on {name}."),
            ),
        }
    }

    /// The same text, as a refusal an agent reads.
    pub fn for_agent(self, name: &str) -> AppError {
        AppError::refused(self.message(name))
    }

    pub fn message(&self, name: &str) -> String {
        match self {
            Self::NotConnected => format!("{name} is not connected."),
            // Clients read "Connection lost" as a request that may have worked.
            Self::Closed => format!(
                "Connection lost. {name} dropped before it answered. \
                 Check whether this worked before trying again."
            ),
            Self::Timeout => format!("{name} did not answer in time."),
            Self::Busy => format!("Too many requests to {name} are waiting; try again."),
            Self::Remote { status, message } if (400..500).contains(status) => message.clone(),
            Self::Remote { .. } => format!("The request failed on {name}."),
        }
    }
}

/// A paired host refused this one (its pairing was revoked, or it runs an
/// incompatible version), once per reason until it connects again.
/// `notifications::peer_refused` raises the owner's notice from it, as the
/// TypeScript server did: source `system`, kind `failure`, urgency
/// `normal`, title `Cannot connect to <name>`, body `reason`, dedupe key
/// `host-refused:<name>`.
#[derive(Clone, Debug)]
pub struct PeerRefused {
    pub host_id: String,
    pub name: String,
    pub reason: String,
}

use dial::Dialer;
use link::{Expected, Frame, Link, Reply};

#[derive(Default)]
struct Counts {
    requests: usize,
    bytes: usize,
}

#[derive(Default)]
struct Ingress {
    server: Counts,
    peers: HashMap<String, Counts>,
}

/// A request's place in the ingress bounds, given back on drop.
pub(super) struct Admission {
    inner: Arc<Inner>,
    host_id: String,
    bytes: usize,
}

impl Drop for Admission {
    fn drop(&mut self) {
        let mut ingress = lock(&self.inner.ingress);
        ingress.server.requests -= 1;
        ingress.server.bytes -= self.bytes;
        if let Some(peer) = ingress.peers.get_mut(&self.host_id) {
            peer.requests -= 1;
            peer.bytes -= self.bytes;
            if peer.requests == 0 {
                ingress.peers.remove(&self.host_id);
            }
        }
    }
}

#[derive(Default)]
struct State {
    links: HashMap<String, Arc<Link>>,
    dialers: HashMap<String, Arc<Dialer>>,
    status: HashMap<String, PeerLinkStatus>,
    /// The last refusal the owner was told of, per host.
    refusals: HashMap<String, String>,
    running: HashMap<String, Arc<Semaphore>>,
}

#[derive(Default)]
struct Inner {
    /// Unpairing, re-pairing and installing a link take it, so a link is
    /// never installed on a credential that was just revoked or replaced.
    fence: tokio::sync::Mutex<()>,
    codes: Codes,
    state: Mutex<State>,
    ingress: Mutex<Ingress>,
    generation: AtomicU64,
    stopping: AtomicBool,
    started: AtomicBool,
    messaging: crate::cross_host::State,
    relay: crate::relay::State,
    /// The tail of each process's ordered lane for `client.socket`, by host,
    /// generation and process: the next request waits for it to drop.
    lanes: Mutex<HashMap<LaneKey, watch::Receiver<()>>>,
}

/// The peer link service.
#[derive(Clone, Default)]
pub struct Peers {
    inner: Arc<Inner>,
}

impl Peers {
    pub fn codes(&self) -> &Codes {
        &self.inner.codes
    }

    /// The lock unpairing, re-pairing and link installation take.
    pub async fn fence(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.inner.fence.lock().await
    }

    /// Dials the outbound peers. Call once, inside the application's
    /// context, after migrations.
    pub async fn start(&self, app: &App) -> AppResult<()> {
        self.inner.relay.bind_app(app);
        hosts::identity(&app.db).await?;
        self.inner.started.store(true, Ordering::Relaxed);
        self.refresh(app).await;
        crate::cross_host::start(app).await
    }

    pub(crate) fn messaging(&self) -> &crate::cross_host::State {
        &self.inner.messaging
    }

    pub(crate) fn relay(&self) -> &crate::relay::State {
        &self.inner.relay
    }

    pub(crate) fn is_stopping(&self) -> bool {
        self.stopping()
    }

    /// Dials every outbound peer now, as when the pairing block lifts.
    pub fn wake_dialers(&self) {
        for dialer in lock(&self.inner.state).dialers.values() {
            dialer.wake.notify_one();
        }
    }

    /// Dials the host now rather than at the end of its backoff.
    pub fn wake_dialer(&self, host_id: &str) {
        if let Some(dialer) = lock(&self.inner.state).dialers.get(host_id) {
            dialer.wake.notify_one();
        }
    }

    /// Ends every link and dialer. Other hosts reconnect when this one
    /// returns.
    pub fn stop(&self) {
        self.inner.stopping.store(true, Ordering::Relaxed);
        let (links, dialers) = {
            let mut state = lock(&self.inner.state);
            (
                state
                    .links
                    .drain()
                    .map(|(_, link)| link)
                    .collect::<Vec<_>>(),
                state
                    .dialers
                    .drain()
                    .map(|(_, dialer)| dialer)
                    .collect::<Vec<_>>(),
            )
        };
        for link in links {
            link.terminate();
            self.release_relay(&link);
        }
        for dialer in dialers {
            if let Some(task) = lock(&dialer.task).take() {
                task.abort();
            }
        }
    }

    pub(super) fn stopping(&self) -> bool {
        self.inner.stopping.load(Ordering::Relaxed)
    }

    /// Dials outbound peers that aren't dialled yet and drops links to
    /// hosts that are no longer paired. Nothing happens while pairing is
    /// blocked.
    pub async fn refresh(&self, app: &App) {
        if let Err(error) = self.try_refresh(app).await {
            tracing::error!(%error, "refreshing peers failed");
        }
    }

    async fn try_refresh(&self, app: &App) -> AppResult<()> {
        if self.stopping()
            || !self.inner.started.load(Ordering::Relaxed)
            || pairing_blocked(app).await?.is_some()
        {
            return Ok(());
        }
        let fence = self.fence().await;
        let peers = hosts::peers(&app.db).await?;
        let paired = |host_id: &str| peers.iter().any(|peer| peer.host_id == host_id);
        let dialled = |host_id: &str| {
            peers
                .iter()
                .any(|peer| peer.host_id == host_id && peer.direction == PeerDirection::Outbound)
        };
        let mut start = Vec::new();
        let mut retire = Vec::new();
        let mut abort = Vec::new();
        {
            let mut state = lock(&self.inner.state);
            let gone: Vec<String> = state
                .links
                .keys()
                .filter(|host_id| !paired(host_id))
                .cloned()
                .collect();
            for host_id in gone {
                if let Some(link) = state.links.remove(&host_id) {
                    retire.push(link);
                }
            }
            let undialled: Vec<String> = state
                .dialers
                .keys()
                .filter(|host_id| !dialled(host_id))
                .cloned()
                .collect();
            for host_id in undialled {
                if let Some(dialer) = state.dialers.remove(&host_id)
                    && let Some(task) = lock(&dialer.task).take()
                {
                    abort.push(task);
                }
            }
            state.status.retain(|host_id, _| paired(host_id));
            for peer in &peers {
                if peer.direction == PeerDirection::Outbound
                    && !state.dialers.contains_key(&peer.host_id)
                {
                    let dialer = Arc::new(Dialer {
                        wake: Notify::new(),
                        task: Mutex::new(None),
                    });
                    state
                        .dialers
                        .insert(peer.host_id.clone(), Arc::clone(&dialer));
                    start.push((peer.host_id.clone(), dialer));
                }
            }
        }
        for link in retire {
            link.close(CLOSE_UNPAIRED, "Unpaired");
            self.release_relay(&link);
        }
        for task in abort {
            task.abort();
        }
        for (host_id, dialer) in start {
            let dial_app = app.clone();
            let task = tokio::spawn({
                let dialer = Arc::clone(&dialer);
                async move {
                    dial_app
                        .peers
                        .dial_loop(dial_app.clone(), host_id, dialer)
                        .await
                }
            });
            *lock(&dialer.task) = Some(task);
        }
        drop(fence);
        changed(app).await;
        Ok(())
    }

    /// The link state of each paired host, by ID.
    pub fn status(&self, host_id: &str, created_at: &str) -> PeerLinkStatus {
        lock(&self.inner.state)
            .status
            .get(host_id)
            .cloned()
            .unwrap_or_else(|| PeerLinkStatus {
                state: PeerLinkState::Offline,
                error: None,
                since: created_at.to_owned(),
            })
    }

    pub fn connected(&self, host_id: &str) -> bool {
        lock(&self.inner.state).links.contains_key(host_id)
    }

    /// Asks a connected peer to run one of its methods. `timeout` travels
    /// with the request, so the other host drops it unstarted when it
    /// waited too long.
    pub async fn request(
        &self,
        host_id: &str,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Reply {
        self.request_on(host_id, method, params, timeout)
            .await
            .map(|(reply, _)| reply)
    }

    /// [`Peers::request`], also giving the generation that answered, for
    /// a write that must commit only while it is current.
    pub async fn request_on(
        &self,
        host_id: &str,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<(Value, u64), PeerError> {
        self.request_inner(host_id, None, method, params, timeout)
            .await
    }

    /// [`Peers::request`] on generation `generation` only: if the host's
    /// link was replaced since, the request isn't sent.
    pub async fn request_via(
        &self,
        host_id: &str,
        generation: u64,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Reply {
        self.request_inner(host_id, Some(generation), method, params, timeout)
            .await
            .map(|(reply, _)| reply)
    }

    /// The generation of the host's open link, if it has one.
    pub fn generation(&self, host_id: &str) -> Option<u64> {
        lock(&self.inner.state)
            .links
            .get(host_id)
            .map(|link| link.generation)
    }

    async fn request_inner(
        &self,
        host_id: &str,
        generation: Option<u64>,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<(Value, u64), PeerError> {
        let Some(link) = lock(&self.inner.state).links.get(host_id).cloned() else {
            return Err(PeerError::NotConnected);
        };
        if generation.is_some_and(|generation| generation != link.generation) {
            return Err(PeerError::NotConnected);
        }
        let id = link.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (sender, receiver) = oneshot::channel();
        {
            let mut pending = lock(&link.pending);
            if pending.len() >= EGRESS_REQUESTS {
                return Err(PeerError::Busy);
            }
            pending.insert(id, sender);
        }
        // Frees the slot however the call ends, including when its caller
        // is cancelled and this future is dropped.
        let _slot = Slot {
            pending: Arc::clone(&link.pending),
            id,
        };
        let mut frame = json!({ "type": "request", "id": id, "method": method });
        if let Some(params) = params {
            frame["params"] = params;
        }
        frame["timeout_ms"] = json!(timeout.as_millis() as u64);
        if !link.send(frame.to_string()) {
            return Err(PeerError::NotConnected);
        }
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(reply)) => reply.map(|reply| (reply, link.generation)),
            Ok(Err(_)) => Err(PeerError::Closed),
            Err(_) => Err(PeerError::Timeout),
        }
    }

    /// Sends an event on the host's current generation, if it has one.
    pub fn emit(&self, host_id: &str, event: &str, payload: Option<Value>) -> bool {
        let Some(link) = lock(&self.inner.state).links.get(host_id).cloned() else {
            return false;
        };
        let mut frame = json!({ "type": "event", "event": event });
        if let Some(payload) = payload {
            frame["payload"] = payload;
        }
        link.send(frame.to_string())
    }

    /// Sends an event on one generation only: events are never sent on a
    /// generation they were not published for.
    pub fn emit_on(
        &self,
        host_id: &str,
        generation: u64,
        event: &str,
        payload: Option<Value>,
    ) -> bool {
        let Some(link) = lock(&self.inner.state).links.get(host_id).cloned() else {
            return false;
        };
        if link.generation != generation {
            return false;
        }
        let mut frame = json!({ "type": "event", "event": event });
        if let Some(payload) = payload {
            frame["payload"] = payload;
        }
        link.send(frame.to_string())
    }

    /// A binary frame on one generation only.
    pub fn emit_binary_on(&self, host_id: &str, generation: u64, frame: axum::body::Bytes) -> bool {
        let Some(link) = lock(&self.inner.state).links.get(host_id).cloned() else {
            return false;
        };
        link.generation == generation && link.send_binary(frame)
    }

    /// Resolves once the other host has nearly caught up on `generation`, or
    /// at once when that has closed.
    pub async fn caught_up(&self, host_id: &str, generation: u64) {
        let link = lock(&self.inner.state)
            .links
            .get(host_id)
            .filter(|link| link.generation == generation)
            .cloned();
        if let Some(link) = link {
            let queued = || link.buffered.load(Ordering::Relaxed);
            let _ = link
                .in_flight
                .clone()
                .wait_for(|in_flight| in_flight + queued() <= TERMINAL_AHEAD_BYTES)
                .await;
        }
    }

    /// Closes the host's link if `generation` is still current, as one that
    /// fell behind: it is redialled, and what it held here is released.
    pub fn fell_behind(&self, host_id: &str, generation: u64) {
        let link = lock(&self.inner.state)
            .links
            .get(host_id)
            .filter(|link| link.generation == generation)
            .cloned();
        if let Some(link) = link {
            tracing::warn!(host = %host_id, "a peer link fell behind; closing it");
            link.terminate();
        }
    }

    /// Resolves when `generation` of the host's link closes, or at once
    /// when it is no longer current.
    pub fn generation_closed(
        &self,
        host_id: &str,
        generation: u64,
    ) -> impl Future<Output = ()> + Send + 'static {
        let closed = lock(&self.inner.state)
            .links
            .get(host_id)
            .filter(|link| link.generation == generation)
            .map(|link| link.closed.subscribe());
        async move {
            if let Some(mut closed) = closed {
                until(&mut closed).await;
            }
        }
    }

    /// The hosts connected now.
    pub fn connected_hosts(&self) -> Vec<String> {
        lock(&self.inner.state).links.keys().cloned().collect()
    }

    /// Retires the host's installed generation: it closes with `code`, its
    /// pending calls fail and its waiting requests are dropped. Call under
    /// the fence after revoking or replacing a credential.
    pub fn retire(&self, host_id: &str, code: u16, reason: &str) {
        let link = lock(&self.inner.state).links.remove(host_id);
        if let Some(link) = link {
            link.close(code, reason);
            self.release_relay(&link);
        }
    }

    /// Retires the host's open generation after telling it `peer.unpaired`:
    /// the event and the close go on that one link, in order. Call under
    /// the fence after the unpair commits.
    pub fn retire_unpaired(&self, host_id: &str, reason: &str) {
        let link = lock(&self.inner.state).links.remove(host_id);
        if let Some(link) = link {
            // A small control frame, never refused for a full outbox: the
            // other host takes it the same way.
            let frame = json!({ "type": "event", "event": "peer.unpaired" }).to_string();
            let bytes = frame.len();
            link.buffered.fetch_add(bytes, Ordering::Relaxed);
            if link.outgoing.send(Outgoing::Text(frame, bytes)).is_err() {
                link.buffered.fetch_sub(bytes, Ordering::Relaxed);
            }
            link.close(CLOSE_UNPAIRED, reason);
            self.release_relay(&link);
        }
    }

    /// Takes the fence if `generation` is still the host's open link, so
    /// a write it guards can't land after an unpair or re-pair retired it.
    pub async fn commit(
        &self,
        host_id: &str,
        generation: u64,
    ) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        let fence = self.fence().await;
        let current = lock(&self.inner.state)
            .links
            .get(host_id)
            .is_some_and(|link| link.generation == generation && !*link.closed.borrow());
        current.then_some(fence)
    }

    fn is_current(&self, link: &Link) -> bool {
        lock(&self.inner.state)
            .links
            .get(&link.host_id)
            .is_some_and(|current| current.generation == link.generation)
    }

    pub(super) async fn set_status(
        &self,
        app: &App,
        host_id: &str,
        state: PeerLinkState,
        error: Option<String>,
    ) {
        {
            let mut current = lock(&self.inner.state);
            if current
                .status
                .get(host_id)
                .is_some_and(|status| status.state == state && status.error == error)
            {
                return;
            }
            current.status.insert(
                host_id.to_owned(),
                PeerLinkStatus {
                    state,
                    error,
                    since: now_iso(),
                },
            );
        }
        changed(app).await;
    }

    /// Tells the owner once per reason that a host refused this one.
    pub(super) async fn refused(&self, app: &App, host_id: &str, reason: &str) {
        {
            let mut state = lock(&self.inner.state);
            if state.refusals.get(host_id).map(String::as_str) == Some(reason) {
                return;
            }
            state.refusals.insert(host_id.to_owned(), reason.to_owned());
        }
        let name = match hosts::peer(&app.db, host_id).await {
            Ok(Some(peer)) => peer.name,
            _ => "a paired host".to_owned(),
        };
        events::dispatch(
            app,
            PeerRefused {
                host_id: host_id.to_owned(),
                name,
                reason: reason.to_owned(),
            },
        )
        .await;
    }

    /// Accepts a link another host opened with `grant`'s credential. The
    /// route has checked admission and the credential.
    pub async fn accept(
        &self,
        app: &App,
        socket: axum::extract::ws::WebSocket,
        grant: hosts::Grant,
    ) {
        let host_id = grant.host_id.clone();
        let end = self
            .serve(
                app,
                transport::split(socket, self.charges(&host_id)),
                Expected::Inbound(grant),
            )
            .await;
        // Inbound status stays in memory; only dials record `last_error`.
        if end.code == Some(CLOSE_INCOMPATIBLE) {
            let reason = incompatible_reason(&app.db, &host_id, end.peer_version).await;
            if !self.has_dialer(&host_id) {
                self.set_status(app, &host_id, PeerLinkState::Offline, Some(reason.clone()))
                    .await;
            }
            self.refused(app, &host_id, &reason).await;
        }
    }

    pub(super) fn has_dialer(&self, host_id: &str) -> bool {
        lock(&self.inner.state).dialers.contains_key(host_id)
    }

    fn release_relay(&self, link: &Link) {
        lock(&self.inner.lanes).retain(|(host_id, generation, _), _| {
            host_id != &link.host_id || *generation != link.generation
        });
        crate::relay::disconnected(self, &link.host_id, link.generation);
    }

    /// Handles one text frame from an installed link. False for a frame
    /// that doesn't parse, which closes the link.
    fn receive(&self, app: &App, link: &Arc<Link>, received: Received) -> bool {
        let Received { text, at, hold } = received;
        let Ok(frame) = serde_json::from_str::<Frame>(&text) else {
            return false;
        };
        drop(text);
        match frame {
            // The reader refuses a second hello before it gets here.
            Frame::Hello { .. } => return false,
            Frame::Request {
                id,
                method,
                params,
                timeout_ms,
            } => {
                let Hold::Ingress(admission) = hold else {
                    return false;
                };
                self.serve_request(
                    app,
                    link,
                    admission,
                    InboundRequest {
                        at,
                        id,
                        method,
                        params,
                        timeout_ms,
                    },
                );
            }
            Frame::Response { id, result, error } => {
                let Some(waiting) = lock(&link.pending).remove(&id) else {
                    return true;
                };
                let _ = waiting.send(match error {
                    Some(error) => Err(PeerError::Remote {
                        status: error.status,
                        message: error.message,
                    }),
                    None => Ok(result.unwrap_or(Value::Null)),
                });
            }
            Frame::Event { event, payload } => {
                if self.is_current(link) {
                    let event_app = app.clone();
                    let host_id = link.host_id.clone();
                    let generation = link.generation;
                    tokio::spawn(async move {
                        // Events count against the bounds until handled.
                        let _hold = hold;
                        if let Err(error) =
                            methods::event(&event_app, &host_id, generation, &event, payload).await
                        {
                            tracing::error!(%error, "handling peer event failed");
                        }
                    });
                }
            }
        }
        true
    }

    /// Runs a request admitted at receipt, once a running slot is free
    /// and before its deadline, counted from `req.at`.
    fn serve_request(
        &self,
        app: &App,
        link: &Arc<Link>,
        admission: Admission,
        req: InboundRequest,
    ) {
        let InboundRequest {
            at,
            id,
            method,
            params,
            timeout_ms,
        } = req;
        let Some(running) = lock(&self.inner.state).running.get(&link.host_id).cloned() else {
            link.respond(id, Err((503, BUSY.to_owned())));
            return;
        };
        let timeout = timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_TIMEOUT)
            .min(MAX_TIMEOUT);
        let deadline = at + timeout;
        // Socket operations for one process run in arrival order: each
        // waits for the one before it, before taking a running place, so a
        // lane can't hold every place while its head waits for one. An
        // interrupt has its own lane, as the local socket gives it.
        // A release must never overtake the matching peer subscription
        // while the first request is still looking up its caller.
        let lane = match method.as_str() {
            "client.socket" => params.as_ref().and_then(crate::relay::lane_key),
            "client.conversation" => params
                .as_ref()
                .and_then(|v| v["process_id"].as_str())
                .map(|id| format!("{id}\u{1f}membership")),
            _ => None,
        };
        let turn = lane.map(|lane| {
            let (done, next) = watch::channel(());
            let key = (link.host_id.clone(), link.generation, lane);
            let previous = lock(&self.inner.lanes).insert(key.clone(), next);
            (
                previous,
                LaneTail {
                    inner: Arc::clone(&self.inner),
                    key,
                    done,
                },
            )
        });
        let req_app = app.clone();
        let link = Arc::clone(link);
        tokio::spawn(async move {
            let _admission = admission;
            let mut closed = link.closed.subscribe();
            let (previous, _done) = match turn {
                Some((previous, done)) => (previous, Some(done)),
                None => (None, None),
            };
            if let Some(mut previous) = previous {
                tokio::select! {
                    _ = previous.changed() => {}
                    () = tokio::time::sleep_until(deadline) => {
                        link.respond(id, Err((503, WAITED.to_owned())));
                        // Refusing this request does not complete its
                        // predecessor. Keep the lane in order until it ends.
                        tokio::select! {
                            _ = previous.changed() => {}
                            () = until(&mut closed) => {}
                        }
                        return;
                    }
                    () = until(&mut closed) => return,
                }
            }
            let permit = tokio::select! {
                permit = running.acquire_owned() => match permit {
                    Ok(permit) => permit,
                    Err(_) => return,
                },
                () = tokio::time::sleep_until(deadline) => {
                    link.respond(id, Err((503, WAITED.to_owned())));
                    return;
                }
                () = until(&mut closed) => return,
            };
            // A request from a replaced generation never starts.
            if !req_app.peers.is_current(&link) {
                return;
            }
            if Instant::now() >= deadline {
                link.respond(id, Err((503, WAITED.to_owned())));
                return;
            }
            let caller = match hosts::peer(&req_app.db, &link.host_id).await {
                Ok(Some(peer)) => PeerCaller {
                    host_id: peer.host_id,
                    name: peer.name,
                    generation: link.generation,
                },
                Ok(None) => {
                    link.respond(id, Err((403, format!("Unknown peer method: {method}"))));
                    return;
                }
                Err(error) => {
                    link.respond(id, Err(shown(error)));
                    return;
                }
            };
            // The lookup awaited; look again before starting it.
            if !req_app.peers.is_current(&link) || *link.closed.borrow() {
                return;
            }
            if Instant::now() >= deadline {
                link.respond(id, Err((503, WAITED.to_owned())));
                return;
            }
            // Once started, a request runs to completion; its writes commit
            // only while its generation is current.
            let reply =
                methods::dispatch(&req_app, &caller, &method, params.unwrap_or(Value::Null))
                    .await
                    .map_err(shown);
            drop(permit);
            link.respond(id, reply);
        });
    }

    /// Charges one received frame to the host's link, for its transport.
    pub(super) fn charges(&self, host_id: &str) -> transport::Charge {
        let peers = self.clone();
        let host_id = host_id.to_owned();
        Arc::new(move |bytes| peers.admit(&host_id, bytes))
    }

    /// Counts a frame against the ingress bounds from its receipt until it
    /// is handled.
    fn admit(&self, host_id: &str, bytes: usize) -> Option<Admission> {
        let mut ingress = lock(&self.inner.ingress);
        let peer = ingress.peers.get(host_id);
        let (peer_requests, peer_bytes) = peer.map_or((0, 0), |peer| (peer.requests, peer.bytes));
        if peer_requests >= PEER_REQUESTS
            || peer_bytes + bytes > PEER_BYTES
            || ingress.server.requests >= SERVER_REQUESTS
            || ingress.server.bytes + bytes > SERVER_BYTES
        {
            return None;
        }
        ingress.server.requests += 1;
        ingress.server.bytes += bytes;
        let peer = ingress.peers.entry(host_id.to_owned()).or_default();
        peer.requests += 1;
        peer.bytes += bytes;
        Some(Admission {
            inner: Arc::clone(&self.inner),
            host_id: host_id.to_owned(),
            bytes,
        })
    }
}

pub(super) fn shown(error: AppError) -> (u16, String) {
    let status = error.status_code();
    if status.is_client_error() || status == StatusCode::SERVICE_UNAVAILABLE {
        (status.as_u16(), error.client_message())
    } else {
        tracing::error!(%error, "peer request failed");
        (500, "Server Error".to_owned())
    }
}

type LaneKey = (String, u64, String);

struct InboundRequest {
    at: Instant,
    id: u64,
    method: String,
    params: Option<Value>,
    timeout_ms: Option<u64>,
}

/// Closing the sender frees the next request. Only the current tail can
/// remove the lane, since a successor may already have joined it.
struct LaneTail {
    inner: Arc<Inner>,
    key: LaneKey,
    done: watch::Sender<()>,
}

impl Drop for LaneTail {
    fn drop(&mut self) {
        let mut lanes = lock(&self.inner.lanes);
        if lanes
            .get(&self.key)
            .is_some_and(|tail| tail.same_channel(&self.done.subscribe()))
        {
            lanes.remove(&self.key);
        }
    }
}

/// A call's place in its link's pending map, removed on drop.
struct Slot {
    pending: transport::Pending,
    id: u64,
}

impl Drop for Slot {
    fn drop(&mut self) {
        lock(&self.pending).remove(&self.id);
    }
}

pub(crate) async fn until(flag: &mut watch::Receiver<bool>) {
    let _ = flag.wait_for(|set| *set).await;
}

pub(super) async fn peer_name(db: &crate::database::Database, host_id: &str) -> String {
    match hosts::peer(db, host_id).await {
        Ok(Some(peer)) => peer.name,
        _ => "The host".to_owned(),
    }
}

/// Why a link to a host on another protocol version closed.
pub(super) async fn incompatible_reason(
    db: &crate::database::Database,
    host_id: &str,
    version: Option<f64>,
) -> String {
    match version {
        Some(version) if version < PROTOCOL_VERSION as f64 => {
            let name = peer_name(db, host_id).await;
            format!(
                "{name} runs an older Patterm (peer v{version}). Upgrade it; the pairing is kept."
            )
        }
        _ => "The hosts run incompatible Patterm versions. Update both.".to_owned(),
    }
}

/// Why this host may not pair or link, if it may not: a server other
/// tailnet users could reach must know its owner or have a password.
pub async fn pairing_blocked(app: &App) -> AppResult<Option<String>> {
    let host = crate::config::hostname(app.config.public_host());
    let tailnet = !matches!(host, "localhost" | "127.0.0.1" | "::1");
    Ok((tailnet && app.config.owner_login.is_none() && !app.access.password_set()).then(|| {
        "Pairing is off because this server accepts any tailnet user. Set a password in Settings › Remote access, or install the service with --owner-login (sets PATTERM_OWNER_LOGIN) and restart it.".to_owned()
    }))
}

pub(super) async fn changed(app: &App) {
    events::data_changed(app, &[ChangeTopic::Settings]).await;
}
