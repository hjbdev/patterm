//! The harness role's socket: one controller at a time, JSON-line requests
//! in, length-prefixed frames out through a bounded outbox.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _};
use std::os::unix::fs::{FileTypeExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use anyhow::{Context as _, Result, bail};
use patterm_protocol::harness_host::{
    self, Command, CommandRequest, EventBatch, FRAME_CONTROL, FRAME_EVENTS, FRAME_REALTIME,
    FRAME_SESSION, Handshake, OlderRequest, RealtimeEvent, SessionInfo, SessionRef, Sessions,
    Start,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Notify, mpsc};

use super::StartRefusal;
use super::sessions::Registry;

/// Frames queued for a controller that isn't reading. Past this it's
/// disconnected rather than buffered for.
const MAX_QUEUED_BYTES: usize = 8 * 1024 * 1024;
const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;

pub(super) async fn serve(path: &Path, host_id: &str) -> Result<()> {
    let (listener, _lock) = bind(path)?;
    let incarnation = incarnation()?;
    let root = path
        .parent()
        .context("socket path needs a parent directory")?
        // Short, so a session's sockets stay within the length the supervisor
        // checked for control.sock beside it: see `Registry::start`.
        .join("s");
    // A previous incarnation's sessions died with it.
    match fs::remove_dir_all(&root) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let registry = Registry::new(root, incarnation.clone());
    let handshake = Arc::new(Handshake {
        protocol_version: harness_host::PROTOCOL_VERSION,
        role: harness_host::ROLE.into(),
        host_id: host_id.into(),
        incarnation,
        pid: std::process::id(),
    });
    let controlling = Arc::new(AtomicBool::new(false));
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { continue };
                if controlling.swap(true, Ordering::SeqCst) {
                    // One controller: the server. Another is refused.
                    drop(stream);
                    continue;
                }
                let (registry, handshake, controlling) =
                    (registry.clone(), handshake.clone(), controlling.clone());
                tokio::spawn(async move {
                    control(stream, &registry, &handshake).await;
                    registry.detach();
                    controlling.store(false, Ordering::SeqCst);
                });
            }
            () = registry.emptied.notified() => {
                registry.flushed().await;
                break;
            }
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
        }
    }
    registry.stop_all().await;
    drop(listener);
    let _ = fs::remove_file(path);
    Ok(())
}

/// Serves one controller until it disconnects or falls too far behind.
async fn control(stream: UnixStream, registry: &Arc<Registry>, handshake: &Arc<Handshake>) {
    let (read, mut write) = stream.into_split();
    let (outbox, mut frames) = Outbox::new();
    registry.attach(outbox.clone());
    let writer = {
        let outbox = outbox.clone();
        tokio::spawn(async move {
            while let Some(frame) = frames.recv().await {
                if write.write_all(&frame).await.is_err() {
                    break;
                }
                outbox.sent(frame.len());
            }
        })
    };
    let mut reader = BufReader::new(read);
    let mut line = Vec::new();
    loop {
        tokio::select! {
            read = read_line(&mut reader, &mut line) => match read {
                Ok(true) => dispatch(&line, registry, handshake, &outbox),
                Ok(false) | Err(_) => break,
            },
            () = outbox.overflowed() => {
                tracing::warn!("the harness controller fell behind; disconnecting it");
                break;
            }
        }
    }
    outbox.close();
    writer.abort();
}

#[derive(Deserialize)]
struct Request {
    id: u64,
    method: String,
    #[serde(default)]
    params: Value,
}

