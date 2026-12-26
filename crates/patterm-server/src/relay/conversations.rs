//! A paired host's Integrated conversations, subscribed from here.
//!
//! The executing host runs `patterm:agent:subscribe` as this host's peer
//! client, so its conversation events reach that client and cross the link
//! as `conversation.event`. This host passes them on to its own subscribers
//! with qualified IDs. Subscriptions and control are bound to the link
//! generation: a reconnect subscribes again and asks each pane to re-read
//! its snapshot; nothing is replayed.

use std::collections::VecDeque;

use serde_json::{Value, json};

use patterm_protocol::agents::ConversationEvents;
use patterm_protocol::socket::ServerEvent;

use super::{RELAY_TIMEOUT, current_name};
use crate::agents::PeerWindow;
use crate::app::App;
use crate::error::AppResult;
use crate::pairing::Peers;

/// Paired hosts' windows by host ID and raw process ID, oldest first.
/// They are keyed by the host's ID, which a rename or a project link
/// never changes, and kept raw: they are qualified again on every use.
pub(super) type Windows = std::collections::VecDeque<(String, String, PeerWindow)>;

const WINDOWS: usize = 16;
const WINDOW_BYTES: usize = 32 * 1024 * 1024;

/// The window this host last rebuilt for a paired host's process.
pub(super) fn window(peers: &Peers, host_id: &str, raw: &str) -> Option<PeerWindow> {
    peers
        .relay()
        .lock()
        .peer_windows
        .iter()
        .find(|(host, process, _)| host == host_id && process == raw)
        .map(|(_, _, window)| window.clone())
}

/// Keeps `window` as the base for the process's next read, or forgets it,
/// only while its host is connected. Replies use
/// [`keep_window_on`], fenced on their own link generation.
#[cfg(test)]
pub(super) fn keep_window(peers: &Peers, host_id: &str, raw: &str, window: Option<PeerWindow>) {
    keep_window_where(peers, host_id, raw, window, |inner| {
        inner.connected.contains_key(host_id)
    });
}

/// [`keep_window`] for a reply on `generation`: one that lands after its
/// link closed, such as during an unpair, changes nothing.
pub(super) fn keep_window_on(
    peers: &Peers,
    host_id: &str,
    generation: u64,
    raw: &str,
    window: Option<PeerWindow>,
) {
    keep_window_where(peers, host_id, raw, window, |inner| {
        inner.current(host_id, generation)
    });
}

fn keep_window_where(
    peers: &Peers,
    host_id: &str,
    raw: &str,
    window: Option<PeerWindow>,
    current: impl FnOnce(&super::Inner) -> bool,
) {
    let mut inner = peers.relay().lock();
    // A reply from a closed link neither keeps nor forgets: its successor's
    // base, or an unpair's purge, stands.
    if !current(&inner) {
        return;
    }
    let windows = &mut inner.peer_windows;
    windows.retain(|(host, process, _)| host != host_id || process != raw);
    let Some(window) = window else {
        return;
    };
    windows.push_back((host_id.to_owned(), raw.to_owned(), window));
    while windows.len() > WINDOWS
        || windows.iter().map(|(_, _, w)| w.bytes).sum::<usize>() > WINDOW_BYTES
    {
        windows.pop_front();
    }
}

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

/// One browser here leaves a paired host's conversation. Local membership
/// goes first, even while the link is down, so a reconnect cannot restore
/// the subscription or its control. Returns whether this was the last local
/// viewer, which is when the owning host is told too.
pub fn leave(peers: &Peers, client: crate::socket::ClientId, process_id: &str) -> bool {
    let Some(sockets) = peers.relay().sockets().cloned() else {
        return forget(peers, process_id);
    };
    sockets.unsubscribe(client, process_id);
    if sockets.subscribed(process_id) {
        return false;
    }
    forget(peers, process_id)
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

/// A reconnect list and a last-viewer callback are observations, not
/// instructions. Check actual membership after gaining the same turn as a
/// browser join or leave. Keep the turn through the peer acknowledgement.
async fn deferred_turn(
    peers: &Peers,
    host_id: &str,
    generation: u64,
    name: &str,
    raw: &str,
    watching: bool,
) -> Option<tokio::sync::OwnedMutexGuard<()>> {
    let turn = super::terminals::subscription_gate(peers, host_id, raw)
        .lock_owned()
        .await;
    let qualified = format!("{name}:{raw}");
    let sockets = peers.relay().sockets()?;
    if sockets.subscribed(&qualified) != watching {
        return None;
    }
    let mut inner = peers.relay().lock();
    if inner.name_on(host_id, generation) != Some(name) || !inner.conversations.contains(&qualified)
    {
        return None;
    }
    if !watching {
        inner.conversations.remove(&qualified);
        inner.conversation_regrant.remove(&qualified);
    }
    Some(turn)
}

/// A new generation was installed: subscribe again to the conversations
/// this host still shows, restore control and ask each pane to re-read.
pub async fn reconnected(peers: &Peers, host_id: &str, generation: u64, name: &str) {
    let Some(sockets) = peers.relay().sockets().cloned() else {
        return;
    };
    let prefix = format!("{name}:");
    let mut waiting: VecDeque<String> = sockets
        .subscribed_with_prefix(&prefix)
        .into_iter()
        .map(|(process_id, _)| process_id)
        .filter(|process_id| is(peers, process_id))
        .collect();
    while let Some(process_id) = waiting.pop_front() {
        let raw = process_id
            .strip_prefix(&prefix)
            .unwrap_or(&process_id)
            .to_owned();
        let Some(turn) = deferred_turn(peers, host_id, generation, name, &raw, true).await else {
            continue;
        };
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
                if !sockets.subscribed(&process_id) || !is(peers, &process_id) {
                    continue;
                }
                let previous = {
                    let mut inner = peers.relay().lock();
                    if inner.name_on(host_id, generation) != Some(name) {
                        return;
                    }
                    inner.conversation_regrant.remove(&process_id)
                };
                let current = || current_name(peers, host_id, generation, name);
                sockets.remote_conversation_control(
                    &process_id,
                    generation,
                    &reply,
                    previous,
                    false,
                    current,
                );
                resync(&sockets, &process_id);
            }
            Err(error) => {
                tracing::debug!(
                    process_id,
                    ?error,
                    "a paired host's conversation could not be subscribed again"
                );
                if super::worth_repeating(&error) {
                    drop(turn);
                    waiting.push_back(process_id);
                    tokio::time::sleep(super::REPEAT_AFTER).await;
                }
            }
        }
    }
}

