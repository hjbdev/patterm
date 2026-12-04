//! The `/api/events` WebSocket: events for every client, and the requests
//! that need ordering or control ownership.
//!
//! - **Outboxes.** Each client's messages wait in a bounded queue. A client
//!   that falls 4 MiB behind, or takes longer than a heartbeat to accept one
//!   message, is disconnected; it reconnects and reads what it needs again,
//!   so nothing buffers without a bound.
//! - **Control.** One client at a time controls each process it subscribes
//!   to. Every operation registered as [`Access::Controller`] is checked here,
//!   in one place, before it runs.
//! - **Operations.** Each milestone adds its socket operations to the
//!   [`Operations`] that `configure` builds; [`connection`] runs them in
//!   their [`Lane`].

mod connection;
mod operations;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes};
use axum::http::StatusCode;
use patterm_protocol::socket::{ControlChange, ServerEvent, SocketReply};
use tokio::sync::{Notify, mpsc, watch};

pub use connection::serve;
pub use operations::{Access, Caller, Lane, Operations};

/// Open sockets, as many as the TypeScript server allowed.
const MAX_CLIENTS: usize = 32;
/// Bytes waiting for one client before it counts as too slow.
const MAX_QUEUED_BYTES: usize = 4 * 1024 * 1024;
/// Messages waiting for one client, whatever their size.
const MAX_QUEUED_MESSAGES: usize = 1024;
/// Processes one client may subscribe to at once.
const MAX_SUBSCRIPTIONS: usize = 32;
/// The password changed; the browser reconnects and signs in again.
pub const PASSWORD_CHANGED: u16 = 4001;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClientId(u64);

/// The connected clients. Cheap to clone; clones share them.
#[derive(Clone)]
pub struct Sockets(Arc<Shared>);

struct Shared {
    operations: Operations,
    next_id: AtomicU64,
    stopping: AtomicBool,
    clients: Mutex<HashMap<ClientId, Outbox>>,
    /// Notified whenever a client leaves, for [`Sockets::stop`].
    left: Notify,
    control: Mutex<Control>,
    /// Told which processes a leaving client was the last to subscribe to.
    released: OnceLock<Box<dyn Fn(Vec<String>) + Send + Sync>>,
}

/// Who controls each process, and what each client subscribes to.
#[derive(Default)]
struct Control {
    owners: HashMap<String, ClientId>,
    subscriptions: HashMap<ClientId, HashSet<String>>,
}

/// How a client's connection ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shutdown {
    /// Drop it without a close handshake: it's too slow, or the server stops.
    Terminate,
    Close(u16, &'static str),
}

/// The sending half of one client's queue.
#[derive(Clone)]
struct Outbox {
    messages: mpsc::Sender<Message>,
    queued_bytes: Arc<AtomicUsize>,
    shutdown: Arc<watch::Sender<Option<Shutdown>>>,
}

/// The receiving half, owned by the client's connection.
struct Inbox {
    messages: mpsc::Receiver<Message>,
    queued_bytes: Arc<AtomicUsize>,
    shutdown: watch::Receiver<Option<Shutdown>>,
}

impl Sockets {
    pub fn new(operations: Operations) -> Self {
        Self(Arc::new(Shared {
            operations,
            next_id: AtomicU64::new(0),
            stopping: AtomicBool::new(false),
            clients: Mutex::default(),
            left: Notify::new(),
            control: Mutex::default(),
            released: OnceLock::new(),
        }))
    }

    /// Sets what to do when a client leaves: `hook` gets the processes it
    /// was the last subscriber of. Set once, at start-up.
    pub fn on_released(&self, hook: impl Fn(Vec<String>) + Send + Sync + 'static) {
        if self.0.released.set(Box::new(hook)).is_err() {
            tracing::error!("the socket release hook was set twice");
        }
    }

    /// Whether any client subscribes to a process.
    pub fn subscribed(&self, process_id: &str) -> bool {
        lock(&self.0.control).subscribed(process_id)
    }

    /// Whether the transport is still open, even if requests are draining.
    pub fn connected(&self, client: ClientId) -> bool {
        lock(&self.0.clients)
            .get(&client)
            .is_some_and(|outbox| !outbox.messages.is_closed())
    }

    /// Whether this client subscribes to a process.
    pub fn client_subscribed(&self, client: ClientId, process_id: &str) -> bool {
        lock(&self.0.control)
            .subscriptions
            .get(&client)
            .is_some_and(|subscriptions| subscriptions.contains(process_id))
    }

    /// Sends a terminal's binary frame to each client subscribed to it.
    pub fn send_frame(&self, process_id: &str, frame: Bytes) {
        for client in lock(&self.0.control).subscribers(process_id) {
            self.push(client, Message::Binary(frame.clone()));
        }
    }