/// Starts one request. Each runs on its own task so a slow one holds up
/// nothing else, except commands that must reach the agent in the order
/// they were sent, which the session queues before this returns.
fn dispatch(line: &[u8], registry: &Arc<Registry>, handshake: &Handshake, outbox: &Outbox) {
    let request: Request = match serde_json::from_slice(line) {
        Ok(request) => request,
        Err(error) => {
            outbox.respond(None, Err(format!("invalid request: {error}")));
            return;
        }
    };
    let id = request.id;
    let reply = |outbox: &Outbox, result: Result<Value, String>| outbox.respond(Some(id), result);
    match request.method.as_str() {
        "host.handshake" => reply(outbox, to_value(handshake)),
        "harness.list" => {
            // Snapshot pending first: a start that finishes before the live
            // list is then in both, and the reader prefers the live session.
            // A start that was pending before this list but finishes after it
            // is in neither only if it fails, which is genuinely missing.
            let pending = registry.pending_starts();
            let sessions = registry.list();
            reply(
                outbox,
                to_value(&Sessions {
                    sessions,
                    pending: Some(pending),
                }),
            )
        }
        "harness.unsubscribe" => reply(
            outbox,
            params::<SessionRef>(request.params)
                .and_then(|session| registry.unsubscribe(&session.session_id))
                .map(|()| json!({})),
        ),
        "harness.drain" => {
            registry.drain();
            reply(outbox, Ok(json!({})));
            registry.retire_if_empty();
        }
        "harness.start" => {
            let start_request = match serde_json::from_value::<Start>(request.params) {
                Ok(start) => start,
                Err(error) => {
                    outbox.start(
                        Some(id),
                        Err(StartRefusal::message(format!("invalid params: {error}"))),
                    );
                    return;
                }
            };
            if let Err(refusal) = registry.reserve_start(&start_request.session_id) {
                outbox.start(Some(id), Err(refusal));
                return;
            }
            let (registry, outbox) = (registry.clone(), outbox.clone());
            let session_id = start_request.session_id.clone();
            // The guard is captured by the task, so even an aborted or
            // panicking task drops it and releases the pending start.
            let pending = PendingStart {
                registry: registry.clone(),
                session_id,
            };
            tokio::spawn(async move {
                let pending = pending;
                let result = start(&registry, start_request).await;
                drop(pending);
                outbox.start(Some(id), result);
                registry.retire_if_empty();
            });
        }
        "harness.command" => {
            let request = match params::<CommandRequest>(request.params) {
                Ok(request) => request,
                Err(error) => return reply(outbox, Err(error)),
            };
            if ordered(&request.command) {
                match registry.enqueue(&request.session_id, request.command) {
                    Ok(result) => {
                        let outbox = outbox.clone();
                        tokio::spawn(async move {
                            let result = result
                                .await
                                .unwrap_or_else(|_| Err("the session stopped".into()));
                            outbox.respond(Some(id), result);
                        });
                    }
                    Err(error) => reply(outbox, Err(error)),
                }
                return;
            }
            let (registry, outbox) = (registry.clone(), outbox.clone());
            tokio::spawn(async move {
                let result = registry.command(&request.session_id, request.command).await;
                outbox.respond(Some(id), result);
            });
        }
        method => {
            let (registry, outbox, method) = (registry.clone(), outbox.clone(), method.to_owned());
            tokio::spawn(async move {
                let result = run(&registry, &method, request.params).await;
                outbox.respond(Some(id), result);
                if method == "harness.stop" {
                    registry.retire_if_empty();
                }
            });
        }
    }
}

struct PendingStart {
    registry: Arc<Registry>,
    session_id: String,
}

impl Drop for PendingStart {
    fn drop(&mut self) {
        self.registry.finish_start(&self.session_id);
    }
}

async fn start(registry: &Arc<Registry>, start: Start) -> Result<Value, StartRefusal> {
    to_value(&registry.start(start).await?).map_err(StartRefusal::message)
}

async fn run(registry: &Arc<Registry>, method: &str, params_value: Value) -> Result<Value, String> {
    match method {
        "harness.subscribe" => to_value(
            &registry
                .subscribe(&params::<SessionRef>(params_value)?.session_id)
                .await?,
        ),
        "harness.snapshot" => {
            let known = params_value.get("known").and_then(Value::as_str);
            let session_id = params_value["session_id"]
                .as_str()
                .ok_or("missing session_id")?;
            let current = registry.snapshot(session_id).await?;
            snapshot_reply(&current, known)
        }
        "harness.older" => {
            let request = params::<OlderRequest>(params_value)?;
            to_value(&registry.older(&request.session_id, request.cursor).await?)
        }
        "harness.stop" => {
            registry
                .stop(&params::<SessionRef>(params_value)?.session_id)
                .await?;
            Ok(json!({}))
        }
        "harness.opencode_restart" => {
            let request = params::<harness_host::OpenCodeRestart>(params_value)?;
            let version = registry.opencode.restart(request).await?;
            to_value(&harness_host::OpenCodeRestarted { version })
        }
        "harness.opencode_session_directory" => {
            let request = params::<harness_host::OpenCodeSessionDirectory>(params_value)?;
            let directory = registry.opencode.session_directory(request).await?;
            to_value(&harness_host::OpenCodeSessionLocated { directory })
        }
        other => Err(format!("unknown method: {other}")),
    }
}

/// Commands that change what the agent is doing reach it in the order the
/// server sent them; answers and reads don't wait behind a slow prompt.
fn ordered(command: &Command) -> bool {
    matches!(
        command,
        Command::Prompt(_)
            | Command::FocusPrompt(_)
            | Command::UpdateQueued { .. }
            | Command::Configure { .. }
            | Command::Memory { .. }
            | Command::Goal { .. }
            | Command::Compact
            | Command::Command { .. }
    )
}

