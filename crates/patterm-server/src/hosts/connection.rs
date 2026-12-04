//! The server's end of a host socket: JSON-line requests out, length-prefixed
//! frames in. Control responses settle their requests here; every other
//! frame goes to the role's consumer.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, oneshot};

use super::HostError;

const FRAME_CONTROL_RESPONSE: u8 = 0x01;
/// Hosts never send more in one frame; anything longer is a broken stream.
const MAX_FRAME_BYTES: u32 = 64 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Frames the consumer hasn't taken yet. When it falls behind, reading
/// stops, the host's own 8 MiB bound disconnects this controller, and the
/// server restarts and resynchronises instead of buffering without a bound.
const FRAME_QUEUE: usize = 1024;

/// A frame that isn't a control response.
#[derive(Debug)]
pub struct Frame {
    pub kind: u8,
    pub payload: Vec<u8>,
}

type Reply = Result<Value, HostError>;
/// Requests awaiting their response; `None` once the connection has ended.
type Pending = Mutex<Option<HashMap<u64, oneshot::Sender<Reply>>>>;

#[derive(Debug)]
pub struct HostConnection {
    writer: tokio::sync::Mutex<OwnedWriteHalf>,
    pending: Arc<Pending>,
    next_id: AtomicU64,
}

#[derive(Deserialize)]
struct ControlResponse {
    id: Option<u64>,
    #[serde(default)]
    result: Value,
    error: Option<String>,
    /// A stable reason for a refusal the server must treat differently,
    /// such as a start that can retry fresh.
    #[serde(default)]
    error_reason: Option<String>,
}

impl HostConnection {
    /// Connects and starts reading. The frame channel closes when the
    /// connection ends; requests in flight then fail and are never retried.
    pub async fn connect(socket: &Path) -> std::io::Result<(Self, mpsc::Receiver<Frame>)> {
        let (reader, writer) = UnixStream::connect(socket).await?.into_split();
        let pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let (frames, received) = mpsc::channel(FRAME_QUEUE);
        tokio::spawn(read_frames(reader, Arc::clone(&pending), frames));
        let connection = Self {
            writer: tokio::sync::Mutex::new(writer),
            pending,
            next_id: AtomicU64::new(1),
        };
        Ok((connection, received))
    }

    pub async fn request(&self, method: &str, params: Value) -> Reply {
        self.request_within(method, params, REQUEST_TIMEOUT).await
    }

    /// A request that may take longer than most, such as starting an agent.
    pub async fn request_within(&self, method: &str, params: Value, timeout: Duration) -> Reply {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, reply) = oneshot::channel();
        lock(&self.pending)
            .as_mut()
            .ok_or(HostError::ConnectionLost)?
            .insert(id, sender);
        let mut line = serde_json::to_vec(&serde_json::json!({
            "id": id,
            "method": method,
            "params": params,
        }))?;
        line.push(b'\n');
        let written = self.writer.lock().await.write_all(&line).await;
        if let Err(error) = written {
            forget(&self.pending, id);
            return Err(error.into());
        }
        match tokio::time::timeout(timeout, reply).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => Err(HostError::ConnectionLost),
            Err(_) => {
                forget(&self.pending, id);
                Err(HostError::Timeout(method.to_owned()))
            }
        }
    }
}

async fn read_frames(reader: OwnedReadHalf, pending: Arc<Pending>, frames: mpsc::Sender<Frame>) {
    let mut reader = BufReader::with_capacity(64 * 1024, reader);
    let result: Result<(), HostError> = async {
        loop {
            let length = reader.read_u32_le().await?;
            if length == 0 || length > MAX_FRAME_BYTES {
                return Err(HostError::Protocol(format!("frame length {length}")));
            }
            let kind = reader.read_u8().await?;
            let mut payload = vec![0; length as usize - 1];
            reader.read_exact(&mut payload).await?;
            if kind == FRAME_CONTROL_RESPONSE {
                settle(&pending, &payload);
            } else if frames.send(Frame { kind, payload }).await.is_err() {
                return Ok(());
            }
        }
    }
    .await;
    if let Err(error) = result {
        tracing::warn!(%error, "a host connection ended");
    }
    // Dropping the senders fails every request still waiting.
    lock(&pending).take();
}

fn settle(pending: &Pending, payload: &[u8]) {
    let response = match serde_json::from_slice::<ControlResponse>(payload) {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(%error, "a host sent an unreadable control response");
            return;
        }
    };
    let Some(id) = response.id else {
        // A request the host couldn't parse has no ID to answer.
        tracing::warn!(error = ?response.error, "a host refused a request it couldn't read");
        return;
    };
    let Some(sender) = lock(pending).as_mut().and_then(|map| map.remove(&id)) else {
        return;
    };
    let _ = sender.send(match response.error {
        Some(message) => Err(match response.error_reason {
            Some(reason) => HostError::StartRefused { message, reason },
            None => HostError::Refused(message),
        }),
        None => Ok(response.result),
    });
}

fn forget(pending: &Pending, id: u64) {
    if let Some(map) = lock(pending).as_mut() {
        map.remove(&id);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // The map holds no invariant a panicking holder could break.
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