    pub fn send_to_subscribers(&self, process_id: &str, event: &ServerEvent) {
        let Some(text) = encode(event) else { return };
        for client in lock(&self.0.control).subscribers(process_id) {
            self.push(client, Message::Text(text.clone()));
        }
    }

    /// Sends an event to the client controlling a process, if one does.
    pub fn send_to_controller(&self, process_id: &str, event: &ServerEvent) {
        let owner = lock(&self.0.control).owners.get(process_id).copied();
        if let Some(owner) = owner {
            self.send(owner, event);
        }
    }

    /// Whether another client can connect now.
    pub fn accepting(&self) -> bool {
        !self.0.stopping.load(Ordering::Relaxed) && lock(&self.0.clients).len() < MAX_CLIENTS
    }

    /// Sends an event to every client.
    pub fn broadcast(&self, event: &ServerEvent) {
        let Some(text) = encode(event) else { return };
        for outbox in lock(&self.0.clients).values() {
            outbox.push(Message::Text(text.clone()));
        }
    }

    pub fn send(&self, client: ClientId, event: &ServerEvent) {
        if let Some(text) = encode(event) {
            self.push(client, Message::Text(text));
        }
    }

    /// Closes every connection with `code`. Clients reconnect.
    pub fn close_all(&self, code: u16, reason: &'static str) {
        for outbox in lock(&self.0.clients).values() {
            outbox.end(Shutdown::Close(code, reason));
        }
    }

    /// Refuses new connections, drops the open ones, and waits until each
    /// has finished the requests it had already started.
    pub async fn stop(&self) {
        self.0.stopping.store(true, Ordering::Relaxed);
        loop {
            let left = self.0.left.notified();
            {
                let clients = lock(&self.0.clients);
                if clients.is_empty() {
                    return;
                }
                for outbox in clients.values() {
                    outbox.end(Shutdown::Terminate);
                }
            }
            left.await;
        }
    }

    /// Subscribes a client to a process's events. The first subscriber of a
    /// process nobody controls takes control. Returns whether it controls it.
    pub fn subscribe(&self, client: ClientId, process_id: &str) -> laravel::Result<bool> {
        let (controlling, changes) = {
            let mut control = lock(&self.0.control);
            let subscriptions = control.subscriptions.entry(client).or_default();
            if subscriptions.len() >= MAX_SUBSCRIPTIONS && !subscriptions.contains(process_id) {
                return Err(laravel::abort_with(
                    StatusCode::CONFLICT,
                    "Too many terminal subscriptions",
                ));
            }
            subscriptions.insert(process_id.to_owned());
            let owner = *control
                .owners
                .entry(process_id.to_owned())
                .or_insert(client);
            (owner == client, control.changes(process_id))
        };
        self.deliver(changes);
        Ok(controlling)
    }

    pub fn unsubscribe(&self, client: ClientId, process_id: &str) {
        let changes = {
            let mut control = lock(&self.0.control);
            if let Some(subscriptions) = control.subscriptions.get_mut(&client) {
                subscriptions.remove(process_id);
            }
            if control.owners.get(process_id) == Some(&client) {
                control.owners.remove(process_id);
            }
            control.changes(process_id)
        };
        self.deliver(changes);
    }

    /// Gives a subscribed client control of a process, from whoever had it.
    pub fn take_control(&self, client: ClientId, process_id: &str) -> laravel::Result<()> {
        let changes = {
            let mut control = lock(&self.0.control);
            if !control
                .subscriptions
                .get(&client)
                .is_some_and(|subscriptions| subscriptions.contains(process_id))
            {
                return Err(laravel::abort_with(
                    StatusCode::CONFLICT,
                    "Subscribe before taking terminal control",
                ));
            }
            control.owners.insert(process_id.to_owned(), client);
            control.changes(process_id)
        };
        self.deliver(changes);
        Ok(())
    }

    /// The control gate. A client that doesn't control the process is told
    /// so, which corrects a stale view, and refused.
    fn check_control(&self, client: ClientId, process_id: &str) -> laravel::Result<()> {
        let owner = lock(&self.0.control).owners.get(process_id).copied();
        if owner == Some(client) {
            return Ok(());
        }
        self.send(
            client,
            &ServerEvent::TerminalControl(ControlChange {
                process_id: process_id.to_owned(),
                controlling: false,
            }),
        );
        Err(laravel::abort_with(
            StatusCode::CONFLICT,
            "Take control of this terminal first",
        ))
    }