/// The last browser here stopped watching a paired host's conversation:
/// stop the subscription there, if the link is still up.
pub fn released(peers: &Peers, released: Vec<String>) -> Vec<String> {
    let mut terminals = Vec::new();
    let mut targets = Vec::new();
    let Some(sockets) = peers.relay().sockets() else {
        return released;
    };
    for qualified in released {
        sockets.if_unsubscribed(&qualified, || {
            let mut inner = peers.relay().lock();
            if !inner.conversations.contains(&qualified) {
                terminals.push(qualified.clone());
                return;
            }
            let Some((name, raw)) = qualified.split_once(':') else {
                return;
            };
            if let Some((host, (_, generation))) = inner
                .connected
                .iter()
                .find(|(_, (current, _))| current == name)
            {
                targets.push((host.clone(), *generation, name.to_owned(), raw.to_owned()));
            } else {
                inner.conversations.remove(&qualified);
                inner.conversation_regrant.remove(&qualified);
            }
        });
    }
    if !targets.is_empty() {
        let peers = peers.clone();
        tokio::spawn(async move {
            for (host_id, generation, name, process_id) in targets {
                let Some(_turn) =
                    deferred_turn(&peers, &host_id, generation, &name, &process_id, false).await
                else {
                    continue;
                };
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
    let current = || current_name(peers, host_id, generation, &name);
    let previous = peers
        .relay()
        .lock()
        .conversation_regrant
        .remove(&process_id);
    sockets.remote_conversation_control(&process_id, generation, payload, previous, false, current);
    true
}

/// One batch from the paired host, with its IDs qualified for this host.
pub async fn event(
    app: &App,
    host_id: &str,
    generation: u64,
    payload: Option<Value>,
) -> AppResult<()> {
    let peers = &app.peers;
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
    let names = super::names(app).await?;
    let view = super::view(&app.db, &name, host_id, &names.me).await?;
    let Ok(events) =
        serde_json::from_value::<ConversationEvents>(view.qualify_integrated_events(payload))
    else {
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

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test fixtures must succeed")]
mod tests {
    use super::*;
    use crate::socket::{Operations, Sockets};

    #[tokio::test]
    async fn stale_release_and_restore_recheck_membership_after_waiting() {
        let peers = Peers::default();
        let sockets = Sockets::new(Operations::default());
        crate::relay::start(&peers, sockets.clone(), axum::Router::new());
        peers
            .relay()
            .lock()
            .connected
            .insert("host".into(), ("remote".into(), 1));
        let id = "remote:process_1";
        let gate = super::super::terminals::subscription_gate(&peers, "host", "process_1");
        let (viewer, _inbox) = sockets.connect_peer();
        remember(&peers, id);
        let turn = gate.lock().await;
        let mut release = Box::pin(deferred_turn(
            &peers,
            "host",
            1,
            "remote",
            "process_1",
            false,
        ));
        assert!(futures_util::poll!(&mut release).is_pending());
        sockets.subscribe_remote(viewer, id, || true).unwrap();
        remember(&peers, id);
        drop(turn);
        assert!(release.await.is_none());
        assert!(is(&peers, id));
        let turn = gate.lock().await;
        let mut restore = Box::pin(deferred_turn(
            &peers,
            "host",
            1,
            "remote",
            "process_1",
            true,
        ));
        assert!(futures_util::poll!(&mut restore).is_pending());
        assert!(leave(&peers, viewer, id));
        drop(turn);
        assert!(restore.await.is_none());
        assert!(!is(&peers, id));
    }

    // With no link, leaving still clears local membership. Two read-only
    // observers are what the owning host granted; leaving must not invent
    // control for the one that stays.
    #[test]
    fn leaving_offline_clears_membership_without_granting_control() {
        let peers = Peers::default();
        let sockets = Sockets::new(Operations::default());
        crate::relay::start(&peers, sockets.clone(), axum::Router::new());
        let process_id = "workstation:process_7";
        let (first, _first_inbox) = sockets.connect_peer();
        let (second, _second_inbox) = sockets.connect_peer();
        assert!(
            sockets
                .subscribe_remote(first, process_id, || true)
                .expect("subscribed")
        );
        remember(&peers, process_id);
        sockets
            .subscribe_remote(second, process_id, || true)
            .expect("subscribed");

        assert!(
            !leave(&peers, first, process_id),
            "the second viewer remains"
        );
        assert!(is(&peers, process_id));
        assert!(released(&peers, vec![process_id.to_owned()]).is_empty());
        assert!(
            is(&peers, process_id),
            "an earlier disconnect cannot forget the offline viewer"
        );
        assert!(
            sockets.controller(process_id).is_none(),
            "leaving never grants control locally"
        );
        assert!(leave(&peers, second, process_id), "the last viewer left");
        assert!(!is(&peers, process_id));
        assert!(!sockets.subscribed(process_id));
    }

    /// Two real servers paired through an in-process TCP shaper, with a
    /// scripted harness host behind the owning one. A browser on the viewing
    /// host subscribes to the paired thread cold (no base on either host), as
    /// a new browser on a viewing host that holds a base, unchanged, after
    /// appended rows and after extended text, and receives live events.
    /// Unchanged revisits must move under 1 KiB from owner to viewer. Then the link
    /// is cut during a held send and restored. Every reply is rebuilt from the
    /// browser's cache and must hash to its receipt; no input or event may be
    /// delivered twice. `PATTERM_PAIRED_SAMPLES=n` runs five network profiles
    /// with `n` samples each and prints `PAIRED_WIRE` JSON lines.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn paired_subscriptions_converge_over_a_shaped_link_without_replay() {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
        use std::sync::{Arc, Mutex as Locked};
        use std::time::{Duration, Instant};

        use base64::Engine as _;
        use futures_util::{SinkExt as _, StreamExt as _};
        use patterm_protocol::agents::{AgentConversation, AgentSubscribed};
        use patterm_protocol::conversation::{
            Change, DeliveryStatus, Event, Message, MessageKind, Role, Snapshot,
        };
        use patterm_protocol::harness_host::EventBatch;
        use sha2::Digest as _;
        use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _};
        use tokio_tungstenite::tungstenite::Message as Ws;

        #[derive(Clone, Copy, Debug)]
        struct Profile {
            name: &'static str,
            rtt_ms: u64,
            kbit: u64,
            loss: f64,
        }

        // An in-process stand-in for the network between the two hosts. Each
        // direction has a bottleneck, half the round trip, in-order delivery
        // and a retransmission timeout for every chunk with a lost segment.
        struct Shaper {
            profile: Locked<Profile>,
            up: AtomicBool,
            to_owner: AtomicU64,
            to_viewer: AtomicU64,
            retransmits: AtomicU64,
            seed: AtomicU64,
            cut: tokio::sync::watch::Sender<u64>,
        }
        impl Shaper {
            fn chance(&self) -> f64 {
                let next = self
                    .seed
                    .fetch_add(0x9E37_79B9_7F4A_7C15, SeqCst)
                    .wrapping_add(0x9E37_79B9_7F4A_7C15);
                let mut z = next;
                z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
            }
            fn bytes(&self) -> (u64, u64) {
                (self.to_owner.load(SeqCst), self.to_viewer.load(SeqCst))
            }
        }
        async fn pipe(
            shaper: Arc<Shaper>,
            mut read: tokio::net::tcp::OwnedReadHalf,
            mut write: tokio::net::tcp::OwnedWriteHalf,
            to_owner: bool,
            mut cut: tokio::sync::watch::Receiver<u64>,
        ) {
            let (queue, mut queued) =
                tokio::sync::mpsc::unbounded_channel::<(tokio::time::Instant, Vec<u8>)>();
            let writer = tokio::spawn(async move {
                while let Some((at, chunk)) = queued.recv().await {
                    tokio::time::sleep_until(at).await;
                    if write.write_all(&chunk).await.is_err() {
                        return;
                    }
                }
            });
            let mut buffer = vec![0u8; 64 * 1024];
            let mut free = tokio::time::Instant::now();
            let mut last = free;
            loop {
                let read = tokio::select! {
                    read = read.read(&mut buffer) => read,
                    _ = cut.changed() => {
                        writer.abort();
                        return;
                    }
                };
                let n = match read {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let profile = *shaper.profile.lock().expect("lock");
                let counter = if to_owner {
                    &shaper.to_owner
                } else {
                    &shaper.to_viewer
                };
                counter.fetch_add(n as u64, SeqCst);
                let now = tokio::time::Instant::now();
                free = free.max(now) + Duration::from_micros(n as u64 * 8000 / profile.kbit.max(1));
                let mut at = free + Duration::from_micros(profile.rtt_ms * 500);
                let lost = (0..n.div_ceil(1460))
                    .filter(|_| shaper.chance() < profile.loss)
                    .count();
                if lost > 0 {
                    shaper.retransmits.fetch_add(lost as u64, SeqCst);
                    at += Duration::from_millis(200.max(profile.rtt_ms * 2));
                }
                at = at.max(last);
                last = at;
                let _ = queue.send((at, buffer[..n].to_vec()));
            }
            drop(queue);
            let _ = writer.await;
        }

        // The owning host's harness host: one session whose snapshot the
        // test edits, answering reads with receipts and streaming events.
        struct Fake {
            state: Locked<Snapshot>,
            writer: tokio::sync::Mutex<Option<tokio::net::unix::OwnedWriteHalf>>,
            reads: AtomicU64,
            unchanged: AtomicU64,
            prompts: Locked<Vec<String>>,
            hold: Locked<Option<tokio::sync::oneshot::Receiver<()>>>,
            seen: Locked<Option<tokio::sync::oneshot::Sender<()>>>,
        }
        const EPOCH: &str = "epoch_paired";
        const SESSION: &str = "session_paired";
        async fn send_frame(fake: &Fake, kind: u8, payload: &[u8]) {
            let mut frame = Vec::with_capacity(payload.len() + 5);
            frame.extend_from_slice(&(payload.len() as u32 + 1).to_le_bytes());
            frame.push(kind);
            frame.extend_from_slice(payload);
            if let Some(writer) = fake.writer.lock().await.as_mut() {
                writer.write_all(&frame).await.expect("host frame");
            }
        }
        async fn answer(fake: Arc<Fake>, request: serde_json::Value) {
            let params = &request["params"];
            let result = match request["method"].as_str().unwrap_or_default() {
                "harness.snapshot" => {
                    fake.reads.fetch_add(1, SeqCst);
                    let snapshot = fake.state.lock().expect("lock").clone();
                    let receipt = format!("{EPOCH}:{}", snapshot.revision);
                    if params["known"].as_str() == Some(receipt.as_str()) {
                        fake.unchanged.fetch_add(1, SeqCst);
                        json!({ "unchanged": receipt })
                    } else {
                        json!({ "epoch": EPOCH, "snapshot": snapshot, "receipt": receipt })
                    }
                }
                "harness.subscribe" => {
                    let snapshot = fake.state.lock().expect("lock").clone();
                    json!({ "epoch": EPOCH, "snapshot": snapshot })
                }
                "harness.command" => {
                    let command = &params["command"];
                    if matches!(command["op"].as_str(), Some("prompt" | "focus_prompt")) {
                        fake.prompts
                            .lock()
                            .expect("lock")
                            .push(command["text"].as_str().unwrap_or_default().to_owned());
                        if let Some(seen) = fake.seen.lock().expect("lock").take() {
                            let _ = seen.send(());
                        }
                        let hold = fake.hold.lock().expect("lock").take();
                        if let Some(hold) = hold {
                            let _ = hold.await;
                        }
                        json!({ "delivery": "accepted" })
                    } else {
                        json!({})
                    }
                }
                _ => json!({}),
            };
            let reply = json!({ "id": request["id"], "result": result });
            send_frame(&fake, 0x01, &serde_json::to_vec(&reply).expect("json")).await;
        }
        async fn change(fake: &Fake, edit: impl FnOnce(&mut Snapshot) -> Change) -> u64 {
            let (revision, event) = {
                let mut state = fake.state.lock().expect("lock");
                let change = edit(&mut state);
                state.revision += 1;
                (
                    state.revision,
                    Event {
                        revision: state.revision,
                        change,
                    },
                )
            };
            let batch = EventBatch {
                session_id: SESSION.to_owned(),
                epoch: EPOCH.to_owned(),
                events: vec![event],
            };
            send_frame(fake, 0x20, &serde_json::to_vec(&batch).expect("json")).await;
            revision
        }
        fn words(seed: usize, bytes: usize) -> String {
            const WORDS: [&str; 12] = [
                "relay",
                "receipt",
                "window",
                "thread",
                "Ünïcode",
                "snapshot",
                "pairing",
                "latency",
                "buffer",
                "row",
                "delta",
                "agent",
            ];
            let mut text = String::new();
            let mut i = seed;
            while text.len() < bytes {
                text.push_str(WORDS[i % WORDS.len()]);
                text.push(' ');
                i = i.wrapping_mul(31).wrapping_add(7);
            }
            text
        }
        fn row(n: usize) -> Message {
            let (role, bytes) = if n.is_multiple_of(2) {
                (Role::User, 80 + n % 5 * 30)
            } else {
                (Role::Assistant, 300 + n * 37 % 1200)
            };
            Message::new(format!("m{n}"), role, MessageKind::Text, words(n, bytes))
        }
        fn append(state: &mut Snapshot) -> Change {
            let message = row(state.messages.len());
            state.messages.push(message.clone());
            Change::Replace {
                message: Box::new(message),
            }
        }
        fn extend(state: &mut Snapshot) -> Change {
            let message = state
                .messages
                .iter_mut()
                .rev()
                .find(|m| m.role == Role::Assistant)
                .expect("assistant row");
            let delta = words(message.text.len(), 160);
            message.text.push_str(&delta);
            Change::Append {
                id: message.id.clone(),
                delta,
                message_kind: None,
                parent_id: None,
            }
        }

        // A browser on the viewing host, keeping the receipts' bases.
        struct Browser {
            ws: tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
            next: u64,
            events: Vec<(Instant, serde_json::Value)>,
            cache: Option<(String, AgentConversation)>,
            seen: std::collections::HashSet<(String, u64)>,
        }
        impl Browser {
            async fn read(&mut self) -> serde_json::Value {
                loop {
                    let next = tokio::time::timeout(Duration::from_secs(20), self.ws.next())
                        .await
                        .expect("the viewing host answers")
                        .expect("socket open")
                        .expect("frame");
                    if let Ws::Text(text) = next {
                        let mut value: serde_json::Value =
                            serde_json::from_str(&text).expect("json");
                        value["_bytes"] = json!(text.len());
                        if value.get("event").is_some() {
                            self.record(value);
                            continue;
                        }
                        return value;
                    }
                }
            }
            fn record(&mut self, value: serde_json::Value) {
                if value["event"] == "conversation-events" {
                    let payload = &value["payload"];
                    for event in payload["events"].as_array().into_iter().flatten() {
                        let key = (
                            payload["epoch"].as_str().unwrap_or_default().to_owned(),
                            event["revision"].as_u64().unwrap_or_default(),
                        );
                        assert!(self.seen.insert(key.clone()), "event replayed: {key:?}");
                    }
                }
                self.events.push((Instant::now(), value));
            }
            async fn send(&mut self, channel: &str, args: serde_json::Value) -> u64 {
                self.next += 1;
                let request = json!({ "id": self.next, "channel": channel, "args": args });
                self.ws
                    .send(Ws::Text(request.to_string().into()))
                    .await
                    .expect("send");
                self.next
            }
            async fn reply(&mut self, id: u64) -> serde_json::Value {
                loop {
                    let value = self.read().await;
                    if value["id"].as_u64() == Some(id) {
                        return value;
                    }
                }
            }
            async fn call(&mut self, channel: &str, args: serde_json::Value) -> serde_json::Value {
                let id = self.send(channel, args).await;
                self.reply(id).await
            }
            async fn event(
                &mut self,
                after: Instant,
                matches: impl Fn(&serde_json::Value) -> bool,
            ) -> Instant {
                let deadline = Instant::now() + Duration::from_secs(20);
                loop {
                    if let Some((at, _)) = self
                        .events
                        .iter()
                        .find(|(at, value)| *at >= after && matches(value))
                    {
                        return *at;
                    }
                    assert!(Instant::now() < deadline, "no matching event");
                    if let Ok(Some(Ok(Ws::Text(text)))) =
                        tokio::time::timeout(Duration::from_millis(200), self.ws.next()).await
                    {
                        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
                        if value.get("event").is_some() {
                            self.record(value);
                        }
                    }
                }
            }
            /// Rebuilds the full window from the reply and the cached base,
            /// and checks it hashes to the receipt. Returns the reply kind.
            fn apply(&mut self, reply: &serde_json::Value) -> &'static str {
                let subscribed: AgentSubscribed = serde_json::from_value(reply["result"].clone())
                    .unwrap_or_else(|error| panic!("{error}: {reply}"));
                assert!(subscribed.snapshot_error.is_none(), "{reply}");
                let sync = subscribed.sync.expect("a bundled reply");
                let compact = match (&subscribed.conversation, &sync.gzip) {
                    (Some(conversation), _) => Some(conversation.clone()),
                    (None, Some(gzip)) => {
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(gzip)
                            .expect("base64");
                        let mut json = Vec::new();
                        std::io::Read::read_to_end(
                            &mut flate2::read::GzDecoder::new(&bytes[..]),
                            &mut json,
                        )
                        .expect("gzip");
                        Some(serde_json::from_slice(&json).expect("json"))
                    }
                    (None, None) => None,
                };
                let base = sync.base.as_ref().map(|base| {
                    let (token, cached) = self.cache.as_ref().expect("a cached base");
                    assert_eq!(token, base, "the base is the browser's receipt");
                    cached.clone()
                });
                let (kind, full) = match (compact, base) {
                    (None, Some(base)) => ("unchanged", base),
                    (Some(full), None) => ("full", full),
                    (Some(mut compact), Some(base)) => {
                        let rows = &mut compact.snapshot.messages;
                        for [row, source] in &sync.prefixes {
                            let prefix = &base.snapshot.messages[*source as usize].text;
                            rows[*row as usize].text.insert_str(0, prefix);
                        }
                        let total = rows.len()
                            + sync.reuse.iter().map(|run| run[2] as usize).sum::<usize>();
                        let mut fresh = std::mem::take(rows).into_iter();
                        for dest in 0..total as u32 {
                            let reused = sync
                                .reuse
                                .iter()
                                .find(|[d, _, n]| dest >= *d && dest < d + n)
                                .map(|[d, s, _]| {
                                    base.snapshot.messages[(s + dest - d) as usize].clone()
                                });
                            rows.push(reused.unwrap_or_else(|| fresh.next().expect("row")));
                        }
                        ("delta", compact)
                    }
                    (None, None) => panic!("no window: {reply}"),
                };
                let token = hex::encode(sha2::Sha256::digest(
                    serde_json::to_vec(&full).expect("json"),
                ));
                assert_eq!(token, sync.token, "the rebuilt window matches its receipt");
                self.cache = Some((token, full));
                kind
            }
        }

        async fn host(port: u16, origin: String) -> (tempfile::TempDir, App) {
            let data = tempfile::tempdir().expect("data directory");
            let config = crate::config::ServerConfig {
                data_dir: data.path().to_path_buf(),
                port,
                public_origin: origin,
                owner_login: None,
                renderer_dir: data.path().join("renderer"),
                app_root: data.path().join("app"),
                browser_idle_retire: None,
                service_data_dir: false,
                listen: vec![[127, 0, 0, 1].into()],
                host_binary: data.path().join("patterm-host"),
                mcp_binary: data.path().join("patterm-mcp"),
                origin_from_env: false,
                supervised: false,
                history_home: crate::history::HistoryHome::Isolated(data.path().join("home")),
            };
            let access = crate::access::ServerAccess::load(data.path()).expect("access");
            let app =
                crate::app::AppState::build(config, access, crate::app::AppOverrides::default())
                    .await
                    .expect("app");
            app.db.migrate().await.expect("migrate");
            (data, app)
        }
        async fn serve(app: &App, listener: tokio::net::TcpListener) {
            let routes = app.clone().into_router();
            crate::relay::start(&app.peers, app.sockets.clone(), routes.clone());
            app.peers.start(app).await.expect("peers");
            tokio::spawn(async move {
                axum::serve(
                    listener,
                    routes.into_make_service_with_connect_info::<std::net::SocketAddr>(),
                )
                .await
            });
        }
        fn summary(values: &mut [f64]) -> serde_json::Value {
            values.sort_by(f64::total_cmp);
            let rank = |q: f64| {
                values[((q * values.len() as f64).ceil() as usize).clamp(1, values.len()) - 1]
            };
            json!([rank(0.5), rank(0.95), values[values.len() - 1]])
        }

        let bind = || tokio::net::TcpListener::bind("127.0.0.1:0");
        let (viewer_listener, owner_listener, shaper_listener) = (
            bind().await.expect("listener"),
            bind().await.expect("listener"),
            bind().await.expect("listener"),
        );
        let viewer_port = viewer_listener.local_addr().expect("address").port();
        let owner_port = owner_listener.local_addr().expect("address").port();
        let shaped = format!(
            "http://127.0.0.1:{}",
            shaper_listener.local_addr().expect("address").port()
        );
        let viewer_origin = format!("http://127.0.0.1:{viewer_port}");
        let (_viewer_data, viewer) = host(viewer_port, viewer_origin.clone()).await;
        // The owner's origin is the shaper's, which every peer request names.
        let (owner_data, owner) = host(owner_port, shaped.clone()).await;

        let shaper = Arc::new(Shaper {
            profile: Locked::new(Profile {
                name: "setup",
                rtt_ms: 0,
                kbit: 1_000_000,
                loss: 0.0,
            }),
            up: AtomicBool::new(true),
            to_owner: AtomicU64::new(0),
            to_viewer: AtomicU64::new(0),
            retransmits: AtomicU64::new(0),
            seed: AtomicU64::new(157),
            cut: tokio::sync::watch::channel(0).0,
        });
        {
            let shaper = shaper.clone();
            tokio::spawn(async move {
                loop {
                    let Ok((inbound, _)) = shaper_listener.accept().await else {
                        return;
                    };
                    if !shaper.up.load(SeqCst) {
                        continue;
                    }
                    let Ok(outbound) =
                        tokio::net::TcpStream::connect(("127.0.0.1", owner_port)).await
                    else {
                        continue;
                    };
                    let _ = (inbound.set_nodelay(true), outbound.set_nodelay(true));
                    let (from_viewer, to_viewer) = inbound.into_split();
                    let (from_owner, to_owner) = outbound.into_split();
                    tokio::spawn(pipe(
                        shaper.clone(),
                        from_viewer,
                        to_owner,
                        true,
                        shaper.cut.subscribe(),
                    ));
                    tokio::spawn(pipe(
                        shaper.clone(),
                        from_owner,
                        to_viewer,
                        false,
                        shaper.cut.subscribe(),
                    ));
                }
            });
        }

        // The owner's synthetic agent, 120 rows long, on its fake host.
        let initial: Vec<Message> = (0..120).map(row).collect();
        let fake = Arc::new(Fake {
            state: Locked::new(Snapshot {
                revision: 1,
                status: DeliveryStatus::Idle,
                status_detail: None,
                messages: initial,
                history_cursor: None,
                permissions: Vec::new(),
                questions: Vec::new(),
                forms: Vec::new(),
                usage: None,
                tasks: Vec::new(),
                queue: Vec::new(),
                goal: None,
                controls: Default::default(),
                last_turn_boundary_at: None,
                mcp_failures: Vec::new(),
                history_unavailable: None,
                auto_managed: None,
                auto_reviewing: None,
                auto_approved: Vec::new(),
            }),
            writer: tokio::sync::Mutex::new(None),
            reads: AtomicU64::new(0),
            unchanged: AtomicU64::new(0),
            prompts: Locked::new(Vec::new()),
            hold: Locked::new(None),
            seen: Locked::new(None),
        });
        let socket = owner_data.path().join("h.sock");
        let host_listener = tokio::net::UnixListener::bind(&socket).expect("host socket");
        {
            let fake = fake.clone();
            tokio::spawn(async move {
                let (stream, _) = host_listener.accept().await.expect("controller");
                let (read, write) = stream.into_split();
                *fake.writer.lock().await = Some(write);
                let mut lines = tokio::io::BufReader::new(read).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let request = serde_json::from_str(&line).expect("request");
                    tokio::spawn(answer(fake.clone(), request));
                }
            });
        }
        let (connection, frames) = crate::hosts::HostConnection::connect(&socket)
            .await
            .expect("fake host");
        owner
            .harnesses
            .attach_test_host("fake", SESSION, connection)
            .await;
        tokio::spawn(crate::agents::Agents::run(owner.clone(), frames));
        for sql in [
            "insert into projects (id, name, path, created_at, updated_at, kind) values
               ('project_wire', 'Wire', '/tmp/wire', '2026-12-14T00:00:00.000Z', '2026-12-14T00:00:00.000Z', 'workspace')",
            "insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at) values
               ('process_wire', 'project_wire', 'agent', 'Wire', 'running', 'idle', '2026-12-14T00:00:00.000Z', '2026-12-14T00:00:00.000Z')",
            "insert into sessions (id, project_id, process_id, harness, session_role, started_at, cwd, mcp_identity, resume_id, runtime_state) values
               ('session_paired', 'project_wire', 'process_wire', 'codex', 'agent', '2026-12-14T00:00:00.000Z', '/tmp/wire', 'identity-wire', 'thread', '{\"hostKind\":\"harness\"}')",
        ] {
            sqlx::query(sql).execute(owner.db.write()).await.expect("seed");
        }
        owner.agents.track(&owner, SESSION).await.expect("track");

        serve(&viewer, viewer_listener).await;
        serve(&owner, owner_listener).await;
        crate::pairing::actions::rename(&owner, "workstation")
            .await
            .expect("rename");
        let owner_id = crate::pairing::hosts::identity(&owner.db)
            .await
            .expect("identity")
            .host_id;
        let code = crate::pairing::actions::create_pairing_code(&owner)
            .await
            .expect("code")
            .code;
        crate::pairing::actions::pair(
            &viewer,
            patterm_protocol::hosts::PairHost {
                url: shaped.clone(),
                code,
            },
        )
        .await
        .expect("pair through the shaper");
        let linked = |viewer: &App| {
            let viewer = viewer.clone();
            let owner_id = owner_id.clone();
            async move {
                tokio::time::timeout(Duration::from_secs(10), async {
                    // The relay is ready a little after the link itself.
                    while super::super::name_of(&viewer.peers, &owner_id).is_none() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .expect("peer link connected");
            }
        };
        linked(&viewer).await;

        let (ws, _) = {
            use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
            let mut request = format!("ws://127.0.0.1:{viewer_port}/api/events")
                .into_client_request()
                .expect("request");
            request
                .headers_mut()
                .insert("origin", viewer_origin.parse().expect("header"));
            tokio_tungstenite::connect_async(request)
                .await
                .expect("browser socket")
        };
        let mut browser = Browser {
            ws,
            next: 0,
            events: Vec::new(),
            cache: None,
            seen: Default::default(),
        };
        let process = "workstation:process_wire";
        let leave = json!({ "process_id": process, "subscribed": false });
        let settle =
            |profile: Profile| tokio::time::sleep(Duration::from_millis(profile.rtt_ms * 3 + 60));

        let samples: usize = std::env::var("PATTERM_PAIRED_SAMPLES")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let profiles: Vec<Profile> = if samples == 0 {
            vec![Profile {
                name: "20ms-lossy",
                rtt_ms: 20,
                kbit: 10_000,
                loss: 0.02,
            }]
        } else {
            vec![
                Profile {
                    name: "5ms-100M",
                    rtt_ms: 5,
                    kbit: 100_000,
                    loss: 0.0,
                },
                Profile {
                    name: "40ms-10M",
                    rtt_ms: 40,
                    kbit: 10_000,
                    loss: 0.0,
                },
                Profile {
                    name: "100ms-2M",
                    rtt_ms: 100,
                    kbit: 2_000,
                    loss: 0.0,
                },
                Profile {
                    name: "250ms-256k",
                    rtt_ms: 250,
                    kbit: 256,
                    loss: 0.0,
                },
                Profile {
                    name: "100ms-10M-2%loss",
                    rtt_ms: 100,
                    kbit: 10_000,
                    loss: 0.02,
                },
            ]
        };
        let rounds = samples.max(2);
        for profile in profiles {
            *shaper.profile.lock().expect("lock") = profile;
            let retransmits = shaper.retransmits.load(SeqCst);
            let mut results: std::collections::BTreeMap<&str, Vec<(f64, f64, f64, f64)>> =
                Default::default();
            for round in 0..=rounds {
                let kinds: &[&str] = if round == 0 {
                    &["cold", "coldBrowser"]
                } else {
                    &["unchanged", "append", "extend"]
                };
                for &kind in kinds {
                    match kind {
                        // Neither the browser nor the viewing host holds a base.
                        "cold" => {
                            browser.cache = None;
                            keep_window(&viewer.peers, &owner_id, "process_wire", None);
                        }
                        // A new browser on a viewing host that holds one.
                        "coldBrowser" => browser.cache = None,
                        "append" => {
                            change(&fake, append).await;
                            change(&fake, append).await;
                        }
                        "extend" => {
                            change(&fake, extend).await;
                        }
                        _ => {}
                    }
                    let sync = browser
                        .cache
                        .as_ref()
                        .map(|(token, _)| token.clone())
                        .unwrap_or_default();
                    let before = shaper.bytes();
                    let started = Instant::now();
                    let reply = browser
                        .call(
                            "patterm:agent:subscribe",
                            json!({
                                "process_id": process,
                                "subscribed": true,
                                "sync": sync,
                                "text_deltas": true,
                            }),
                        )
                        .await;
                    let elapsed = started.elapsed().as_secs_f64() * 1000.0;
                    let after = shaper.bytes();
                    let shape = browser.apply(&reply);
                    let expected = match kind {
                        "cold" | "coldBrowser" => "full",
                        "unchanged" => "unchanged",
                        _ => "delta",
                    };
                    assert_eq!(shape, expected, "{kind} reply: {reply}");
                    let (_, cached) = browser.cache.as_ref().expect("cached window");
                    let truth = fake.state.lock().expect("lock").messages.clone();
                    assert_eq!(
                        cached.snapshot.messages.last().map(|m| &m.text),
                        truth.last().map(|m| &m.text),
                        "the browser holds the owner's latest row"
                    );
                    // A live row while the thread is open.
                    if kind == "extend" {
                        let sent = Instant::now();
                        let before_live = shaper.bytes();
                        let revision = change(&fake, append).await;
                        let arrived = browser
                            .event(sent, |value| {
                                value["event"] == "conversation-events"
                                    && value["payload"]["events"].as_array().is_some_and(|events| {
                                        events.iter().any(|e| e["revision"] == revision)
                                    })
                            })
                            .await;
                        let after_live = shaper.bytes();
                        results.entry("live").or_default().push((
                            (arrived - sent).as_secs_f64() * 1000.0,
                            0.0,
                            (after_live.1 - before_live.1) as f64,
                            (after_live.0 - before_live.0) as f64,
                        ));
                    }
                    let browser_bytes = reply["_bytes"].as_u64().expect("bytes") as f64;
                    browser.call("patterm:agent:subscribe", leave.clone()).await;
                    settle(profile).await;
                    results.entry(kind).or_default().push((
                        elapsed,
                        browser_bytes,
                        (after.1 - before.1) as f64,
                        (after.0 - before.0) as f64,
                    ));
                    if kind == "extend" {
                        // Catch up on the live row, untimed, so the next
                        // unchanged visit starts from the owner's state.
                        let token = browser.cache.as_ref().expect("cached window").0.clone();
                        let reply = browser
                            .call(
                                "patterm:agent:subscribe",
                                json!({ "process_id": process, "subscribed": true, "sync": token, "text_deltas": true }),
                            )
                            .await;
                        assert_eq!(browser.apply(&reply), "delta");
                        browser.call("patterm:agent:subscribe", leave.clone()).await;
                        settle(profile).await;
                    }
                }
            }
            let median = |kind: &str| {
                let mut values: Vec<f64> = results[kind].iter().map(|r| r.2).collect();
                summary(&mut values)[0].as_f64().expect("median")
            };
            // The peer hop carries receipts, not windows, when nothing changed.
            assert!(
                median("unchanged") < 1024.0,
                "unchanged revisits moved {} owner-to-viewer bytes",
                median("unchanged")
            );
            assert!(
                median("cold") > 4096.0,
                "a cold read moved the whole window"
            );
            if samples > 0 {
                let mut line = serde_json::Map::new();
                line.insert("profile".into(), json!(profile.name));
                for (kind, rows) in &results {
                    let column = |pick: fn(&(f64, f64, f64, f64)) -> f64| {
                        let mut values: Vec<f64> = rows.iter().map(pick).collect();
                        summary(&mut values)
                    };
                    line.insert(
                        (*kind).into(),
                        json!({
                            "n": rows.len(),
                            "ms": column(|r| r.0),
                            "browserBytes": column(|r| r.1),
                            "ownerToViewerBytes": column(|r| r.2),
                            "viewerToOwnerBytes": column(|r| r.3),
                        }),
                    );
                }
                line.insert(
                    "retransmits".into(),
                    json!(shaper.retransmits.load(SeqCst) - retransmits),
                );
                println!("PAIRED_WIRE {}", serde_json::Value::Object(line));
            }
        }

        // Cut the link while the owner holds a prompt, edit the thread while
        // it is down, then restore it.
        *shaper.profile.lock().expect("lock") = Profile {
            name: "cut",
            rtt_ms: 40,
            kbit: 10_000,
            loss: 0.0,
        };
        let token = browser.cache.as_ref().expect("cached window").0.clone();
        let reply = browser
            .call(
                "patterm:agent:subscribe",
                json!({ "process_id": process, "subscribed": true, "sync": token, "text_deltas": true }),
            )
            .await;
        assert_eq!(browser.apply(&reply), "unchanged");
        assert_eq!(reply["result"]["controlling"], json!(true), "{reply}");
        let (release, hold) = tokio::sync::oneshot::channel();
        let (seen_tx, seen) = tokio::sync::oneshot::channel();
        *fake.hold.lock().expect("lock") = Some(hold);
        *fake.seen.lock().expect("lock") = Some(seen_tx);
        let held = browser
            .send(
                "patterm:agent:send",
                json!({ "process_id": process, "message_id": "held-1", "text": "held prompt", "references": [], "attachments": [] }),
            )
            .await;
        tokio::time::timeout(Duration::from_secs(10), seen)
            .await
            .expect("the owner received the prompt")
            .expect("sent");
        shaper.up.store(false, SeqCst);
        let cut_at = Instant::now();
        shaper.cut.send_modify(|generation| *generation += 1);
        let _ = release.send(());
        let held_reply = browser.reply(held).await;
        let held_ms = cut_at.elapsed().as_secs_f64() * 1000.0;
        assert!(held_reply.get("error").is_some(), "{held_reply}");
        tokio::time::timeout(Duration::from_secs(5), async {
            while viewer.peers.connected(&owner_id) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the viewer saw the link close");
        let detect_ms = cut_at.elapsed().as_secs_f64() * 1000.0;
        let missed = change(&fake, append).await;
        let down = browser
            .call(
                "patterm:agent:send",
                json!({ "process_id": process, "message_id": "down-1", "text": "offline prompt", "references": [], "attachments": [] }),
            )
            .await;
        assert!(down.get("error").is_some(), "{down}");
        let restored = Instant::now();
        shaper.up.store(true, SeqCst);
        linked(&viewer).await;
        let relink_ms = restored.elapsed().as_secs_f64() * 1000.0;
        let resynced = browser
            .event(restored, |value| {
                value["event"] == "conversation-events"
                    && value["payload"]["processId"] == process
                    && value["payload"]["resync"] == true
            })
            .await;
        let resync_ms = (resynced - restored).as_secs_f64() * 1000.0;
        // The pane reads again from its receipt, as the clients do on resync.
        browser.call("patterm:agent:subscribe", leave.clone()).await;
        let token = browser.cache.as_ref().expect("cached window").0.clone();
        let started = Instant::now();
        let reply = browser
            .call(
                "patterm:agent:subscribe",
                json!({ "process_id": process, "subscribed": true, "sync": token, "text_deltas": true }),
            )
            .await;
        let reread_ms = started.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(browser.apply(&reply), "delta");
        let (_, cached) = browser.cache.as_ref().expect("cached window");
        let truth = fake.state.lock().expect("lock").messages.clone();
        assert_eq!(
            cached.snapshot.messages.last().map(|m| (&m.id, &m.text)),
            truth.last().map(|m| (&m.id, &m.text)),
            "the row added while the link was down arrived through the read"
        );
        let after = Instant::now();
        let live = change(&fake, append).await;
        assert_eq!(live, missed + 1);
        browser
            .event(after, |value| {
                value["event"] == "conversation-events"
                    && value["payload"]["events"]
                        .as_array()
                        .is_some_and(|events| events.iter().any(|e| e["revision"] == live))
            })
            .await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(
            *fake.prompts.lock().expect("lock"),
            ["held prompt"],
            "the held prompt arrived once and the offline one never"
        );
        assert!(
            !browser.seen.iter().any(|(_, revision)| *revision == missed),
            "the event missed during the cut is never replayed"
        );

        // A browser on the owning host takes the agent over. The viewer's
        // next write is refused there: the viewer drops its stale control,
        // tells its browser first, and names the agent. Nothing is replayed.
        let (ws, _) = {
            use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
            let mut request = format!("ws://127.0.0.1:{owner_port}/api/events")
                .into_client_request()
                .expect("request");
            request
                .headers_mut()
                .insert("origin", shaped.parse().expect("header"));
            tokio_tungstenite::connect_async(request)
                .await
                .expect("owner browser socket")
        };
        let mut local = Browser {
            ws,
            next: 0,
            events: Vec::new(),
            cache: None,
            seen: Default::default(),
        };
        let raw = json!({ "process_id": "process_wire" });
        let joined = local
            .call(
                "patterm:agent:subscribe",
                json!({ "process_id": "process_wire", "subscribed": true }),
            )
            .await;
        assert!(joined.get("error").is_none(), "{joined}");
        let taken = local.call("patterm:terminal:take-control", raw).await;
        assert!(taken.get("error").is_none(), "{taken}");
        let before = Instant::now();
        let image =
            json!([{ "path": "/uploads/shot.png", "name": "shot.png", "mime": "image/png" }]);
        let refused = browser
            .call(
                "patterm:agent:send",
                json!({ "process_id": process, "message_id": "stale-1", "text": "stale prompt", "references": [], "attachments": image }),
            )
            .await;
        assert_eq!(
            refused["error"], "Take control of this agent first",
            "{refused}"
        );
        browser
            .event(before, |value| {
                value["event"] == "terminal-control"
                    && value["payload"]["processId"] == process
                    && value["payload"]["controlling"] == false
            })
            .await;
        assert!(
            !viewer.sockets.controlled(process),
            "no stale owner remains"
        );
        assert!(owner.sockets.controlled("process_wire"));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            *fake.prompts.lock().expect("lock"),
            ["held prompt"],
            "the refused prompt never reached the agent"
        );
        if samples > 0 {
            println!(
                "PAIRED_WIRE {}",
                json!({
                    "profile": "cut-40ms-10M",
                    "heldSendErrorMs": held_ms,
                    "heldSendError": held_reply["error"],
                    "viewerNoticedMs": detect_ms,
                    "offlineSendError": down["error"],
                    "relinkMs": relink_ms,
                    "resyncAfterRelinkMs": resync_ms,
                    "rereadMs": reread_ms,
                    "rereadBrowserBytes": reply["_bytes"],
                    "ownerReads": fake.reads.load(SeqCst),
                    "ownerUnchangedReads": fake.unchanged.load(SeqCst),
                })
            );
        }
    }
}
