//! A paired host's terminals, as this host's browsers see them.
//!
//! Damage frames arrive as `'P' 'T' 0x01`, the ID's length (u16 BE), the
//! ID, then the damage frame. Each is checked, its inner ID rewritten to
//! `<name>:<id>` with every other byte kept, and sent to this host's
//! subscribers. This host keeps each terminal in step: after a reconnect, a
//! `frame_seq` gap, a dropped frame or an epoch change it asks for a full
//! snapshot, with at most one refresh outstanding per terminal, and drops
//! damage until it arrives. `resize_seq` can jump, so it is a watermark:
//! frames older than the latest snapshot's are dropped.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use patterm_protocol::socket::{MouseReporting, ServerEvent, TerminalClipboard, TerminalMouseMode};
use serde_json::{Value, json};

use super::serve::{FRAME_MAGIC, MAX_FRAME_ID};
use super::{RELAY_TIMEOUT, names};
use crate::pairing::Peers;
use crate::socket::RemoteGrant;

/// Where a damage frame keeps its fields (`patterm-terminal`'s encoder):
/// version u16, kind u8, frame_seq u32, epoch u32, resize_seq u32, then
/// the ID's length (u16) and the ID, all little-endian.
const KIND: usize = 2;
const FRAME_SEQ: usize = 3;
const EPOCH: usize = 7;
const RESIZE_SEQ: usize = 11;
const ID_LENGTH: usize = 15;
const SNAPSHOT: u8 = 0;
/// A refresh that hasn't brought a snapshot by now may be asked again.
const REFRESH_PATIENCE: Duration = Duration::from_secs(5);

/// Each paired host's terminal this host shows, by qualified ID.
#[derive(Default)]
pub struct Streams(HashMap<String, Stream>);

#[derive(Default)]
struct Stream {
    /// Damage applies only on top of a snapshot this host passed on.
    synced: bool,
    epoch: u32,
    frame_seq: u32,
    /// The latest snapshot's `resize_seq`.
    resize_seq: u32,
    /// When a refresh was asked for and its snapshot hasn't arrived.
    refreshing: Option<Instant>,
}

/// What to do with one frame.
enum Verdict {
    Pass,
    Drop,
    Resync,
}

impl Stream {
    fn judge(&mut self, kind: u8, frame_seq: u32, epoch: u32, resize_seq: u32) -> Verdict {
        if self.synced && resize_seq < self.resize_seq {
            return Verdict::Drop;
        }
        if kind == SNAPSHOT {
            self.synced = true;
            self.epoch = epoch;
            self.frame_seq = frame_seq;
            self.resize_seq = self.resize_seq.max(resize_seq);
            self.refreshing = None;
            return Verdict::Pass;
        }
        if !self.synced || epoch != self.epoch || frame_seq != self.frame_seq.wrapping_add(1) {
            self.synced = false;
            return Verdict::Resync;
        }
        self.frame_seq = frame_seq;
        Verdict::Pass
    }
}

/// One frame from `host_id`, called `name`, in arrival order.
pub fn receive(peers: &Peers, host_id: &str, name: &str, frame: Bytes) {
    let Some(sockets) = peers.relay().sockets().cloned() else {
        return;
    };
    let Some((id, damage)) = split(&frame) else {
        tracing::debug!(host = host_id, "an unreadable terminal frame was dropped");
        return;
    };
    let qualified = format!("{name}:{id}");
    if !sockets.subscribed(&qualified) {
        return;
    }
    let Some((rewritten, kind, frame_seq, epoch, resize_seq)) = rename(damage, &qualified) else {
        // The header named a terminal, but its damage doesn't read.
        mark_unsynced(peers, &qualified);
        resync(peers, host_id, id, &qualified);
        return;
    };
    let verdict = peers
        .relay()
        .lock()
        .terminals
        .0
        .entry(qualified.clone())
        .or_default()
        .judge(kind, frame_seq, epoch, resize_seq);
    match verdict {
        Verdict::Pass => sockets.send_frame(&qualified, rewritten),
        Verdict::Drop => {}
        Verdict::Resync => resync(peers, host_id, id, &qualified),
    }
}

/// The header's ID and the damage frame, when the header checks out.
fn split(frame: &[u8]) -> Option<(&str, &[u8])> {
    if frame.len() < 5 || frame[..3] != FRAME_MAGIC {
        return None;
    }
    let length = usize::from(u16::from_be_bytes([frame[3], frame[4]]));
    if length == 0 || length > MAX_FRAME_ID || 5 + length > frame.len() {
        return None;
    }
    let id = std::str::from_utf8(&frame[5..5 + length]).ok()?;
    if id.contains(':') {
        return None;
    }
    Some((id, &frame[5 + length..]))
}

