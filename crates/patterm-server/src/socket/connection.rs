use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket};
use patterm_protocol::socket::{SocketReply, SocketRequest};
use serde_json::Value;
use tokio::sync::watch;
use tokio::task::JoinSet;

use super::operations::{Access, Caller, Lane, Operation};
use super::{
    Admission, ClientId, Inbox, MAX_QUEUED_BYTES, PASSWORD_CHANGED, Shutdown, Sockets, lock,
    message_size,
};
use crate::app::App;
use crate::error::AppError;

/// Requests one client may have waiting or running.
const MAX_PENDING: usize = 128;
/// [`Lane::Concurrent`] requests that run at once for one client.
const MAX_CONCURRENT: usize = 4;
/// A client that doesn't answer a ping by the next one is dropped.
const HEARTBEAT: Duration = Duration::from_secs(15);
/// Bytes sent between the pings that measure how far a client has read. Less
/// than `CAUGHT_UP_BYTES`, as what follows the last ping isn't confirmed.
pub const CONFIRM_BYTES: usize = 16 * 1024;

type Job = Pin<Box<dyn Future<Output = ()> + Send>>;

/// The ping payload for `sent` bytes; its pong returns it.
pub fn sent_payload(sent: usize) -> Bytes {
    Bytes::copy_from_slice(&sent.to_le_bytes())
}

/// The bytes a pong says were read, if it answers a [`sent_payload`].
pub fn read_payload(payload: &[u8]) -> Option<usize> {
    payload.try_into().map(usize::from_le_bytes).ok()
}

/// Serves one client until it leaves or the server drops it.
pub async fn serve(
    mut socket: WebSocket,
    app: App,
    name: Option<String>,
    still_valid: impl FnOnce() -> bool + Send + 'static,
) {
    let sockets = app.sockets.clone();
    let (client, mut inbox) = match sockets.connect_browser(name, still_valid) {
        Admission::Accepted(client, inbox) => (client, inbox),
        Admission::Busy => return,
        Admission::Refused => {
            let _ = tokio::time::timeout(
                HEARTBEAT,
                socket.send(Message::Close(Some(CloseFrame {
                    code: PASSWORD_CHANGED,
                    reason: "Sign in again".into(),
                }))),
            )
            .await;
            return;
        }
    };
    let mut connection = Connection {
        app,
        client,
        sockets: sockets.clone(),
        load: Arc::default(),
        lanes: HashMap::new(),
        tasks: JoinSet::new(),
        memberships: HashMap::new(),
    };
    let ended = connection.pump(&mut socket, &mut inbox).await;
    drop(inbox);
    sockets.notify_closing();
    if let Some(frame) = ended.and_then(Shutdown::close_frame) {
        let _ = tokio::time::timeout(HEARTBEAT, socket.send(frame)).await;
    }
    drop(socket);

    // Requests still queued are dropped; the client has already said they
    // weren't sent. Those running finish before the client is forgotten.
    connection.load.closed.store(true, Ordering::Relaxed);
    while connection.tasks.join_next().await.is_some() {}
    sockets.disconnect(client);
}

struct Connection {
    app: App,
    client: ClientId,
    sockets: Sockets,
    load: Arc<Load>,
    /// The ordered lane of each process with requests waiting or running.
    /// One each, so a slow agent or paired host holds up only itself.
    /// Requests that name no process share the lane `None`.
    lanes: HashMap<Option<String>, ProcessLane>,
    tasks: JoinSet<()>,
    // One tail per outstanding membership change, bounded by MAX_PENDING.
    memberships: HashMap<String, watch::Receiver<()>>,
}

#[derive(Default)]
struct Load {
    pending: AtomicUsize,
    pending_bytes: AtomicUsize,
    concurrent: AtomicUsize,
    closed: AtomicBool,
}

/// One process's ordered requests.
struct ProcessLane {
    /// Drops once the last request in the lane has ended.
    tail: watch::Receiver<()>,
    load: Arc<LaneLoad>,
}