    fn connect(&self) -> Option<(ClientId, Inbox)> {
        let mut clients = lock(&self.0.clients);
        if self.0.stopping.load(Ordering::Relaxed) || clients.len() >= MAX_CLIENTS {
            return None;
        }
        let id = ClientId(self.0.next_id.fetch_add(1, Ordering::Relaxed));
        let (messages, receiver) = mpsc::channel(MAX_QUEUED_MESSAGES);
        let (shutdown, watching) = watch::channel(None);
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        clients.insert(
            id,
            Outbox {
                messages,
                queued_bytes: Arc::clone(&queued_bytes),
                shutdown: Arc::new(shutdown),
            },
        );
        Some((
            id,
            Inbox {
                messages: receiver,
                queued_bytes,
                shutdown: watching,
            },
        ))
    }

    /// Forgets a client once its connection has finished, releasing what it
    /// controlled.
    fn disconnect(&self, client: ClientId) {
        let (changes, released) = {
            let mut control = lock(&self.0.control);
            let subscriptions = control.subscriptions.remove(&client).unwrap_or_default();
            control.owners.retain(|_, owner| *owner != client);
            let changes = subscriptions
                .iter()
                .flat_map(|process_id| control.changes(process_id))
                .collect::<Vec<_>>();
            let released = subscriptions
                .into_iter()
                .filter(|process_id| !control.subscribed(process_id))
                .collect::<Vec<_>>();
            (changes, released)
        };
        lock(&self.0.clients).remove(&client);
        self.deliver(changes);
        if let Some(hook) = self.0.released.get()
            && !released.is_empty()
        {
            hook(released);
        }
        self.0.left.notify_waiters();
    }

    /// A reply too large for the outbox would drop the client, which would
    /// ask again on reconnecting, so it's refused instead. Large reads belong
    /// on HTTP.
    fn reply(&self, client: ClientId, reply: &SocketReply) {
        let Some(mut text) = encode(reply) else {
            return;
        };
        if text.len() > MAX_QUEUED_BYTES / 2 {
            let id = match reply {
                SocketReply::Result { id, .. } => Some(*id),
                SocketReply::Error { id, .. } => *id,
            };
            let refused = SocketReply::Error {
                id,
                error: "The reply is too large for the live connection".to_owned(),
            };
            let Some(refused) = encode(&refused) else {
                return;
            };
            text = refused;
        }
        self.push(client, Message::Text(text));
    }

    fn push(&self, client: ClientId, message: Message) {
        if let Some(outbox) = lock(&self.0.clients).get(&client) {
            outbox.push(message);
        }
    }

    fn deliver(&self, changes: Vec<(ClientId, ServerEvent)>) {
        for (client, event) in changes {
            self.send(client, &event);
        }
    }

    fn operations(&self) -> &Operations {
        &self.0.operations
    }

    fn stopping(&self) -> bool {
        self.0.stopping.load(Ordering::Relaxed)
    }
}

impl Control {
    fn subscribed(&self, process_id: &str) -> bool {
        self.subscriptions
            .values()
            .any(|subscriptions| subscriptions.contains(process_id))
    }

    fn subscribers(&self, process_id: &str) -> Vec<ClientId> {
        self.subscriptions
            .iter()
            .filter(|(_, subscriptions)| subscriptions.contains(process_id))
            .map(|(client, _)| *client)
            .collect()
    }

    /// The control state of a process, for each client subscribed to it.
    fn changes(&self, process_id: &str) -> Vec<(ClientId, ServerEvent)> {
        let owner = self.owners.get(process_id).copied();
        self.subscribers(process_id)
            .into_iter()
            .map(|client| {
                let change = ControlChange {
                    process_id: process_id.to_owned(),
                    controlling: owner == Some(client),
                };
                (client, ServerEvent::TerminalControl(change))
            })
            .collect()
    }
}

impl Outbox {
    /// Queues a message, or drops the client when its queue is full.
    fn push(&self, message: Message) {
        let size = message_size(&message);
        let queued = self.queued_bytes.fetch_add(size, Ordering::Relaxed) + size;
        if queued > MAX_QUEUED_BYTES || self.messages.try_send(message).is_err() {
            self.end(Shutdown::Terminate);
        }
    }

    /// The first way to end wins.
    fn end(&self, how: Shutdown) {
        self.shutdown.send_if_modified(|current| {
            let first = current.is_none();
            if first {
                *current = Some(how);
            }
            first
        });
    }
}

impl Shutdown {
    fn close_frame(self) -> Option<Message> {
        match self {
            Self::Terminate => None,
            Self::Close(code, reason) => Some(Message::Close(Some(CloseFrame {
                code,
                reason: reason.into(),
            }))),
        }
    }
}

fn message_size(message: &Message) -> usize {
    match message {
        Message::Text(text) => text.len(),
        Message::Binary(bytes) => bytes.len(),
        _ => 0,
    }
}

fn encode(value: &impl serde::Serialize) -> Option<Utf8Bytes> {
    match serde_json::to_string(value) {
        Ok(text) => Some(text.into()),
        Err(error) => {
            tracing::error!(%error, "a socket message could not be encoded");
            None
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