/// The damage frame with its ID replaced, and its kind and sequences.
fn rename(damage: &[u8], qualified: &str) -> Option<(Bytes, u8, u32, u32, u32)> {
    let u32_at = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(damage.get(at..at + 4)?.try_into().ok()?))
    };
    let version = u16::from_le_bytes(damage.get(0..2)?.try_into().ok()?);
    if version != 2 && version != 3 {
        return None;
    }
    let length = usize::from(u16::from_le_bytes(
        damage.get(ID_LENGTH..ID_LENGTH + 2)?.try_into().ok()?,
    ));
    let rest = ID_LENGTH + 2 + length;
    if rest > damage.len() {
        return None;
    }
    let id = qualified.as_bytes();
    let id_length = u16::try_from(id.len()).ok()?;
    let mut out = Vec::with_capacity(damage.len() - length + id.len());
    out.extend_from_slice(&damage[..ID_LENGTH]);
    out.extend_from_slice(&id_length.to_le_bytes());
    out.extend_from_slice(id);
    out.extend_from_slice(&damage[rest..]);
    Some((
        Bytes::from(out),
        *damage.get(KIND)?,
        u32_at(FRAME_SEQ)?,
        u32_at(EPOCH)?,
        u32_at(RESIZE_SEQ)?,
    ))
}

fn mark_unsynced(peers: &Peers, qualified: &str) {
    if let Some(stream) = peers.relay().lock().terminals.0.get_mut(qualified) {
        stream.synced = false;
    }
}

/// Asks for a full snapshot, unless one is already on its way, and drops
/// damage until it arrives.
pub fn resync(peers: &Peers, host_id: &str, id: &str, qualified: &str) {
    {
        let state = peers.relay();
        let mut inner = state.lock();
        let stream = inner.terminals.0.entry(qualified.to_owned()).or_default();
        stream.synced = false;
        if stream
            .refreshing
            .is_some_and(|asked| asked.elapsed() < REFRESH_PATIENCE)
        {
            return;
        }
        stream.refreshing = Some(Instant::now());
    }
    let peers = peers.clone();
    let host_id = host_id.to_owned();
    let id = id.to_owned();
    let qualified = qualified.to_owned();
    tokio::spawn(async move {
        let asked = peers
            .request(
                &host_id,
                "client.socket",
                Some(json!({ "op": "patterm:terminal:refresh", "args": { "process_id": id } })),
                RELAY_TIMEOUT,
            )
            .await;
        if let Err(error) = asked {
            tracing::debug!(
                process_id = qualified,
                ?error,
                "a paired host's terminal could not be refreshed"
            );
            if let Some(stream) = peers.relay().lock().terminals.0.get_mut(&qualified) {
                stream.refreshing = None;
            }
        }
    });
}

/// A browser here is subscribing to a paired host's terminal. The other
/// host's subscribe sends a snapshot, which counts as the refresh
/// outstanding: asking for another would send every browser the screen
/// twice, and a large screen twice overflows their outboxes. If it doesn't
/// come, the next damage asks again once the wait runs out.
pub fn watch(peers: &Peers, qualified: &str) {
    let state = peers.relay();
    let mut inner = state.lock();
    let stream = inner.terminals.0.entry(qualified.to_owned()).or_default();
    if stream
        .refreshing
        .is_none_or(|asked| asked.elapsed() >= REFRESH_PATIENCE)
    {
        stream.refreshing = Some(Instant::now());
    }
}

/// The paired host gave control of one of its processes to someone else.
pub fn control_lost(peers: &Peers, host_id: &str, payload: Option<&Value>) {
    let Some(sockets) = peers.relay().sockets().cloned() else {
        return;
    };
    let Some(process_id) = payload.and_then(|payload| payload["process_id"].as_str()) else {
        return;
    };
    if payload.is_some_and(|payload| payload["controlling"] == Value::Bool(true)) {
        return;
    }
    let Some(name) = super::name_of(peers, host_id) else {
        return;
    };
    sockets.revoke(&format!("{name}:{process_id}"));
}

/// A paired host's terminal changed its mouse reporting.
pub fn lifecycle(peers: &Peers, host_id: &str, payload: Option<Value>) {
    let (Some(sockets), Some(payload)) = (peers.relay().sockets().cloned(), payload) else {
        return;
    };
    let Some(name) = super::name_of(peers, host_id) else {
        return;
    };
    let Some(process_id) = payload["processId"].as_str() else {
        return;
    };
    if payload["event"] != "mouse_mode" {
        return;
    }
    let mouse: MouseReporting =
        serde_json::from_value(payload["mouse"].clone()).unwrap_or_default();
    let qualified = format!("{name}:{process_id}");
    sockets.send_to_subscribers(
        &qualified,
        &ServerEvent::TerminalLifecycle(TerminalMouseMode {
            process_id: qualified.clone(),
            event: "mouse_mode".to_owned(),
            mouse,
        }),
    );
}