// A revision alone misses controls and native state. Hash the entire typed
// projection, including its epoch, before building a JSON tree or IPC frame.
fn snapshot_reply(
    current: &harness_host::Subscribed,
    known: Option<&str>,
) -> Result<Value, String> {
    let Some(known) = known else {
        return to_value(current);
    };
    let bytes = serde_json::to_vec(current).map_err(|error| error.to_string())?;
    if !(4096..=2 * 1024 * 1024).contains(&bytes.len()) {
        return to_value(current);
    }
    let receipt = hex::encode(Sha256::digest(&bytes));
    if known == receipt {
        return Ok(json!({ "unchanged": receipt }));
    }
    let mut value = to_value(current)?;
    value["receipt"] = Value::String(receipt);
    Ok(value)
}

fn params<T: DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|error| format!("invalid params: {error}"))
}

fn to_value(value: &impl serde::Serialize) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

/// Reads one request line. A line longer than the limit ends the
/// connection: the stream can't be trusted past it.
async fn read_line(
    reader: &mut (impl AsyncBufRead + Unpin),
    line: &mut Vec<u8>,
) -> io::Result<bool> {
    line.clear();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(false);
        }
        let (taken, done) = match available.iter().position(|byte| *byte == b'\n') {
            Some(end) => (end + 1, true),
            None => (available.len(), false),
        };
        line.extend_from_slice(&available[..taken]);
        reader.consume(taken);
        if line.len() > MAX_REQUEST_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "request too long",
            ));
        }
        if done {
            line.pop();
            if line.iter().all(u8::is_ascii_whitespace) {
                line.clear();
                continue;
            }
            return Ok(true);
        }
    }
}

/// The frames waiting for the controller, bounded by size.
#[derive(Clone)]
pub(super) struct Outbox(Arc<OutboxState>);

struct OutboxState {
    frames: mpsc::UnboundedSender<Vec<u8>>,
    queued: AtomicUsize,
    oversized: AtomicBool,
    closed: AtomicBool,
    overflow: Notify,
}

impl Outbox {
    fn new() -> (Self, mpsc::UnboundedReceiver<Vec<u8>>) {
        let (frames, receiver) = mpsc::unbounded_channel();
        let state = OutboxState {
            frames,
            queued: AtomicUsize::new(0),
            oversized: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            overflow: Notify::new(),
        };
        (Self(Arc::new(state)), receiver)
    }

    pub fn events(&self, batch: &EventBatch) {
        self.json(FRAME_EVENTS, batch);
    }

    pub fn session(&self, info: &SessionInfo) {
        self.json(FRAME_SESSION, info);
    }

    pub fn realtime(&self, event: &RealtimeEvent) {
        self.json(FRAME_REALTIME, event);
    }

    fn respond(&self, id: Option<u64>, result: Result<Value, String>) {
        let response = match result {
            Ok(result) => json!({ "id": id, "result": result }),
            Err(error) => json!({ "id": id, "error": error }),
        };
        self.json(FRAME_CONTROL, &response);
    }

    fn start(&self, id: Option<u64>, result: Result<Value, StartRefusal>) {
        let response = match result {
            Ok(result) => json!({ "id": id, "result": result }),
            Err(error) => json!({
                "id": id,
                "error": error.message,
                "error_reason": error.reason,
            }),
        };
        self.json(FRAME_CONTROL, &response);
    }

    fn json(&self, kind: u8, value: &impl serde::Serialize) {
        match serde_json::to_vec(value) {
            Ok(payload) => self.push(kind, &payload),
            Err(error) => tracing::error!(%error, "could not encode a harness frame"),
        }
    }

    fn push(&self, kind: u8, payload: &[u8]) {
        if self.0.closed.load(Ordering::SeqCst) {
            return;
        }
        let Ok(length) = u32::try_from(payload.len() + 1) else {
            tracing::error!("a harness frame is too large to send");
            return;
        };
        let mut frame = Vec::with_capacity(payload.len() + 5);
        frame.extend_from_slice(&length.to_le_bytes());
        frame.push(kind);
        frame.extend_from_slice(payload);
        let size = frame.len();
        // A single large snapshot can be in flight alongside the bounded
        // event queue. A concurrent status event must not evict the controller.
        let full = if size > MAX_QUEUED_BYTES {
            self.0.oversized.swap(true, Ordering::SeqCst)
        } else {
            self.0.queued.fetch_add(size, Ordering::SeqCst) + size > MAX_QUEUED_BYTES
        };
        if full {
            self.close();
            self.0.overflow.notify_one();
            return;
        }
        if self.0.frames.send(frame).is_err() {
            self.close();
        }
    }

    fn sent(&self, size: usize) {
        if size > MAX_QUEUED_BYTES {
            self.0.oversized.store(false, Ordering::SeqCst);
        } else {
            self.0.queued.fetch_sub(size, Ordering::SeqCst);
        }
    }

    fn close(&self) {
        self.0.closed.store(true, Ordering::SeqCst);
    }

