//! The `/api/events` WebSocket: events for every client, and the requests
//! that need ordering or control ownership.
//!
//! - **Outboxes.** Each client's messages wait in a bounded queue. A client
//!   that falls 4 MiB behind, or takes longer than a heartbeat to accept one
//!   message, is disconnected; it reconnects and reads what it needs again,
//!   so nothing buffers without a bound. Terminal frames stop well before
//!   that: a client that falls [`BEHIND_BYTES`] behind misses them, then gets
//!   one fresh screen once it has caught up.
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
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes};
use axum::http::StatusCode;
use patterm_protocol::socket::{ControlChange, ServerEvent, SocketReply};
use tokio::sync::{Notify, mpsc, watch};

use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::util::lock;
pub use connection::{CONFIRM_BYTES, read_payload, sent_payload, serve};
pub use operations::{Access, Caller, Lane, Operations};

/// What a controller-gated request writes to, for the refusal's wording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Controlled {
    /// An Integrated agent's conversation, here or on a paired host.
    Agent,
    /// A PTY: a shell, command process or TUI agent.
    Terminal,
}

/// The refusals the control gate gives. A paired host on an older version
/// says "terminal" for agents too.
pub const AGENT_CONTROL_REQUIRED: &str = "Take control of this agent first";
pub const TERMINAL_CONTROL_REQUIRED: &str = "Take control of this terminal first";

impl Controlled {
    /// Agent requests, and any request for a process that is an Integrated
    /// agent here or a paired host's conversation, are about an agent.
    pub fn of(app: &App, channel: &str, process_id: &str) -> Self {
        if channel.starts_with("patterm:agent:")
            || app.agents.session_of(process_id).is_some()
            || crate::relay::conversations::is(&app.peers, process_id)
        {
            Self::Agent
        } else {
            Self::Terminal
        }
    }

    pub fn required(self) -> &'static str {
        match self {
            Self::Agent => AGENT_CONTROL_REQUIRED,
            Self::Terminal => TERMINAL_CONTROL_REQUIRED,
        }
    }

    /// Whether a paired host's refusal says this host's control lapsed.
    pub fn is_refusal(message: &str) -> bool {
        message == AGENT_CONTROL_REQUIRED || message == TERMINAL_CONTROL_REQUIRED
    }
}

/// Open sockets, as many as the TypeScript server allowed.
const MAX_CLIENTS: usize = 32;
/// Bytes waiting for one client before it counts as too slow.
const MAX_QUEUED_BYTES: usize = 4 * 1024 * 1024;
/// Bytes waiting for a paired host's client. Its messages go straight on to
/// the link, which has its own egress bound, so it holds what one frame
/// carries: a screen that fits a browser here fits this.
const MAX_PEER_QUEUED_BYTES: usize = 16 * 1024 * 1024;
/// Bytes one client may have left to read, besides one full screen, before it
/// misses terminal frames. Replies and typing wait behind them.
const BEHIND_BYTES: usize = 64 * 1024;
/// Bytes left to read when such a client has caught up.
const CAUGHT_UP_BYTES: usize = 32 * 1024;
/// A fresh screen that hasn't arrived by now may be asked for again.
const REFRESH_PATIENCE: Duration = Duration::from_secs(5);
/// Messages waiting for one client, whatever their size.
const MAX_QUEUED_MESSAGES: usize = 1024;
/// Processes one client may subscribe to at once.
const MAX_SUBSCRIPTIONS: usize = 32;
/// A paired host subscribes for every browser it has, so it may hold more.
const MAX_PEER_SUBSCRIPTIONS: usize = 256;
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
    control_rev: watch::Sender<u64>,
    /// Told which processes a leaving client was the last to subscribe to.
    released: OnceLock<Box<dyn Fn(Vec<String>) + Send + Sync>>,
    /// Asks a terminal for a fresh screen.
    refresh: OnceLock<Box<dyn Fn(String) + Send + Sync>>,
}

/// Who controls each process, and what each client subscribes to.
#[derive(Default)]
struct Control {
    sample: u64,
    remote_samples: HashMap<String, RemoteSample>,
    owners: HashMap<String, ClientId>,
    subscriptions: HashMap<ClientId, HashSet<String>>,
    /// Paired hosts' clients (`relay::serve`), which hold more subscriptions.
    peers: HashSet<ClientId>,
}

#[derive(Default)]
struct RemoteSample {
    generation: u64,
    latest: u64,
    // A grant push only names this host. The explicit take reply names
    // the browser here, so only another take or loss supersedes that part.
    last_transfer: u64,
}

/// How a client's connection ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shutdown {
    /// Drop it without a close handshake: it's too slow, or the server stops.
    Terminate,
    Close(u16, &'static str),
}

/// How far behind one client is, shared by both halves of its queue.
#[derive(Default)]
struct Backlog {
    /// Bytes waiting here.
    queued: AtomicUsize,
    /// Those, and the bytes on their way: a slow network holds megabytes,
    /// which everything sent after them waits behind.
    unread: AtomicUsize,
    /// The size of the last full screen sent. One over the limit by itself
    /// would otherwise put the client behind again, so it would only ever get
    /// full screens.
    screen: AtomicUsize,
    /// Terminals whose frames the client has missed, and when a fresh screen
    /// was asked for.
    missed: Mutex<HashMap<String, Option<Instant>>>,
}