#[derive(Default)]
struct LaneLoad {
    /// Requests waiting or running.
    ordered: AtomicUsize,
    /// Whether the one running is [`Lane::Interruptible`].
    interruptible: Mutex<bool>,
    /// Held by an interrupt while it runs.
    interrupt: Arc<tokio::sync::Mutex<()>>,
}

impl Connection {
    /// Moves messages both ways until the connection ends. Returns how the
    /// server ended it, or `None` when the client did.
    async fn pump(&mut self, socket: &mut WebSocket, inbox: &mut Inbox) -> Option<Shutdown> {
        let mut heartbeat = tokio::time::interval(HEARTBEAT);
        heartbeat.reset();
        let mut answered = true;
        // A ping carries the bytes sent before it, and its pong returns them
        // once the client has read that far, through any proxy between.
        let (mut sent, mut pinged, mut read) = (0_usize, 0_usize, 0_usize);
        loop {
            tokio::select! {
                biased;
                changed = inbox.shutdown.changed() => {
                    let how = match changed {
                        Ok(()) => *inbox.shutdown.borrow(),
                        Err(_) => Some(Shutdown::Terminate),
                    };
                    // A close is graceful: what was queued before it goes first.
                    if matches!(how, Some(Shutdown::Close(..))) {
                        while let Ok(message) = inbox.messages.try_recv() {
                            if socket.send(message).await.is_err() {
                                return None;
                            }
                        }
                    }
                    return how;
                }
                // Before the heartbeat and what's queued, so a pong or keystroke
                // that has arrived counts however much is waiting to go out.
                incoming = socket.recv() => match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if !self.receive(text).await {
                            return Some(Shutdown::Terminate);
                        }
                    }
                    Some(Ok(Message::Pong(payload))) => {
                        answered = true;
                        // A pong never confirms more than was sent.
                        if let Some(total) = read_payload(&payload)
                            && (read..=sent).contains(&total)
                        {
                            inbox.read(total - read);
                            read = total;
                        }
                    }
                    // axum answers pings itself.
                    Some(Ok(Message::Ping(_))) => {}
                    // Binary messages, a close, an error or the end.
                    _ => return None,
                },
                _ = heartbeat.tick() => {
                    if !answered {
                        return Some(Shutdown::Terminate);
                    }
                    if let Err(ended) = send(socket, &mut inbox.shutdown, Message::Ping(sent_payload(sent))).await {
                        return ended;
                    }
                    pinged = sent;
                    answered = false;
                }
                Some(message) = inbox.messages.recv() => {
                    let size = message_size(&message);
                    let result = send(socket, &mut inbox.shutdown, message).await;
                    inbox.left(size);
                    if let Err(ended) = result {
                        return ended;
                    }
                    sent += size;
                    if sent - pinged >= CONFIRM_BYTES {
                        if let Err(ended) = send(socket, &mut inbox.shutdown, Message::Ping(sent_payload(sent))).await {
                            return ended;
                        }
                        pinged = sent;
                    }
                }
            }
        }
    }

    /// Takes one request. Returns false when the client has sent more than it
    /// may have pending, and must be dropped.
    async fn receive(&mut self, text: Utf8Bytes) -> bool {
        while self.tasks.try_join_next().is_some() {}
        let pending = Pending::new(&self.load, text.len());
        if self.load.pending.load(Ordering::Relaxed) > MAX_PENDING
            || self.load.pending_bytes.load(Ordering::Relaxed) > MAX_QUEUED_BYTES
        {
            return false;
        }
        let request: SocketRequest = match serde_json::from_str(&text) {
            Ok(request) => request,
            Err(error) => {
                self.refuse(None, error.to_string());
                return true;
            }
        };
        let Some(operation) = self.sockets.operations().get(&request.channel).cloned() else {
            self.refuse(Some(request.id), "Unknown operation".to_owned());
            return true;
        };
        let process_id = request
            .args
            .get("process_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if operation.access == Access::Controller && process_id.is_none() {
            self.refuse(Some(request.id), "process_id is required".to_owned());
            return true;
        }
        let lane = operation.lane;
        let id = request.id;
        // Register before spawning so a quick Back cannot run before its
        // subscribe. Different threads and local transcript reads still overlap.
        let mut previous = None;
        let mut membership = None;
        if request.channel == "patterm:agent:subscribe"
            && let Some(key) = &process_id
        {
            self.memberships
                .retain(|_, tail| tail.has_changed().is_ok());
            let (done, tail) = watch::channel(());
            previous = self.memberships.insert(key.clone(), tail);
            membership = Some(done);
        }
        let turns = self.lane(process_id.as_ref());
        let mut job = self.job(
            operation,
            request,
            process_id.clone(),
            Arc::clone(&turns),
            pending,
            membership,
        );
        if let Some(mut previous) = previous {
            job = Box::pin(async move {
                let _ = previous.changed().await;
                job.await;
            });
        }
        if lane == Lane::Unordered && !self.sockets.stopping() {
            job.await;
        } else {
            self.schedule(lane, id, process_id, &turns, job);
        }
        true
    }

    /// The ordered lane for `process_id`, forgetting those that have emptied.
    fn lane(&mut self, process_id: Option<&String>) -> Arc<LaneLoad> {
        self.lanes.retain(|_, lane| lane.tail.has_changed().is_ok());
        self.lanes
            .get(&process_id.cloned())
            .map(|lane| Arc::clone(&lane.load))
            .unwrap_or_default()
    }

    fn job(
        &self,
        operation: Operation,
        request: SocketRequest,
        process_id: Option<String>,
        turns: Arc<LaneLoad>,
        pending: Pending,
        membership: Option<watch::Sender<()>>,
    ) -> Job {
        let (app, client, sockets, load) = (
            self.app.clone(),
            self.client,
            self.sockets.clone(),
            Arc::clone(&self.load),
        );
        Box::pin(async move {
            let _pending = pending;
            if load.closed.load(Ordering::Relaxed) {
                return;
            }
            let interruptible = operation.lane == Lane::Interruptible;
            if interruptible {
                *lock(&turns.interruptible) = true;
            }
            let result = async {
                if operation.access == Access::Controller {
                    let process_id = process_id.as_deref().unwrap_or_default();
                    let subject = super::Controlled::of(&app, &request.channel, process_id);
                    if let Err(refused) = sockets.check_control(client, process_id, subject) {
                        return Err(match crate::relay::away(&app, process_id).await {
                            Some(away) => Failed::There(away),
                            None => Failed::Here(refused),
                        });
                    }
                }
                let caller = Caller {
                    app: app.clone(),
                    client,
                    sockets: sockets.clone(),
                    relayed: false,
                    membership,
                };
                // A paired host's process runs there (`relay`), in this lane.
                match crate::relay::socket(&caller, &request.channel, &request.args).await {
                    Some(relayed) => relayed.map_err(Failed::There),
                    None => (operation.handler)(caller, request.args)
                        .await
                        .map_err(Failed::Here),
                }
            }
            .await;
            if interruptible {
                *lock(&turns.interruptible) = false;
                // An interrupt that overtook this request ends before the next
                // request starts, so it can't stop a later turn.
                drop(turns.interrupt.lock().await);
            }
            let reply = match result {
                Ok(result) => SocketReply::Result {
                    id: request.id,
                    result,
                },
                Err(Failed::Here(error)) => SocketReply::Error {
                    id: Some(request.id),
                    error: shown(error),
                },
                // Already sanitised by the relay: socket relays are
                // message-only.
                Err(Failed::There(message)) => SocketReply::Error {
                    id: Some(request.id),
                    error: message,
                },
            };
            sockets.reply(client, &reply);
        })
    }

    fn schedule(
        &mut self,
        lane: Lane,
        id: u64,
        process_id: Option<String>,
        turns: &Arc<LaneLoad>,
        job: Job,
    ) {
        let load = &self.load;
        // Once stopping, everything waits its turn, which stopping drains.
        if !self.sockets.stopping() {
            match lane {
                Lane::Interrupt => {
                    let running = lock(&turns.interruptible);
                    if *running && turns.ordered.load(Ordering::Relaxed) == 1 {
                        match Arc::clone(&turns.interrupt).try_lock_owned() {
                            Ok(held) => {
                                self.tasks.spawn(async move {
                                    job.await;
                                    drop(held);
                                });
                            }
                            Err(_) => {
                                drop(running);
                                self.refuse(Some(id), "Stop is already in progress".to_owned());
                            }
                        }
                        return;
                    }
                }
                Lane::Concurrent if load.concurrent.load(Ordering::Relaxed) < MAX_CONCURRENT => {
                    let held = Held::new(load, |load| &load.concurrent);
                    self.tasks.spawn(async move {
                        job.await;
                        drop(held);
                    });
                    return;
                }
                _ => {}
            }
        }
        let held = (lane != Lane::Unordered).then(|| Held::new(turns, |turns| &turns.ordered));
        // Dropped when the job ends, or panics, which starts the next.
        let (done, tail) = watch::channel(());
        let load = Arc::clone(turns);
        let previous = self.lanes.insert(process_id, ProcessLane { tail, load });
        self.tasks.spawn(async move {
            if let Some(mut previous) = previous {
                let _ = previous.tail.changed().await;
            }
            job.await;
            drop(held);
            drop(done);
        });
    }

    fn refuse(&self, id: Option<u64>, error: String) {
        self.sockets
            .reply(self.client, &SocketReply::Error { id, error });
    }
}