    /// Frames are still waiting to be written.
    pub fn pending(&self) -> bool {
        self.0.queued.load(Ordering::SeqCst) > 0 || self.0.oversized.load(Ordering::SeqCst)
    }

    async fn overflowed(&self) {
        self.0.overflow.notified().await;
    }
}

/// Listens on `path` in a private directory, holding `path.lock` so two
/// hosts never share a socket.
fn bind(path: &Path) -> Result<(UnixListener, File)> {
    let parent = path
        .parent()
        .context("socket path needs a parent directory")?;
    let metadata = fs::symlink_metadata(parent)
        .context("create a private harness host directory before starting the host")?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        bail!("harness host socket directory must be a real directory with mode 0700");
    }
    let mut lock_path = path.as_os_str().to_os_string();
    lock_path.push(".lock");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(PathBuf::from(lock_path))?;
    lock.try_lock()
        .context("another harness host owns this socket")?;
    // Never unlink a live socket or an unrelated file.
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_socket() => {
            match std::os::unix::net::UnixStream::connect(path) {
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                    fs::remove_file(path)?;
                }
                _ => bail!("harness host socket is already in use"),
            }
        }
        Ok(_) => bail!("harness host socket path already contains a non-socket file"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok((listener, lock))
}

fn incarnation() -> Result<String> {
    let mut random = [0_u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut random)?;
    Ok(hex::encode(random))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_snapshot_can_overlap_events_without_unbounding_the_queue() {
        let (out, mut frames) = Outbox::new();
        let snapshot = vec![0; MAX_QUEUED_BYTES];
        out.push(FRAME_EVENTS, b"before");
        out.push(FRAME_CONTROL, &snapshot);
        out.push(FRAME_EVENTS, b"after");
        for kind in [FRAME_EVENTS, FRAME_CONTROL, FRAME_EVENTS] {
            assert!(out.pending());
            let frame = frames.try_recv().expect("queued frame");
            assert_eq!(frame[4], kind);
            out.sent(frame.len());
        }
        assert!(!out.pending());
        out.push(FRAME_CONTROL, &snapshot);
        assert!(out.pending());
        out.push(FRAME_CONTROL, &snapshot);
        assert!(out.0.closed.load(Ordering::SeqCst));
        assert_eq!(frames.len(), 1);
    }

    #[tokio::test]
    async fn pending_starts_are_visible_until_their_task_finishes() {
        let registry = Registry::new(PathBuf::from("/tmp/unused"), "inc".to_owned());
        registry.reserve_start("session_pending").expect("reserve");
        assert!(
            registry.reserve_start("session_pending").is_err(),
            "a second start cannot share a pending session"
        );
        let guard = PendingStart {
            registry: registry.clone(),
            session_id: "session_pending".to_owned(),
        };
        let listed = Sessions {
            sessions: registry.list(),
            pending: Some(registry.pending_starts()),
        };
        let value = serde_json::to_value(&listed).expect("list JSON");
        assert_eq!(value["pending"], json!(["session_pending"]));
        assert_eq!(value["sessions"], json!([]));
        drop(guard);
        assert!(registry.pending_starts().is_empty());
        let old: Sessions = serde_json::from_value(json!({"sessions":[]})).expect("old host");
        assert!(old.pending.is_none());
    }

    #[test]
    fn a_focus_prompt_is_an_ordered_prompt() {
        assert!(ordered(&Command::FocusPrompt(harness_host::Prompt {
            client_message_id: "00000000-0000-4000-8000-000000000000".to_owned(),
            text: "focus".to_owned(),
            references: Vec::new(),
            attachments: Vec::new(),
        })));
    }
    #[test]
    fn conditional_read_covers_epoch_and_unversioned_fields() {
        let mut current: harness_host::Subscribed = serde_json::from_value(serde_json::json!({
            "epoch":"one","snapshot":{"revision":7,"status":"idle","statusDetail":"x".repeat(5000),
            "messages":[],"permissions":[],"questions":[],"forms":[],"tasks":[],"queue":[],"controls":{"selectors":[],"commands":[]}}
        })).expect("fixture");
        let full = super::snapshot_reply(&current, Some("")).expect("cold");
        let key = full["receipt"].as_str().expect("receipt");
        assert_eq!(
            super::snapshot_reply(&current, Some(key)).expect("same")["unchanged"],
            key
        );
        assert!(
            super::snapshot_reply(&current, None)
                .expect("legacy")
                .get("receipt")
                .is_none()
        );
        current.snapshot.status_detail = Some("new".repeat(1600));
        assert_ne!(
            super::snapshot_reply(&current, Some(key)).expect("changed")["receipt"],
            key
        );
        current.snapshot.status_detail = Some("x".repeat(5000));
        current.epoch = "two".into();
        assert_ne!(
            super::snapshot_reply(&current, full["receipt"].as_str()).expect("epoch")["receipt"],
            key
        );
    }
}