impl Backlog {
    /// Whether the client gets this terminal frame. Damage applies only on
    /// top of the frames before it, so after a miss it waits for a snapshot.
    fn takes_frame(&self, process_id: &str, size: usize, snapshot: bool) -> bool {
        // Read under the lock, which `due` also takes after a message is read,
        // so the last message read can't overlook a miss.
        let mut missed = lock(&self.missed);
        let screen = if snapshot {
            size
        } else {
            self.screen.load(Ordering::Relaxed)
        };
        let unread = self.unread.load(Ordering::Relaxed);
        // One that has caught up takes a frame of any size.
        if unread > CAUGHT_UP_BYTES && unread + size > BEHIND_BYTES + screen {
            let asked = missed.entry(process_id.to_owned()).or_default();
            if snapshot {
                *asked = None;
            }
            return false;
        }
        if snapshot {
            self.screen.store(size, Ordering::Relaxed);
            missed.remove(process_id);
            return true;
        }
        !missed.contains_key(process_id)
    }

    /// The terminals to ask for a fresh screen, once the client has caught up.
    fn due(&self) -> Vec<String> {
        let mut missed = lock(&self.missed);
        if self.unread.load(Ordering::Relaxed) > CAUGHT_UP_BYTES {
            return Vec::new();
        }
        missed
            .iter_mut()
            .filter(|(_, asked)| asked.is_none_or(|asked| asked.elapsed() >= REFRESH_PATIENCE))
            .map(|(process_id, asked)| {
                *asked = Some(Instant::now());
                process_id.clone()
            })
            .collect()
    }
}

/// The sending half of one client's queue.
#[derive(Clone)]
struct Outbox {
    messages: mpsc::Sender<Message>,
    backlog: Arc<Backlog>,
    shutdown: Arc<watch::Sender<Option<Shutdown>>>,
    /// A paired host's client: it hears its terminals, not broadcasts.
    peer: bool,
    /// What the client calls itself, the same on each of its connections.
    name: Option<String>,
}

/// The receiving half, owned by the client's connection.
pub struct Inbox {
    messages: mpsc::Receiver<Message>,
    backlog: Arc<Backlog>,
    shutdown: watch::Receiver<Option<Shutdown>>,
    client: ClientId,
    sockets: Sockets,
}

impl Inbox {
    /// The next message for a paired host's client, or none once the
    /// client is being dropped.
    pub async fn next(&mut self) -> Option<Message> {
        tokio::select! {
            biased;
            changed = self.shutdown.changed() => {
                let _ = changed;
                None
            }
            message = self.messages.recv() => {
                let message = message?;
                let size = message_size(&message);
                self.left(size);
                self.read(size);
                Some(message)
            }
        }
    }

    /// Counts a message as sent.
    fn left(&self, size: usize) {
        self.backlog.queued.fetch_sub(size, Ordering::Relaxed);
    }

    /// Counts bytes as read by the client, and asks for the screens it missed
    /// if it has caught up.
    fn read(&self, size: usize) {
        self.backlog.unread.fetch_sub(size, Ordering::Relaxed);
        self.sockets.refresh_missed(self.client, &self.backlog);
    }
}

/// What opening a browser socket did.
enum Admission {
    Accepted(ClientId, Inbox),
    /// The server is stopping or has no room.
    Busy,
    /// The password generation changed after the upgrade was authorised.
    Refused,
}

/// Control of a process as a relayed request left: see
/// [`Sockets::refused_by_owner`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ControlFence {
    revision: u64,
    sample: Option<(u64, u64)>,
}