/// A program in a paired host's terminal copied text: it goes to the
/// browser here that controls the terminal, where the person is.
pub fn client_request(peers: &Peers, host_id: &str, payload: Option<Value>) {
    let (Some(sockets), Some(payload)) = (peers.relay().sockets().cloned(), payload) else {
        return;
    };
    let Some(name) = super::name_of(peers, host_id) else {
        return;
    };
    let (Some(process_id), Some(text)) = (payload["processId"].as_str(), payload["text"].as_str())
    else {
        return;
    };
    if payload["kind"] != "clipboard" || text.len() > 1024 * 1024 {
        return;
    }
    let qualified = format!("{name}:{process_id}");
    sockets.send_to_controller(
        &qualified,
        &ServerEvent::TerminalClientRequest(TerminalClipboard {
            process_id: qualified.clone(),
            kind: "clipboard".to_owned(),
            text: text.to_owned(),
        }),
    );
}

/// The link to `name` closed: the other host forgot this host's control
/// and subscriptions, so this host's browsers lose control of its
/// terminals, which resync when it returns.
pub fn disconnected(peers: &Peers, name: &str) {
    let Some(sockets) = peers.relay().sockets().cloned() else {
        return;
    };
    let prefix = format!("{name}:");
    let mut controllers = Vec::new();
    for (process_id, _) in sockets.subscribed_with_prefix(&prefix) {
        if let Some(client) = sockets.controller(&process_id) {
            controllers.push((process_id.clone(), client));
        }
        sockets.revoke(&process_id);
    }
    let state = peers.relay();
    let mut inner = state.lock();
    inner.regrant.extend(controllers);
    for (process_id, stream) in &mut inner.terminals.0 {
        if process_id.starts_with(&prefix) {
            *stream = Stream::default();
        }
    }
}

/// A link generation to `host_id` was installed: subscribe again to what
/// this host's browsers watch there, and resync each terminal.
pub async fn reconnected(peers: &Peers, host_id: &str, generation: u64) {
    let Some(sockets) = peers.relay().sockets().cloned() else {
        return;
    };
    let Some(name) = super::name_of(peers, host_id) else {
        return;
    };
    let prefix = format!("{name}:");
    for (qualified, client) in sockets.subscribed_with_prefix(&prefix) {
        if peers.generation(host_id) != Some(generation) {
            return;
        }
        let id = &qualified[prefix.len()..];
        // Its subscribe sends the snapshot that brings the terminal back
        // in step.
        watch(peers, &qualified);
        let reply = peers
            .request_via(
                host_id,
                generation,
                "client.socket",
                Some(json!({
                    "op": "patterm:terminal:subscribe",
                    "args": { "process_id": id, "subscribed": true },
                })),
                RELAY_TIMEOUT,
            )
            .await;
        match reply {
            Ok(reply) => {
                // Control goes back to the browser that had it, or, if it
                // has left, to one still watching.
                let previous = peers.relay().lock().regrant.remove(&qualified);
                if reply["controlling"] == Value::Bool(true) {
                    let current = || super::current(peers, host_id, generation);
                    let regranted = previous.is_some_and(|previous| {
                        sockets.grant_remote(previous, &qualified, true, current)
                            == RemoteGrant::Granted
                    });
                    if !regranted {
                        sockets.grant_remote(client, &qualified, true, current);
                    }
                }
            }
            Err(error) => {
                tracing::debug!(
                    process_id = qualified,
                    ?error,
                    "a paired host's terminal could not be watched again"
                );
            }
        }
    }
}

/// This host's last browser stopped watching these paired hosts'
/// terminals: stop their streams there.
pub fn released(peers: &Peers, released: Vec<String>) {
    if released.is_empty() {
        return;
    }
    {
        let state = peers.relay();
        let mut inner = state.lock();
        for process_id in &released {
            inner.terminals.0.remove(process_id);
            inner.regrant.remove(process_id);
        }
    }
    let peers = peers.clone();
    laravel::task::spawn(async move {
        let names = match names(&peers).await {
            Ok(names) => names,
            Err(error) => {
                laravel::report(error);
                return;
            }
        };
        for qualified in released {
            let Some((name, id)) = qualified.split_once(':') else {
                continue;
            };
            let Some((_, host_id)) = names.host_named(name) else {
                continue;
            };
            if let Err(error) = unsubscribe(&peers, host_id, id).await {
                tracing::debug!(
                    process_id = qualified,
                    ?error,
                    "a paired host's terminal could not be released"
                );
            }
        }
    });
}

pub async fn unsubscribe(
    peers: &Peers,
    host_id: &str,
    id: &str,
) -> Result<Value, crate::pairing::PeerError> {
    peers
        .request(
            host_id,
            "client.socket",
            Some(json!({
                "op": "patterm:terminal:subscribe",
                "args": { "process_id": id, "subscribed": false },
            })),
            RELAY_TIMEOUT,
        )
        .await
}