enum Failed {
    Here(AppError),
    There(String),
}

/// What the client sees of a failed request: the message of one it caused,
/// or "Server Error" for a fault, which is logged.
fn shown(error: AppError) -> String {
    if error.status_code().is_client_error() {
        error.client_message()
    } else {
        tracing::error!(%error, "socket operation failed");
        "Server Error".to_owned()
    }
}

/// One received request, counted until it has run or been dropped.
struct Pending {
    load: Arc<Load>,
    bytes: usize,
}

impl Pending {
    fn new(load: &Arc<Load>, bytes: usize) -> Self {
        load.pending.fetch_add(1, Ordering::Relaxed);
        load.pending_bytes.fetch_add(bytes, Ordering::Relaxed);
        Self {
            load: Arc::clone(load),
            bytes,
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.load.pending.fetch_sub(1, Ordering::Relaxed);
        self.load
            .pending_bytes
            .fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

/// One count in a lane, given back when dropped.
struct Held<T> {
    load: Arc<T>,
    counter: fn(&T) -> &AtomicUsize,
}

impl<T> Held<T> {
    fn new(load: &Arc<T>, counter: fn(&T) -> &AtomicUsize) -> Self {
        counter(load).fetch_add(1, Ordering::Relaxed);
        Self {
            load: Arc::clone(load),
            counter,
        }
    }
}

impl<T> Drop for Held<T> {
    fn drop(&mut self) {
        (self.counter)(&self.load).fetch_sub(1, Ordering::Relaxed);
    }
}

/// Sends one message. A client that has stopped reading would hold the send
/// until TCP gives up, and with it this client's reads, heartbeat and
/// shutdown, so a send ends after a heartbeat, or at once when the client is
/// being dropped. A graceful close lets the send finish first, so its close
/// frame follows a whole message.
async fn send(
    socket: &mut WebSocket,
    shutdown: &mut watch::Receiver<Option<Shutdown>>,
    message: Message,
) -> Result<(), Option<Shutdown>> {
    let sending = tokio::time::timeout(HEARTBEAT, socket.send(message));
    tokio::pin!(sending);
    loop {
        tokio::select! {
            biased;
            sent = &mut sending => {
                return match sent {
                    Ok(Ok(())) => match *shutdown.borrow() {
                        // Seen here, so the pump won't hear of it again.
                        Some(ended) => Err(Some(ended)),
                        None => Ok(()),
                    },
                    Ok(Err(_)) => Err(None),
                    Err(_) => Err(Some(Shutdown::Terminate)),
                };
            }
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() == Some(Shutdown::Terminate) {
                    return Err(Some(Shutdown::Terminate));
                }
            }
        }
    }
}