/// What [`Sockets::grant_remote`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteGrant {
    /// The client controls it now, or already did.
    Granted,
    /// The client no longer watches it.
    NotSubscribed,
    /// Another client here controls it.
    Taken,
    /// The link that granted it has closed.
    Closed,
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
            control_rev: watch::channel(0).0,
            released: OnceLock::new(),
            refresh: OnceLock::new(),
        }))
    }

    pub fn watch_control(&self) -> watch::Receiver<u64> {
        self.0.control_rev.subscribe()
    }

    pub(crate) fn notify_closing(&self) {
        self.bump_control_rev();
    }

    fn bump_control_rev(&self) {
        self.0
            .control_rev
            .send_modify(|rev| *rev = rev.wrapping_add(1));
    }

    /// Sets what to do when a client leaves: `hook` gets the processes it
    /// was the last subscriber of. Set once, at start-up.
    pub fn on_released(&self, hook: impl Fn(Vec<String>) + Send + Sync + 'static) {
        if self.0.released.set(Box::new(hook)).is_err() {
            tracing::error!("the socket release hook was set twice");
        }
    }

    /// Sets how to ask a terminal for a fresh screen, which reaches each of
    /// its subscribers through [`Sockets::send_frame`]. Set once, at start-up.
    pub fn on_refresh(&self, hook: impl Fn(String) + Send + Sync + 'static) {
        if self.0.refresh.set(Box::new(hook)).is_err() {
            tracing::error!("the terminal refresh hook was set twice");
        }
    }

    /// Asks for the screens a client missed, if it has caught up.
    fn refresh_missed(&self, client: ClientId, backlog: &Backlog) {
        for process_id in backlog.due() {
            if !self.client_subscribed(client, &process_id) {
                lock(&backlog.missed).remove(&process_id);
            } else if let Some(refresh) = self.0.refresh.get() {
                refresh(process_id);
            }
        }
    }

    /// Whether any client subscribes to a process.
    pub fn subscribed(&self, process_id: &str) -> bool {
        lock(&self.0.control).subscribed(process_id)
    }

    /// Keep a newer subscriber from racing the relay's last-viewer bookkeeping.
    /// The callback may lock relay state but must not call back into sockets.
    pub(crate) fn if_unsubscribed(&self, id: &str, release: impl FnOnce()) {
        let control = lock(&self.0.control);
        if !control.subscribed(id) {
            release();
        }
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

    /// Sends a terminal's binary frame to each client subscribed to it, except
    /// those too far behind to keep up.
    pub fn send_frame(&self, process_id: &str, frame: Bytes, snapshot: bool) {
        let mut missed = Vec::new();
        for client in lock(&self.0.control).subscribers(process_id) {
            let Some(outbox) = lock(&self.0.clients).get(&client).cloned() else {
                continue;
            };
            if outbox
                .backlog
                .takes_frame(process_id, frame.len(), snapshot)
            {
                outbox.push(Message::Binary(frame.clone()));
            } else {
                missed.push((client, outbox.backlog));
            }
        }
        // Normally the last message read asks; this asks again when that
        // request brought nothing.
        for (client, backlog) in missed {
            self.refresh_missed(client, &backlog);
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
        !self.0.stopping.load(Ordering::Relaxed) && browsers(&lock(&self.0.clients)) < MAX_CLIENTS
    }

    /// Sends an event to every browser.
    pub fn broadcast(&self, event: &ServerEvent) {
        let Some(text) = encode(event) else { return };
        for outbox in lock(&self.0.clients).values().filter(|outbox| !outbox.peer) {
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
        for outbox in lock(&self.0.clients).values().filter(|outbox| !outbox.peer) {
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
    pub fn subscribe(&self, client: ClientId, process_id: &str) -> AppResult<bool> {
        let (controlling, changes) = {
            let mut control = lock(&self.0.control);
            control.add_subscription(client, process_id)?;
            let owner = *control
                .owners
                .entry(process_id.to_owned())
                .or_insert(client);
            (owner == client, control.changes(process_id))
        };
        self.fenced(client, process_id)?;
        self.bump_control_rev();
        self.deliver(changes);
        Ok(controlling)
    }

    /// Subscribes a client to a paired host's process without giving it
    /// control: that host decides (`relay`). Returns whether it was new.
    pub fn subscribe_remote(
        &self,
        client: ClientId,
        process_id: &str,
        current: impl FnOnce() -> bool,
    ) -> AppResult<bool> {
        let added = {
            let mut control = lock(&self.0.control);
            if !current() {
                return Err(AppError::http(StatusCode::CONFLICT, "The link closed."));
            }
            control.add_subscription(client, process_id)?
        };
        self.fenced(client, process_id)?;
        Ok(added)
    }

    /// A subscription made for a client that has meanwhile left is undone:
    /// its leaving can't have released it. A paired host's request may
    /// outlive its link generation (PEER-V3, Fencing).
    fn fenced(&self, client: ClientId, process_id: &str) -> AppResult<()> {
        if lock(&self.0.clients).contains_key(&client) {
            return Ok(());
        }
        let released = {
            let mut control = lock(&self.0.control);
            control.subscriptions.remove(&client);
            control.owners.retain(|_, owner| *owner != client);
            !control.subscribed(process_id)
        };
        if released && let Some(hook) = self.0.released.get() {
            hook(vec![process_id.to_owned()]);
        }
        self.bump_control_rev();
        Err(AppError::http(StatusCode::CONFLICT, "The link closed."))
    }

    /// Sample ownership and order together. Peer requests and pushes can
    /// be delivered out of order even on the same connection.
    pub fn stamp_control(&self, client: ClientId, id: &str, data: &mut serde_json::Value) {
        let mut c = lock(&self.0.control);
        c.sample += 1;
        data["control_revision"] = c.sample.into();
        data["controlling"] = (c.owners.get(id) == Some(&client)).into();
    }

    pub fn remote_conversation_control(
        &self,
        id: &str,
        generation: u64,
        data: &serde_json::Value,
        preferred: Option<ClientId>,
        take: bool,
        current: impl FnOnce() -> bool,
    ) {
        let changes = {
            let mut c = lock(&self.0.control);
            if !current() {
                return;
            }
            let clients = c.subscribers(id);
            if clients.is_empty() {
                return;
            }
            let rev = data["control_revision"].as_u64().unwrap_or_default();
            let granted = data["controlling"] == true;
            let still_owned = c.owners.contains_key(id);
            let sample = c.remote_samples.entry(id.to_owned()).or_default();
            if sample.generation != generation {
                *sample = RemoteSample {
                    generation,
                    ..Default::default()
                };
            }
            if sample.latest != 0
                && rev <= sample.latest
                && !(take && granted && still_owned && rev > sample.last_transfer)
            {
                return;
            }
            sample.latest = sample.latest.max(rev);
            if take || !granted {
                sample.last_transfer = rev;
            }
            if granted {
                if c.owners.contains_key(id) && !take {
                    return;
                }
                if take && !preferred.is_some_and(|id| clients.contains(&id)) {
                    return;
                }
                let owner = preferred
                    .filter(|v| clients.contains(v))
                    .unwrap_or(clients[0]);
                c.owners.insert(id.to_owned(), owner);
            } else if c.owners.remove(id).is_none() {
                return;
            }
            c.changes(id)
        };
        self.bump_control_rev();
        self.deliver(changes);
    }

    /// Whether any client controls a process.
    pub fn controlled(&self, process_id: &str) -> bool {
        lock(&self.0.control).owners.contains_key(process_id)
    }

    /// Whether `client` controls a process.
    pub fn controls(&self, client: ClientId, process_id: &str) -> bool {
        lock(&self.0.control).owners.get(process_id) == Some(&client)
    }

    /// The client that controls a process, if any.
    pub fn controller(&self, process_id: &str) -> Option<ClientId> {
        lock(&self.0.control).owners.get(process_id).copied()
    }

    /// Gives a subscribed client control of a paired host's process, which
    /// that host granted, and tells the subscribers only if the owner
    /// changed. With `free`, only when no client here controls it.
    /// `current` says the link that granted it is still the host's; it is
    /// read under the control lock, so a link that closes meanwhile revokes
    /// after this grant rather than missing it.
    pub fn grant_remote(
        &self,
        client: ClientId,
        process_id: &str,
        free: bool,
        current: impl FnOnce() -> bool,
    ) -> RemoteGrant {
        let changes = {
            let mut control = lock(&self.0.control);
            if !control
                .subscriptions
                .get(&client)
                .is_some_and(|subscriptions| subscriptions.contains(process_id))
            {
                return RemoteGrant::NotSubscribed;
            }
            if !current() {
                return RemoteGrant::Closed;
            }
            match control.owners.get(process_id) {
                Some(owner) if *owner == client => return RemoteGrant::Granted,
                Some(_) if free => return RemoteGrant::Taken,
                _ => {}
            }
            control.owners.insert(process_id.to_owned(), client);
            control.changes(process_id)
        };
        self.bump_control_rev();
        self.deliver(changes);
        RemoteGrant::Granted
    }

    /// A browser here takes control of a paired host's process that host
    /// just handed over, as [`Self::take_control`] does for this host's.
    pub fn take_remote_control(
        &self,
        client: ClientId,
        process_id: &str,
        current: impl FnOnce() -> bool,
    ) -> AppResult<()> {
        match self.grant_remote(client, process_id, false, current) {
            RemoteGrant::Granted => self.fenced(client, process_id),
            RemoteGrant::NotSubscribed => Err(AppError::http(
                StatusCode::CONFLICT,
                "Subscribe before taking terminal control",
            )),
            RemoteGrant::Taken | RemoteGrant::Closed => {
                Err(AppError::http(StatusCode::CONFLICT, "The link closed."))
            }
        }
    }

    /// The paired host that runs a process gave its control to someone
    /// else, or the link to it closed: nobody here controls it now.
    pub fn revoke(&self, process_id: &str) {
        let changes = {
            let mut control = lock(&self.0.control);
            if control.owners.remove(process_id).is_none() {
                return;
            }
            control.changes(process_id)
        };
        self.bump_control_rev();
        self.deliver(changes);
    }

    /// Every process subscribed to whose ID starts with `prefix`, with a
    /// subscriber to give control to.
    pub fn subscribed_with_prefix(&self, prefix: &str) -> Vec<(String, ClientId)> {
        let control = lock(&self.0.control);
        let mut found: HashMap<String, ClientId> = HashMap::new();
        for (client, subscriptions) in &control.subscriptions {
            for process_id in subscriptions {
                if process_id.starts_with(prefix) {
                    found.entry(process_id.clone()).or_insert(*client);
                }
            }
        }
        found.into_iter().collect()
    }

    /// Drops subscriptions under a retired name and tells their viewers
    /// that control ended. The relay reconciles each remote subscription
    /// against subscribers under its new name.
    pub fn remove_remote_aliases(&self, prefix: &str) -> Vec<String> {
        let (aliases, changes) = {
            let mut control = lock(&self.0.control);
            let aliases: HashSet<_> = control
                .subscriptions
                .values()
                .flatten()
                .filter(|id| id.starts_with(prefix))
                .cloned()
                .collect();
            let mut changes = Vec::new();
            control
                .remote_samples
                .retain(|id, _| !id.starts_with(prefix));
            for id in &aliases {
                if control.owners.remove(id).is_some() {
                    changes.extend(control.changes(id));
                }
            }
            for subscriptions in control.subscriptions.values_mut() {
                subscriptions.retain(|id| !aliases.contains(id));
            }
            (aliases, changes)
        };
        if !changes.is_empty() {
            self.bump_control_rev();
        }
        self.deliver(changes);
        aliases.into_iter().collect()
    }

    /// Connects a paired host's client, for one link generation.
    /// `relay::serve` forwards what it receives over the link.
    pub fn connect_peer(&self) -> (ClientId, Inbox) {
        let (client, inbox) = self.open(true);
        lock(&self.0.control).peers.insert(client);
        (client, inbox)
    }

    /// Forgets a paired host's client, releasing what it controlled.
    pub fn disconnect_peer(&self, client: ClientId) {
        self.disconnect(client);
    }

    /// Runs a paired host's socket operation as `client`, through the same
    /// control gate as a browser's request.
    pub async fn run(
        &self,
        app: &App,
        client: ClientId,
        channel: &str,
        args: serde_json::Value,
    ) -> AppResult<serde_json::Value> {
        let Some(operation) = self.operations().get(channel).cloned() else {
            return Err(AppError::http(StatusCode::FORBIDDEN, "Unknown operation"));
        };
        if operation.access == Access::Controller {
            let process_id = args
                .get("process_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    AppError::http(StatusCode::UNPROCESSABLE_ENTITY, "process_id is required")
                })?
                .to_owned();
            self.check_control(
                client,
                &process_id,
                Controlled::of(app, channel, &process_id),
            )?;
        }
        let caller = Caller {
            app: app.clone(),
            client,
            sockets: self.clone(),
            relayed: true,
            membership: None,
        };
        (operation.handler)(caller, args).await
    }

    /// An operation's lane and access, if it exists.
    pub(crate) fn operation(&self, channel: &str) -> Option<(Lane, Access)> {
        self.operations()
            .get(channel)
            .map(|operation| (operation.lane, operation.access))
    }

    pub fn unsubscribe(&self, client: ClientId, process_id: &str) {
        let (changes, owner_removed) = {
            let mut control = lock(&self.0.control);
            if let Some(subscriptions) = control.subscriptions.get_mut(&client) {
                subscriptions.remove(process_id);
            }
            let owner_removed = if control.owners.get(process_id) == Some(&client) {
                control.owners.remove(process_id);
                true
            } else {
                false
            };
            if !control.subscribed(process_id) {
                control.remote_samples.remove(process_id);
            }
            (control.changes(process_id), owner_removed)
        };
        if owner_removed {
            self.bump_control_rev();
        }
        self.deliver(changes);
    }

    /// Gives a subscribed client control of a process, from whoever had it.
    pub fn take_control(&self, client: ClientId, process_id: &str) -> AppResult<()> {
        self.take_control_unfenced(client, process_id)?;
        self.fenced(client, process_id)
    }

    fn take_control_unfenced(&self, client: ClientId, process_id: &str) -> AppResult<()> {
        let changes = {
            let mut control = lock(&self.0.control);
            if !control
                .subscriptions
                .get(&client)
                .is_some_and(|subscriptions| subscriptions.contains(process_id))
            {
                return Err(AppError::http(
                    StatusCode::CONFLICT,
                    "Subscribe before taking terminal control",
                ));
            }
            control.owners.insert(process_id.to_owned(), client);
            control.changes(process_id)
        };
        self.bump_control_rev();
        self.deliver(changes);
        Ok(())
    }

    /// The control gate. A client that doesn't control the process is told
    /// so, which corrects a stale view, and refused.
    pub(crate) fn check_control(
        &self,
        client: ClientId,
        process_id: &str,
        subject: Controlled,
    ) -> AppResult<()> {
        let control = lock(&self.0.control);
        if control.owners.get(process_id) == Some(&client) {
            return Ok(());
        }
        self.correct(client, process_id);
        Err(AppError::http(StatusCode::CONFLICT, subject.required()))
    }

    /// Where control of a process stood when this host let a request
    /// through to the paired host that runs it.
    pub(crate) fn control_fence(&self, process_id: &str) -> ControlFence {
        let control = lock(&self.0.control);
        ControlFence {
            revision: *self.0.control_rev.borrow(),
            sample: control
                .remote_samples
                .get(process_id)
                .map(|sample| (sample.generation, sample.latest)),
        }
    }

    /// The paired host that runs a process refused a request this host let
    /// through: it no longer counts this host's control. If nothing about
    /// control changed since `fence` and the link that carried the request
    /// is still `current`, nobody here controls the process now. A refusal
    /// that a takeover here, a newer grant or a new link overtook says
    /// nothing about the new owner, and leaves it. The caller hears the
    /// result before the refusal, so it can offer Take control instead of
    /// a dead Send.
    pub(crate) fn refused_by_owner(
        &self,
        client: ClientId,
        process_id: &str,
        fence: ControlFence,
        current: impl FnOnce() -> bool,
    ) {
        let changes = {
            let mut control = lock(&self.0.control);
            let unchanged = control.owners.get(process_id) == Some(&client)
                && *self.0.control_rev.borrow() == fence.revision
                && control
                    .remote_samples
                    .get(process_id)
                    .map(|sample| (sample.generation, sample.latest))
                    == fence.sample;
            if unchanged && current() {
                control.owners.remove(process_id);
                Some(control.changes(process_id))
            } else {
                None
            }
        };
        if let Some(changes) = changes {
            self.bump_control_rev();
            self.deliver(changes);
        } else if !self.controls(client, process_id) {
            self.correct(client, process_id);
        }
    }

    fn correct(&self, client: ClientId, process_id: &str) {
        self.send(
            client,
            &ServerEvent::TerminalControl(ControlChange {
                process_id: process_id.to_owned(),
                controlling: false,
            }),
        );
    }

    /// Opens a browser socket only while the password generation the upgrade
    /// checked is still current. The client is inserted before the check, so
    /// `close_all` either sees it or the check refuses it; both happen under
    /// the same registry lock. It replaces the client's earlier connections,
    /// which can look alive for a while after its network changes.
    fn connect_browser(
        &self,
        name: Option<String>,
        still_valid: impl FnOnce() -> bool,
    ) -> Admission {
        let mut clients = lock(&self.0.clients);
        if self.0.stopping.load(Ordering::Relaxed) || browsers(&clients) >= MAX_CLIENTS {
            return Admission::Busy;
        }
        let (id, inbox) = self.insert(&mut clients, false, name.clone());
        if !still_valid() {
            // Dropping the outbox closes its receiver.
            clients.remove(&id);
            return Admission::Refused;
        }
        let earlier: Vec<_> = clients
            .iter()
            .filter(|(other, outbox)| **other != id && name.is_some() && outbox.name == name)
            .map(|(other, outbox)| (*other, outbox.clone()))
            .collect();
        drop(clients);
        for (client, outbox) in earlier {
            outbox.end(Shutdown::Terminate);
            self.release_control(client);
        }
        Admission::Accepted(id, inbox)
    }

    /// Frees what a replaced connection controls without waiting for its last
    /// requests to finish.
    fn release_control(&self, client: ClientId) {
        let changes = {
            let mut control = lock(&self.0.control);
            let held: Vec<String> = control
                .owners
                .extract_if(|_, owner| *owner == client)
                .map(|(process_id, _)| process_id)
                .collect();
            held.iter()
                .flat_map(|process_id| control.changes(process_id))
                .collect::<Vec<_>>()
        };
        self.bump_control_rev();
        self.deliver(changes);
    }

    fn open(&self, peer: bool) -> (ClientId, Inbox) {
        let mut clients = lock(&self.0.clients);
        self.insert(&mut clients, peer, None)
    }

    fn insert(
        &self,
        clients: &mut HashMap<ClientId, Outbox>,
        peer: bool,
        name: Option<String>,
    ) -> (ClientId, Inbox) {
        let id = ClientId(self.0.next_id.fetch_add(1, Ordering::Relaxed));
        let (messages, receiver) = mpsc::channel(MAX_QUEUED_MESSAGES);
        let (shutdown, watching) = watch::channel(None);
        let backlog = Arc::new(Backlog::default());
        clients.insert(
            id,
            Outbox {
                messages,
                backlog: Arc::clone(&backlog),
                shutdown: Arc::new(shutdown),
                peer,
                name,
            },
        );
        (
            id,
            Inbox {
                messages: receiver,
                backlog,
                shutdown: watching,
                client: id,
                sockets: self.clone(),
            },
        )
    }

    /// Forgets a client once its connection has finished, releasing what it
    /// controlled.
    fn disconnect(&self, client: ClientId) {
        // Gone first, so a subscription racing this leave sees it and undoes
        // itself (`fenced`).
        lock(&self.0.clients).remove(&client);
        let (changes, released) = {
            let mut control = lock(&self.0.control);
            control.peers.remove(&client);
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
            for id in &released {
                control.remote_samples.remove(id);
            }
            (changes, released)
        };
        self.bump_control_rev();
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
        // Two producers can release the control lock in order and reach
        // delivery in reverse. Resample under the lock through try_send
        // so an older batch can never enqueue an obsolete ownership bit.
        let control = lock(&self.0.control);
        for (client, mut event) in changes {
            if let ServerEvent::TerminalControl(change) = &mut event {
                change.controlling = control.owners.get(&change.process_id) == Some(&client);
            }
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
    /// Adds a subscription within the client's bound. Returns whether it
    /// was new.
    fn add_subscription(&mut self, client: ClientId, process_id: &str) -> AppResult<bool> {
        let limit = if self.peers.contains(&client) {
            MAX_PEER_SUBSCRIPTIONS
        } else {
            MAX_SUBSCRIPTIONS
        };
        let subscriptions = self.subscriptions.entry(client).or_default();
        if subscriptions.len() >= limit && !subscriptions.contains(process_id) {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                "Too many terminal subscriptions",
            ));
        }
        Ok(subscriptions.insert(process_id.to_owned()))
    }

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
        self.backlog.unread.fetch_add(size, Ordering::Relaxed);
        let queued = self.backlog.queued.fetch_add(size, Ordering::Relaxed) + size;
        let bound = if self.peer {
            MAX_PEER_QUEUED_BYTES
        } else {
            MAX_QUEUED_BYTES
        };
        if queued > bound || self.messages.try_send(message).is_err() {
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

fn browsers(clients: &HashMap<ClientId, Outbox>) -> usize {
    clients.values().filter(|outbox| !outbox.peer).count()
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

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test fixtures must succeed")]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_client_that_falls_behind_misses_damage_until_a_fresh_screen() {
        let sockets = Sockets::new(Operations::default());
        let asked = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&asked);
        sockets.on_refresh(move |process_id| {
            assert_eq!(process_id, "pty");
            count.fetch_add(1, Ordering::Relaxed);
        });
        let (slow, mut slow_inbox) = sockets.open(true);
        let (fast, mut fast_inbox) = sockets.open(true);
        sockets.subscribe_remote(slow, "pty", || true).unwrap();
        sockets.subscribe_remote(fast, "pty", || true).unwrap();
        let drain = async |inbox: &mut Inbox| {
            let mut frames = 0;
            while !inbox.messages.is_empty() {
                frames += usize::from(matches!(inbox.next().await, Some(Message::Binary(_))));
            }
            frames
        };
        let damage = || Bytes::from(vec![0; BEHIND_BYTES / 4]);
        let mut seen = 0;
        for _ in 0..40 {
            sockets.send_frame("pty", damage(), false);
            seen += drain(&mut fast_inbox).await;
        }
        assert_eq!(seen, 40, "a client that keeps up misses nothing");
        assert!(sockets.connected(slow), "nor is the slow one dropped");
        assert_eq!(asked.load(Ordering::Relaxed), 0);

        // Catching up asks once, and damage waits for the answer.
        assert_eq!(drain(&mut slow_inbox).await, 4);
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        sockets.send_frame("pty", damage(), false);
        assert_eq!(drain(&mut slow_inbox).await, 0);
        sockets.send_frame("pty", damage(), true);
        sockets.send_frame("pty", damage(), false);
        assert_eq!(drain(&mut slow_inbox).await, 2);
        assert_eq!(asked.load(Ordering::Relaxed), 1);

        // A screen over the limit doesn't by itself put the client behind.
        let screen = Bytes::from(vec![0; BEHIND_BYTES * 2]);
        sockets.send_frame("pty", screen.clone(), true);
        sockets.send_frame("pty", damage(), false);
        assert_eq!(drain(&mut slow_inbox).await, 2);
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        // Two of them do.
        sockets.send_frame("pty", screen.clone(), false);
        sockets.send_frame("pty", screen.clone(), false);
        assert_eq!(drain(&mut slow_inbox).await, 1);

        // A smaller terminal's screen doesn't hold back a larger one's.
        sockets.send_frame("pty", damage(), true);
        assert_eq!(drain(&mut slow_inbox).await, 1);
        sockets.send_frame("pty", screen, false);
        assert_eq!(drain(&mut slow_inbox).await, 1);
    }

    #[test]
    fn a_paired_hosts_refusal_ends_control_here_and_corrects_every_viewer() {
        let viewer = Sockets::new(Operations::default());
        let (local, mut local_inbox) = viewer.open(false);
        let (other, mut other_inbox) = viewer.open(false);
        let id = "remote:process_1";
        viewer.subscribe_remote(local, id, || true).unwrap();
        viewer.subscribe_remote(other, id, || true).unwrap();
        let granted = serde_json::json!({ "control_revision": 1, "controlling": true });
        viewer.remote_conversation_control(id, 1, &granted, Some(local), false, || true);
        assert!(viewer.check_control(local, id, Controlled::Agent).is_ok());
        for inbox in [&mut local_inbox, &mut other_inbox] {
            while inbox.messages.try_recv().is_ok() {}
        }

        assert!(Controlled::is_refusal(TERMINAL_CONTROL_REQUIRED));
        assert!(Controlled::is_refusal(AGENT_CONTROL_REQUIRED));
        assert!(!Controlled::is_refusal("The link closed."));
        let drain = |inbox: &mut Inbox| {
            let mut all = Vec::new();
            while let Ok(Message::Text(msg)) = inbox.messages.try_recv() {
                all.push(serde_json::from_str::<serde_json::Value>(&msg).unwrap());
            }
            all
        };

        // A refusal that a newer grant overtook leaves the owner alone.
        let fence = viewer.control_fence(id);
        let regrant = serde_json::json!({ "control_revision": 2, "controlling": true });
        viewer.remote_conversation_control(id, 1, &regrant, Some(local), false, || true);
        viewer.refused_by_owner(local, id, fence, || true);
        assert!(viewer.controls(local, id), "a newer grant survives");
        // So does one from a link that has since been replaced.
        let fence = viewer.control_fence(id);
        viewer.refused_by_owner(local, id, fence, || false);
        assert!(viewer.controls(local, id), "a new link's control survives");
        assert!(drain(&mut local_inbox).is_empty() && drain(&mut other_inbox).is_empty());
        // And one that a takeover here overtook: the stale client is told
        // it no longer controls, and the new owner hears nothing.
        let fence = viewer.control_fence(id);
        let taken = serde_json::json!({ "control_revision": 3, "controlling": true });
        viewer.remote_conversation_control(id, 1, &taken, Some(other), true, || true);
        drain(&mut local_inbox);
        drain(&mut other_inbox);
        viewer.refused_by_owner(local, id, fence, || true);
        assert!(viewer.controls(other, id), "the takeover survives");
        assert!(drain(&mut other_inbox).is_empty());
        assert_eq!(drain(&mut local_inbox)[0]["payload"]["controlling"], false);
        let back = serde_json::json!({ "control_revision": 4, "controlling": true });
        viewer.remote_conversation_control(id, 1, &back, Some(local), true, || true);
        assert!(viewer.controls(local, id));
        drain(&mut local_inbox);
        drain(&mut other_inbox);

        // The owning host refused a write this host let through, and nothing
        // changed since.
        let fence = viewer.control_fence(id);
        viewer.refused_by_owner(local, id, fence, || true);
        assert!(!viewer.controlled(id));
        for inbox in [&mut local_inbox, &mut other_inbox] {
            let mut last = None;
            while let Ok(Message::Text(msg)) = inbox.messages.try_recv() {
                last = Some(serde_json::from_str::<serde_json::Value>(&msg).unwrap());
            }
            let last = last.expect("a control correction");
            assert_eq!(last["event"], "terminal-control");
            assert_eq!(last["payload"]["controlling"], false);
        }
        let refused = viewer
            .check_control(local, id, Controlled::Agent)
            .unwrap_err();
        assert_eq!(refused.to_string(), AGENT_CONTROL_REQUIRED);
        let refused = viewer.check_control(local, "process_2", Controlled::Terminal);
        assert_eq!(refused.unwrap_err().to_string(), TERMINAL_CONTROL_REQUIRED);
    }

    #[test]
    fn a_reconnected_client_takes_over_from_its_dead_connection() {
        let sockets = Sockets::new(Operations::default());
        let connect = |name: &str| {
            let Admission::Accepted(id, inbox) =
                sockets.connect_browser(Some(name.to_owned()), || true)
            else {
                panic!("accepted");
            };
            (id, inbox)
        };
        let (dead, dead_inbox) = connect("laptop");
        assert!(sockets.subscribe(dead, "process_1").unwrap());

        let (phone, _phone_inbox) = connect("phone");
        assert!(!sockets.subscribe(phone, "process_1").unwrap());
        assert!(dead_inbox.shutdown.borrow().is_none());

        let (back, _back_inbox) = connect("laptop");
        assert_eq!(*dead_inbox.shutdown.borrow(), Some(Shutdown::Terminate));
        assert!(sockets.subscribe(back, "process_1").unwrap());

        // One that lost control while it was away doesn't get it back.
        sockets.take_control(phone, "process_1").unwrap();
        let (again, _again_inbox) = connect("laptop");
        assert!(!sockets.subscribe(again, "process_1").unwrap());
        assert!(sockets.controls(phone, "process_1"));
    }

    #[test]
    fn delayed_window_cannot_reverse_a_paired_control_transfer() {
        let owner = Sockets::new(Operations::default());
        let viewer = Sockets::new(Operations::default());
        let (peer, _peer) = owner.connect_peer();
        let (browser, _browser) = owner.open(false);
        let (local, mut inbox) = viewer.open(false);
        let id = "remote:process_1";
        owner.subscribe(peer, "process_1").unwrap();
        owner.subscribe(browser, "process_1").unwrap();
        viewer.subscribe_remote(local, id, || true).unwrap();
        let mut window = serde_json::json!({});
        owner.stamp_control(peer, "process_1", &mut window);
        owner.take_control(browser, "process_1").unwrap();
        let mut push = serde_json::json!({});
        owner.stamp_control(peer, "process_1", &mut push);
        for msg in [&push, &window] {
            viewer.remote_conversation_control(id, 1, msg, Some(local), false, || true);
        }
        assert!(viewer.check_control(local, id, Controlled::Agent).is_err());
        owner.take_control(peer, "process_1").unwrap();
        owner.stamp_control(peer, "process_1", &mut window);
        for msg in [&window, &push] {
            viewer.remote_conversation_control(id, 1, msg, Some(local), false, || true);
        }
        assert!(viewer.check_control(local, id, Controlled::Agent).is_ok());
        let delayed = lock(&viewer.0.control).changes(id);
        let (second, _second) = viewer.open(false);
        viewer.subscribe_remote(second, id, || true).unwrap();
        owner.stamp_control(peer, "process_1", &mut window);
        owner.stamp_control(peer, "process_1", &mut push);
        viewer.remote_conversation_control(id, 1, &push, None, false, || true);
        viewer.remote_conversation_control(id, 1, &window, Some(second), true, || true);
        assert!(viewer.check_control(second, id, Controlled::Agent).is_ok());
        viewer.remote_conversation_control(id, 1, &window, Some(local), true, || true);
        assert!(viewer.check_control(local, id, Controlled::Agent).is_err());
        viewer.deliver(delayed);
        let mut last = None;
        while let Ok(Message::Text(msg)) = inbox.messages.try_recv() {
            last = Some(serde_json::from_str::<serde_json::Value>(&msg).unwrap());
        }
        assert_eq!(last.unwrap()["payload"]["controlling"], false);
    }

    #[test]
    fn a_refused_socket_is_removed_and_a_live_one_is_closed() {
        let sockets = Sockets::new(Operations::default());
        assert!(matches!(
            sockets.connect_browser(None, || false),
            Admission::Refused
        ));
        assert_eq!(browsers(&lock(&sockets.0.clients)), 0);

        let Admission::Accepted(id, _inbox) = sockets.connect_browser(None, || true) else {
            panic!("a valid socket is accepted");
        };
        assert_eq!(browsers(&lock(&sockets.0.clients)), 1);
        sockets.close_all(PASSWORD_CHANGED, "Password changed");
        let clients = lock(&sockets.0.clients);
        let shutdown = clients.get(&id).expect("registered").shutdown.borrow();
        assert_eq!(
            *shutdown,
            Some(Shutdown::Close(PASSWORD_CHANGED, "Password changed"))
        );
    }
}
