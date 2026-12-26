use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use patterm_protocol::hosts::PeerLinkState;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::time::Instant;

use super::transport::{self, Hold, Incoming, Outgoing, Transport};
use super::{
    BUSY, CLOSE_GRACE, CLOSE_INCOMPATIBLE, CLOSE_PROTOCOL, CLOSE_REPLACED, CLOSE_UNPAIRED,
    EGRESS_BYTES, HEARTBEAT, HELLO_TIMEOUT, MAX_MISSED_PINGS, PEER_RUNNING, PROTOCOL_VERSION,
    PeerError, Peers, hosts, lock, methods, pairing_blocked, until,
};
use crate::app::App;
use crate::error::AppResult;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub(super) enum Frame {
    Hello {
        protocol_version: f64,
        host_id: String,
        name: String,
    },
    Request {
        id: u64,
        method: String,
        #[serde(default)]
        params: Option<Value>,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    Response {
        id: u64,
        #[serde(default)]
        result: Option<Value>,
        #[serde(default)]
        error: Option<RemoteError>,
    },
    Event {
        event: String,
        #[serde(default)]
        payload: Option<Value>,
    },
}

#[derive(Deserialize)]
pub(super) struct RemoteError {
    pub(super) status: u16,
    pub(super) message: String,
}

pub(super) type Reply = Result<Value, PeerError>;

/// One installed link: a generation.
pub(super) struct Link {
    pub(super) host_id: String,
    pub(super) generation: u64,
    /// The host that opened the socket. When both dial, both keep the link
    /// the lower host ID opened.
    pub(super) dialed_by: String,
    pub(super) outgoing: mpsc::UnboundedSender<Outgoing>,
    pub(super) buffered: Arc<AtomicUsize>,
    pub(super) in_flight: watch::Receiver<usize>,
    pub(super) stop: watch::Sender<bool>,
    /// Set when the generation is retired or ends.
    pub(super) closed: watch::Sender<bool>,
    pub(super) pending: transport::Pending,
    pub(super) next_id: AtomicU64,
}

impl Link {
    /// Queues a text frame; past the egress bound the link closes instead.
    pub(super) fn send(&self, frame: String) -> bool {
        if *self.closed.borrow() {
            return false;
        }
        let bytes = frame.len();
        if self.buffered.fetch_add(bytes, Ordering::Relaxed) + bytes > EGRESS_BYTES {
            self.buffered.fetch_sub(bytes, Ordering::Relaxed);
            tracing::warn!(host = %self.host_id, "a peer link fell behind; closing it");
            self.terminate();
            return false;
        }
        if self.outgoing.send(Outgoing::Text(frame, bytes)).is_err() {
            self.buffered.fetch_sub(bytes, Ordering::Relaxed);
            return false;
        }
        true
    }

    /// Queues a binary frame under the same egress bound as text.
    pub(super) fn send_binary(&self, frame: axum::body::Bytes) -> bool {
        if *self.closed.borrow() {
            return false;
        }
        let bytes = frame.len();
        if self.buffered.fetch_add(bytes, Ordering::Relaxed) + bytes > EGRESS_BYTES {
            self.buffered.fetch_sub(bytes, Ordering::Relaxed);
            tracing::warn!(host = %self.host_id, "a peer link fell behind; closing it");
            self.terminate();
            return false;
        }
        if self.outgoing.send(Outgoing::Binary(frame)).is_err() {
            self.buffered.fetch_sub(bytes, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub(super) fn close(&self, code: u16, reason: &str) {
        let _ = self.outgoing.send(Outgoing::Close(code, reason.to_owned()));
        self.end();
    }

    pub(super) fn terminate(&self) {
        let _ = self.stop.send(true);
        self.end();
    }

    /// Marks the generation closed and fails its own pending calls.
    pub(super) fn end(&self) {
        self.closed.send_replace(true);
        let pending: Vec<_> = lock(&self.pending).drain().collect();
        for (_, waiting) in pending {
            let _ = waiting.send(Err(PeerError::Closed));
        }
    }

    pub(super) fn respond(&self, id: u64, reply: Result<Value, (u16, String)>) {
        let frame = match reply {
            Ok(result) => json!({ "type": "response", "id": id, "result": result }),
            Err((status, message)) => json!({
                "type": "response",
                "id": id,
                "error": { "status": status, "message": message },
            }),
        };
        self.send(frame.to_string());
    }
}

/// What the other end of a socket must turn out to be.
pub(super) enum Expected {
    /// Another host dialled with this grant's credential.
    Inbound(hosts::Grant),
    /// This host dialled the row whose sealed credential is `sealed`.
    Outbound { host_id: String, sealed: Vec<u8> },
}

impl Expected {
    pub(super) fn host_id(&self) -> &str {
        match self {
            Self::Inbound(grant) => &grant.host_id,
            Self::Outbound { host_id, .. } => host_id,
        }
    }
}

/// How a link ended.
#[derive(Debug, Default)]
pub(super) struct LinkEnd {
    pub(super) code: Option<u16>,
    pub(super) reason: String,
    pub(super) installed: bool,
    /// The version the other host's hello named, if one arrived.
    pub(super) peer_version: Option<f64>,
}

impl Peers {
    /// Exchanges hellos, installs the link under the fence, then serves
    /// frames until the socket closes.
    pub(super) async fn serve(
        &self,
        app: &App,
        mut transport: Transport,
        expected: Expected,
    ) -> LinkEnd {
        let mut end = LinkEnd::default();
        let me = match hosts::identity(&app.db).await {
            Ok(me) => me,
            Err(error) => {
                tracing::error!(%error, "reading host identity failed");
                return finish(transport, CLOSE_PROTOCOL, "Server error", end).await;
            }
        };
        let hello = json!({
            "type": "hello",
            "protocol_version": PROTOCOL_VERSION,
            "host_id": me.host_id,
            "name": me.name,
        })
        .to_string();
        let bytes = hello.len();
        transport.buffered.fetch_add(bytes, Ordering::Relaxed);
        let _ = transport.outgoing.send(Outgoing::Text(hello, bytes));
        let deadline = tokio::time::sleep(HELLO_TIMEOUT);
        tokio::pin!(deadline);
        let (version, host_id, name) = loop {
            let incoming = tokio::select! {
                () = &mut deadline => {
                    return finish(transport, CLOSE_PROTOCOL, "No hello", end).await;
                }
                incoming = transport.incoming.recv() => incoming,
            };
            match incoming {
                None | Some(Incoming::Closed(None)) => return end,
                Some(Incoming::Closed(Some((code, reason)))) => {
                    end.code = Some(code);
                    end.reason = reason;
                    return end;
                }
                Some(Incoming::Pong) => {}
                Some(Incoming::Binary(..)) => {
                    return finish(transport, CLOSE_PROTOCOL, "Expected hello", end).await;
                }
                Some(Incoming::Refused(_) | Incoming::Invalid) => {
                    return finish(transport, CLOSE_PROTOCOL, "Expected hello", end).await;
                }
                Some(Incoming::Text(received)) => {
                    match serde_json::from_str::<Frame>(&received.text) {
                        Ok(Frame::Hello {
                            protocol_version,
                            host_id,
                            name,
                        }) => break (protocol_version, host_id, name),
                        Ok(_) => {
                            return finish(transport, CLOSE_PROTOCOL, "Expected hello", end).await;
                        }
                        Err(_) => {
                            return finish(transport, CLOSE_PROTOCOL, "Invalid frame", end).await;
                        }
                    }
                }
            }
        };
        end.peer_version = Some(version);
        if version != PROTOCOL_VERSION as f64 {
            return finish(
                transport,
                CLOSE_INCOMPATIBLE,
                "Incompatible Patterm version",
                end,
            )
            .await;
        }
        if host_id != expected.host_id() {
            return finish(transport, CLOSE_UNPAIRED, "Not paired", end).await;
        }
        let Some(link) = self.install(app, &transport, &expected, &me.host_id).await else {
            return finish(transport, CLOSE_UNPAIRED, "Unpaired", end).await;
        };
        let link = match link {
            Installed::Link(link) => link,
            Installed::Lost => {
                return finish(transport, CLOSE_REPLACED, "Replaced", end).await;
            }
            Installed::Blocked => {
                return finish(transport, CLOSE_PROTOCOL, "Pairing is off", end).await;
            }
        };
        end.installed = true;
        self.connected_now(app, &link, &name).await;

        let mut closed = link.closed.subscribe();
        let mut heartbeat = tokio::time::interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
        // After a scheduler stall, a burst of overdue ticks could count as
        // missed pings before their pongs had a chance.
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut missed = 0;
        let mut timed_out = false;
        loop {
            tokio::select! {
                _ = heartbeat.tick() => {
                    if missed == MAX_MISSED_PINGS {
                        timed_out = true;
                        link.terminate();
                        break;
                    }
                    missed += 1;
                    let _ = link.outgoing.send(Outgoing::Ping);
                }
                () = until(&mut closed) => {
                    // Retired: its close frame is queued; wait for the reply.
                    let grace = tokio::time::sleep(CLOSE_GRACE);
                    tokio::pin!(grace);
                    loop {
                        tokio::select! {
                            () = &mut grace => break,
                            incoming = transport.incoming.recv() => match incoming {
                                None | Some(Incoming::Closed(_)) => break,
                                Some(_) => {}
                            },
                        }
                    }
                    break;
                }
                incoming = transport.incoming.recv() => match incoming {
                    None | Some(Incoming::Closed(None)) => break,
                    Some(Incoming::Closed(Some((code, reason)))) => {
                        end.code = Some(code);
                        end.reason = reason;
                        break;
                    }
                    Some(Incoming::Pong) => missed = 0,
                    // A terminal frame (Part B), charged until handled.
                    Some(Incoming::Binary(frame, _admission)) => {
                        if self.is_current(&link) {
                            crate::relay::receive_frame(self, &link.host_id, link.generation, frame);
                        }
                    }
                    Some(Incoming::Refused(id)) => link.respond(id, Err((503, BUSY.to_owned()))),
                    Some(Incoming::Invalid) => {
                        end.code = Some(CLOSE_PROTOCOL);
                        end.reason = "Invalid frame".to_owned();
                        link.close(CLOSE_PROTOCOL, "Invalid frame");
                    }
                    // Unpairing commits before anything after it on this
                    // socket, such as the close that follows it, is read.
                    Some(Incoming::Text(received)) if matches!(received.hold, Hold::Control) => {
                        if let Err(error) = unpaired(app.clone(), &link).await {
                            tracing::error!(%error, "handling peer.unpaired failed");
                        }
                    }
                    Some(Incoming::Text(received)) => {
                        if !self.receive(app, &link, received) {
                            end.code = Some(CLOSE_PROTOCOL);
                            end.reason = "Invalid frame".to_owned();
                            link.close(CLOSE_PROTOCOL, "Invalid frame");
                        }
                    }
                },
            }
        }
        if self.is_current(&link) && !self.stopping() {
            tracing::warn!(host = %link.host_id, generation = link.generation,
                code = ?end.code, timed_out, "paired transport closed");
        }
        let _ = transport.stop.send(true);
        self.uninstall(app, &link).await;
        end
    }

    /// Re-checks under the fence that the grant or the dialled row is
    /// still current, then installs the link, keeping the one the lower
    /// host ID opened when both hosts dialled.
    async fn install(
        &self,
        app: &App,
        transport: &Transport,
        expected: &Expected,
        own_host_id: &str,
    ) -> Option<Installed> {
        let _fence = self.fence().await;
        let current = match expected {
            Expected::Inbound(grant) => hosts::grant_current(&app.db, &grant.grant_id).await,
            Expected::Outbound { host_id, sealed } => hosts::sealed_credential(&app.db, host_id)
                .await
                .map(|stored| stored.as_deref() == Some(sealed.as_slice())),
        };
        match current {
            Ok(true) => {}
            Ok(false) => return None,
            Err(error) => {
                tracing::error!(%error, "verifying peer credential failed");
                return None;
            }
        }
        if self.stopping() {
            return None;
        }
        // The password may have been removed since the upgrade was admitted.
        match pairing_blocked(app).await {
            Ok(None) => {}
            Ok(Some(_)) => return Some(Installed::Blocked),
            Err(error) => {
                tracing::error!(%error, "pairing admission check failed");
                return None;
            }
        }
        let host_id = expected.host_id().to_owned();
        let dialed_by = match expected {
            Expected::Inbound(_) => host_id.clone(),
            Expected::Outbound { .. } => own_host_id.to_owned(),
        };
        let mut state = lock(&self.inner.state);
        if let Some(existing) = state.links.get(&host_id)
            && existing.dialed_by != dialed_by
            && existing.dialed_by < dialed_by
        {
            return Some(Installed::Lost);
        }
        let link = Arc::new(Link {
            host_id: host_id.clone(),
            generation: self.inner.generation.fetch_add(1, Ordering::Relaxed) + 1,
            dialed_by,
            outgoing: transport.outgoing.clone(),
            buffered: Arc::clone(&transport.buffered),
            in_flight: transport.in_flight.clone(),
            stop: transport.stop.clone(),
            closed: watch::channel(false).0,
            pending: Arc::clone(&transport.pending),
            next_id: AtomicU64::new(0),
        });
        let replaced = state.links.insert(host_id.clone(), Arc::clone(&link));
        state.refusals.remove(&host_id);
        state
            .running
            .entry(host_id)
            .or_insert_with(|| Arc::new(Semaphore::new(PEER_RUNNING)));
        drop(state);
        if let Some(replaced) = replaced {
            replaced.close(CLOSE_REPLACED, "Replaced");
            self.release_relay(&replaced);
        }
        Some(Installed::Link(link))
    }

    /// Records the hello's name and publishes the link, unless it was
    /// retired since it was installed.
    async fn connected_now(&self, app: &App, link: &Arc<Link>, name: &str) {
        let Some(_fence) = self.commit(&link.host_id, link.generation).await else {
            return;
        };
        if let Err(error) = hosts::update_peer_name(&app.db, &link.host_id, name).await {
            tracing::error!(%error, "updating peer name failed");
        }
        if let Err(error) = hosts::record_connection(&app.db, &link.host_id, None).await {
            tracing::error!(%error, "recording peer connection failed");
        }
        self.set_status(app, &link.host_id, PeerLinkState::Connected, None)
            .await;
        crate::cross_host::wake(app, &link.host_id);
        match hosts::peer(&app.db, &link.host_id).await {
            Ok(Some(peer)) => {
                crate::relay::connected(app, &link.host_id, &peer.name, link.generation);
            }
            Ok(None) => {}
            Err(error) => tracing::error!(%error, "reading connected peer failed"),
        }
    }

    async fn uninstall(&self, app: &App, link: &Arc<Link>) {
        let fence = self.fence().await;
        let current = {
            let mut state = lock(&self.inner.state);
            let current = state
                .links
                .get(&link.host_id)
                .is_some_and(|installed| installed.generation == link.generation);
            if current {
                state.links.remove(&link.host_id);
            }
            current
        };
        link.end();
        self.release_relay(link);
        drop(fence);
        if current && !self.has_dialer(&link.host_id) {
            self.set_status(app, &link.host_id, PeerLinkState::Offline, None)
                .await;
        }
    }
}

enum Installed {
    Link(Arc<Link>),
    /// Pairing became blocked after the socket was admitted.
    Blocked,
    /// A link the lower host ID opened is already installed.
    Lost,
}

pub(super) fn unpaired(
    app: App,
    link: &Link,
) -> futures_util::future::BoxFuture<'static, AppResult<()>> {
    let host_id = link.host_id.clone();
    let generation = link.generation;
    Box::pin(async move { methods::event(&app, &host_id, generation, "peer.unpaired", None).await })
}

/// Closes a link that never installed, giving the close frame a moment.
pub(super) async fn finish(
    mut transport: Transport,
    code: u16,
    reason: &str,
    mut end: LinkEnd,
) -> LinkEnd {
    end.code = Some(code);
    end.reason = reason.to_owned();
    let _ = transport
        .outgoing
        .send(Outgoing::Close(code, reason.to_owned()));
    let _ = tokio::time::timeout(CLOSE_GRACE, async {
        while let Some(incoming) = transport.incoming.recv().await {
            if matches!(incoming, Incoming::Closed(_)) {
                break;
            }
        }
    })
    .await;
    let _ = transport.stop.send(true);
    end
}
