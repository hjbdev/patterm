//! The server's side of the harness hosts, where Integrated agent sessions
//! run: starting sessions, routing requests to the generation that holds
//! each, and following their revisioned events.
//!
//! The current generation starts with the first session. At boot the
//! server reconnects to every generation still running and tells the older
//! ones to drain: they keep their sessions, take no new ones, and exit with
//! the last. A lost controller reconnects to its own generation and
//! renews subscriptions without replaying commands.
//!
//! Part 2's integrated session service owns what sessions exist, their
//! launch specs and resume; this module only moves them to and from hosts.

mod stream;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use patterm_protocol::conversation::{Event, OlderPage};
use patterm_protocol::harness_host::{
    Command, CommandRequest, EventBatch, FRAME_EVENTS, FRAME_REALTIME, FRAME_SESSION, Harness,
    OlderRequest, OpenCodeRestart, OpenCodeRestarted, OpenCodeSessionDirectory,
    OpenCodeSessionLocated, RealtimeEvent, SessionInfo, SessionRef, Sessions, Start, Subscribed,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::util::lock;

pub use stream::Stream;

use crate::hosts::{
    Frame, Generation, HostConnection, HostError, Role, Supervisor, child_environment,
};

/// Starting an agent can mean starting its CLI, a daemon, and MCP servers.
#[cfg(not(test))]
const START_TIMEOUT: Duration = Duration::from_secs(120);
#[cfg(test)]
const START_TIMEOUT: Duration = Duration::from_millis(500);
/// A prompt returns once the agent took it, which can wait on the CLI.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);

const START_POLL: Duration = if cfg!(test) {
    Duration::from_millis(20)
} else {
    Duration::from_millis(500)
};
const MAX_START_POLL: Duration = if cfg!(test) {
    Duration::from_millis(100)
} else {
    Duration::from_secs(10)
};

/// What the hosts sent, for the session service.
#[derive(Debug)]
pub enum Update {
    /// Events to apply, in order, past what the session already had.
    Events {
        session_id: String,
        events: Vec<Event>,
    },
    /// Events were missed: subscribe again for a fresh snapshot.
    Resync { session_id: String },
    /// A native `thread/realtime/*` notification, passed through as sent.
    Realtime {
        session_id: String,
        method: String,
        params: serde_json::Map<String, Value>,
    },
    /// A session ended or failed by itself.
    Session(SessionInfo),
}

/// Keep disconnects ordered behind all frames from the old controller.
pub enum Incoming {
    Frame(Frame),
    Disconnected(Generation),
    Resume(Arc<HostConnection>, Vec<SessionInfo>),
    Missing(String),
}

/// Why `harness.start` did or did not start a session.
#[derive(Debug)]
pub enum StartFailure {
    /// The host refused, or the start was never sent.
    Failed(HostError),
    /// The start response was lost and the host could not be read to tell
    /// whether it started: keep the session's rows and reservation.
    Uncertain {
        error: HostError,
        generation: String,
    },
}

impl StartFailure {
    pub fn into_host_error(self) -> HostError {
        match self {
            Self::Failed(error) | Self::Uncertain { error, .. } => error,
        }
    }
}

/// How a start whose acknowledgement was lost was settled later.
pub(crate) enum StartResolution {
    /// The host listed the session, whether still live or already ended.
    Found(SessionInfo),
    /// The host can no longer materialise the session.
    Missing,
    /// Patterm is shutting down; leave the rows for boot reconciliation.
    Stopped,
}

/// What a host's session list says about one pending start.
enum ListedSession {
    Found(SessionInfo),
    /// The host tracks pending starts and still holds this one.
    Pending,
    /// A host that tracks pending starts has neither it nor a pending start.
    Missing,
    /// An older host that cannot distinguish pending from missing.
    Unknown,
}

impl From<Frame> for Incoming {
    fn from(frame: Frame) -> Self {
        Self::Frame(frame)
    }
}

type Routes = Arc<Mutex<HashMap<String, String>>>;

struct Host {
    connection: Arc<HostConnection>,
    /// Missing only for a test-attached socket that cannot be reconnected.
    generation: Option<Generation>,
}

#[derive(Default)]
struct State {
    current: Option<String>,
    hosts: HashMap<String, Host>,
}

struct SnapshotBase {
    session_id: String,
    receipt: String,
    value: Subscribed,
}

pub struct Harnesses {
    state: tokio::sync::Mutex<State>,
    /// Which generation holds each session.
    /// Session -> generation. Shared with each connection's reader, which
    /// tells a drained generation's expected exit from a lost host.
    routes: Routes,
    streams: Mutex<HashMap<String, Stream>>,
    snapshots: Mutex<VecDeque<Arc<SnapshotBase>>>,
    frames: mpsc::Sender<Incoming>,
    received: Mutex<Option<mpsc::Receiver<Incoming>>>,
    /// One reconnect at a time per generation, so recovery and a launch
    /// reconciling a lost start reply cannot fight over the controller slot.
    reattaching: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Wakes watches of uncertain starts when a host retires or Patterm stops.
    start_events: tokio::sync::Notify,
    stopping: AtomicBool,
}

impl Default for Harnesses {
    fn default() -> Self {
        let (frames, received) = mpsc::channel(1024);
        Self {
            state: tokio::sync::Mutex::default(),
            routes: Arc::default(),
            streams: Mutex::default(),
            snapshots: Mutex::default(),
            frames,
            received: Mutex::new(Some(received)),
            reattaching: Mutex::default(),
            start_events: tokio::sync::Notify::new(),
            stopping: AtomicBool::new(false),
        }
    }
}

impl std::fmt::Debug for Harnesses {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Harnesses").finish_non_exhaustive()
    }
}

/// Starts still owned by a host have no SessionInfo until the CLI is ready.
#[derive(Default)]
pub struct Reconnected {
    pub sessions: Vec<SessionInfo>,
    pub pending: HashMap<String, String>,
}

impl Harnesses {
    /// Boot: connects to every harness generation still running, drains the
    /// older ones, and returns the sessions they hold. Starts nothing.
    pub async fn reconnect(&self, supervisor: &Supervisor) -> Result<Reconnected, HostError> {
        let current = supervisor.current(Role::Harness).await?;
        let mut state = self.state.lock().await;
        let mut held = Reconnected::default();
        for generation in supervisor.registered(Role::Harness).await? {
            if !supervisor.is_active(&generation).await? {
                if generation != current {
                    supervisor.remove(&generation).await?;
                }
                continue;
            }
            let older = generation != current;
            let connection = self.connect(supervisor, &generation, older).await?;
            let listed: Sessions = decode(connection.request("harness.list", json!({})).await?)?;
            let pending = listed.pending.unwrap_or_default();
            let empty = listed.sessions.is_empty() && pending.is_empty();
            for id in pending {
                held.pending.insert(id, generation.id.clone());
            }
            {
                let mut routes = lock(&self.routes);
                for session in listed.sessions {
                    routes.insert(session.session_id.clone(), generation.id.clone());
                    held.sessions.push(session);
                }
            }
            // Listed first: a drained host with no sessions exits once it
            // has answered. Nothing starts on an older generation meanwhile.
            if older {
                connection.request("harness.drain", json!({})).await?;
                // It exits now; nothing is left to reach on it.
                if empty {
                    continue;
                }
            }
            if generation == current {
                state.current = Some(generation.id.clone());
            }
            state.hosts.insert(
                generation.id.clone(),
                Host {
                    connection,
                    generation: Some(generation),
                },
            );
        }
        tracing::info!(
            sessions = held.sessions.len(),
            "connected to the harness hosts"
        );
        Ok(held)
    }

    /// The frames every connected host sends. Taken once, by the consumer
    /// that passes them to [`Harnesses::accept`].
    pub fn take_frames(&self) -> Option<mpsc::Receiver<Incoming>> {
        lock(&self.received).take()
    }

    /// A controller can disappear after the host accepted a wake but
    /// before the reply. Adopt that exact CLI on the next explicit wake.
    pub async fn wake(
        &self,
        supervisor: &Supervisor,
        start: Start,
    ) -> Result<SessionInfo, HostError> {
        let (generation, _) = self.current(supervisor).await?;
        let connection = self
            .connection_for(supervisor, &generation)
            .await?
            .ok_or(HostError::ConnectionLost)?;
        let listed: Sessions = decode(connection.request("harness.list", json!({})).await?)?;
        if let Some(info) = listed.sessions.into_iter().find(|info| {
            info.session_id == start.session_id
                && info.harness == start.launch.harness()
                && !info.ended
                && info.failure.is_none()
        }) {
            lock(&self.routes).insert(info.session_id.clone(), generation);
            return Ok(info);
        }
        self.start_checked(supervisor, start)
            .await
            .map_err(StartFailure::into_host_error)
    }

    pub(crate) async fn still_serves(
        &self,
        session: &str,
        connection: &Arc<HostConnection>,
    ) -> bool {
        !self.stopping()
            && self
                .route(session)
                .await
                .is_ok_and(|current| Arc::ptr_eq(&current, connection))
    }

    /// Starts a session on the current generation, starting that first if
    /// it isn't running.
    pub async fn start(
        &self,
        supervisor: &Supervisor,
        start: Start,
    ) -> Result<SessionInfo, HostError> {
        self.start_checked(supervisor, start)
            .await
            .map_err(StartFailure::into_host_error)
    }

    /// Starts a session and tells a lost start reply apart from a refusal.
    pub async fn start_checked(
        &self,
        supervisor: &Supervisor,
        start: Start,
    ) -> Result<SessionInfo, StartFailure> {
        if self.stopping() {
            return Err(StartFailure::Failed(HostError::Refused(
                "Patterm is shutting down".to_owned(),
            )));
        }
        let (generation, connection) = self
            .current(supervisor)
            .await
            .map_err(StartFailure::Failed)?;
        let session_id = start.session_id.clone();
        let harness = start.launch.harness();
        let params = serde_json::to_value(&start)
            .map_err(|error| StartFailure::Failed(HostError::Encode(error)))?;
        let response = connection
            .request_within("harness.start", params, START_TIMEOUT)
            .await;
        let error = match response {
            Ok(value) => match decode::<SessionInfo>(value) {
                Ok(info) => {
                    lock(&self.routes).insert(session_id, generation);
                    return Ok(info);
                }
                Err(error) => error,
            },
            Err(error) => error,
        };
        if !ambiguous_start(&error) {
            return Err(StartFailure::Failed(error));
        }
        // A detached start can outlive the caller. Repeat only the read,
        // never the launch. The same check continues after the deadline.
        let watch = self.watch_start(supervisor, &generation, &session_id, harness);
        match tokio::time::timeout(START_TIMEOUT, watch).await {
            Ok(StartResolution::Found(info)) => Ok(info),
            Ok(StartResolution::Missing) => Err(StartFailure::Failed(error)),
            Ok(StartResolution::Stopped) | Err(_) => {
                Err(StartFailure::Uncertain { error, generation })
            }
        }
    }

    /// Watches a start whose acknowledgement was lost until the host lists
    /// the session or confirms that generation can no longer materialise it.
    pub(crate) async fn watch_start(
        &self,
        supervisor: &Supervisor,
        generation: &str,
        session_id: &str,
        harness: Harness,
    ) -> StartResolution {
        let mut delay = START_POLL;
        loop {
            let notified = self.start_events.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.stopping() {
                return StartResolution::Stopped;
            }
            match self
                .listed_session(supervisor, generation, session_id, harness)
                .await
            {
                Ok(ListedSession::Found(info)) => {
                    lock(&self.routes).insert(info.session_id.clone(), generation.to_owned());
                    return StartResolution::Found(info);
                }
                Ok(ListedSession::Missing) => return StartResolution::Missing,
                Ok(ListedSession::Pending | ListedSession::Unknown) => {}
                Err(error) => {
                    tracing::warn!(%error, session_id, "could not check a pending harness start");
                    if let Some(stopped) = self.host_generation(generation).await
                        && matches!(supervisor.is_active(&stopped).await, Ok(false))
                    {
                        self.retire_stopped(&stopped).await;
                        return StartResolution::Missing;
                    }
                }
            }
            tokio::select! {
                _ = notified => {
                    delay = START_POLL;
                }
                _ = tokio::time::sleep(delay) => {
                    delay = (delay * 2).min(MAX_START_POLL);
                }
            }
        }
    }

    async fn listed_session(
        &self,
        supervisor: &Supervisor,
        generation: &str,
        session_id: &str,
        harness: Harness,
    ) -> Result<ListedSession, HostError> {
        // The generation was registered before start. Only retiring a
        // generation removes it from hosts. A failed reconnect returns Err.
        let Some(connection) = self.connection_for(supervisor, generation).await? else {
            return Ok(ListedSession::Missing);
        };
        let listed = match connection.request("harness.list", json!({})).await {
            Ok(listed) => listed,
            Err(HostError::ConnectionLost | HostError::Io(_)) => {
                let Some(connection) = self.connection_for(supervisor, generation).await? else {
                    return Ok(ListedSession::Missing);
                };
                connection.request("harness.list", json!({})).await?
            }
            Err(error) => return Err(error),
        };
        let listed: Sessions = decode(listed)?;
        if let Some(info) = listed
            .sessions
            .into_iter()
            .find(|info| info.session_id == session_id && info.harness == harness)
        {
            return Ok(ListedSession::Found(info));
        }
        Ok(match listed.pending {
            Some(pending) if pending.iter().any(|id| id == session_id) => ListedSession::Pending,
            Some(_) => ListedSession::Missing,
            None => ListedSession::Unknown,
        })
    }

    /// The generation's live connection, reattaching once if it was lost.
    async fn connection_for(
        &self,
        supervisor: &Supervisor,
        generation: &str,
    ) -> Result<Option<Arc<HostConnection>>, HostError> {
        let current = {
            let state = self.state.lock().await;
            state
                .hosts
                .get(generation)
                .map(|host| host.connection.clone())
        };
        let Some(connection) = current else {
            return Ok(None);
        };
        if connection.is_open() {
            return Ok(Some(connection));
        }
        let Some(generation) = self.host_generation(generation).await else {
            return Err(HostError::ConnectionLost);
        };
        self.reattach(supervisor, &generation).await?;
        Ok(self.host_connection(&generation.id).await)
    }

    async fn host_connection(&self, generation: &str) -> Option<Arc<HostConnection>> {
        let state = self.state.lock().await;
        state
            .hosts
            .get(generation)
            .map(|host| host.connection.clone())
    }

    async fn host_generation(&self, generation: &str) -> Option<Generation> {
        let state = self.state.lock().await;
        state
            .hosts
            .get(generation)
            .and_then(|host| host.generation.clone())
    }

    /// Restarts the machine's shared OpenCode server on the current
    /// generation, starting that first if it isn't running. Interrupts every
    /// running OpenCode turn, including sessions outside Patterm, so only the
    /// user asks for it. Sessions on older generations reconnect on their
    /// own, as every client of the server does.
    pub async fn opencode_restart(
        &self,
        supervisor: &Supervisor,
        request: OpenCodeRestart,
    ) -> Result<OpenCodeRestarted, HostError> {
        if self.stopping() {
            return Err(HostError::Refused("Patterm is shutting down".to_owned()));
        }
        let (_, connection) = self.current(supervisor).await?;
        decode(
            connection
                .request_within(
                    "harness.opencode_restart",
                    serde_json::to_value(&request)?,
                    START_TIMEOUT,
                )
                .await?,
        )
    }

    /// The directory an OpenCode session records now, read on the current
    /// generation, which starts if it isn't running. The session need not
    /// be attached to a host.
    pub async fn opencode_session_directory(
        &self,
        supervisor: &Supervisor,
        request: OpenCodeSessionDirectory,
    ) -> Result<OpenCodeSessionLocated, HostError> {
        if self.stopping() {
            return Err(HostError::Refused("Patterm is shutting down".to_owned()));
        }
        let (_, connection) = self.current(supervisor).await?;
        decode(
            connection
                .request(
                    "harness.opencode_session_directory",
                    serde_json::to_value(&request)?,
                )
                .await?,
        )
    }

    /// Follows a session: a snapshot, and from then on its events through
    /// [`Harnesses::accept`]. Events that raced the reply are returned with
    /// the snapshot, to apply after it.
    pub async fn subscribe(&self, session_id: &str) -> Result<(Subscribed, Vec<Event>), HostError> {
        lock(&self.streams).insert(session_id.to_owned(), Stream::pending());
        let subscribed = self
            .session_request(session_id, "harness.subscribe", None)
            .await;
        let mut streams = lock(&self.streams);
        match subscribed.and_then(decode::<Subscribed>) {
            Ok(subscribed) => {
                let early = streams
                    .get_mut(session_id)
                    .map(|stream| stream.settle(&subscribed))
                    .unwrap_or_default();
                Ok((subscribed, early))
            }
            Err(error) => {
                streams.remove(session_id);
                Err(error)
            }
        }
    }

    pub async fn unsubscribe(&self, session_id: &str) -> Result<(), HostError> {
        lock(&self.streams).remove(session_id);
        lock(&self.snapshots).retain(|entry| entry.session_id != session_id);
        self.session_request(session_id, "harness.unsubscribe", None)
            .await
            .map(drop)
    }

    pub async fn snapshot(&self, session_id: &str) -> Result<Subscribed, HostError> {
        // Keep the particular base alive across eviction and overlapping reads.
        // Old host generations ignore known and return a normal full reply.
        let prior = lock(&self.snapshots)
            .iter()
            .find(|base| base.session_id == session_id)
            .cloned();
        let known = prior.as_ref().map_or("", |base| base.receipt.as_str());
        let connection = self.route(session_id).await?;
        let started = std::time::Instant::now();
        let value = connection
            .request(
                "harness.snapshot",
                json!({
                    "session_id": session_id, "known": known
                }),
            )
            .await?;
        let elapsed = started.elapsed();
        let unchanged = value.get("unchanged").and_then(Value::as_str);
        tracing::debug!(target: "patterm::thread_load", session_id, host_us = elapsed.as_micros() as u64,
            reused = unchanged.is_some(), "host snapshot");
        if let Some(token) = unchanged {
            return prior
                .filter(|base| base.receipt == token)
                .map(|base| base.value.clone())
                .ok_or_else(|| HostError::Protocol("invalid host snapshot receipt".into()));
        }
        let receipt = value
            .get("receipt")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let current: Subscribed = decode(value)?;
        // Store only the host projection. Server approvals, archives and held
        // prompts are applied to a separate copy on every request.
        let base = receipt.map(|receipt| {
            Arc::new(SnapshotBase {
                session_id: session_id.to_owned(),
                receipt,
                value: current.clone(),
            })
        });
        let mut snapshots = lock(&self.snapshots);
        snapshots.retain(|entry| entry.session_id != session_id);
        if let Some(base) = base {
            if snapshots.len() >= 8 {
                snapshots.pop_front();
            }
            snapshots.push_back(base);
        }
        Ok(current)
    }

    pub async fn older(&self, session_id: &str, cursor: &str) -> Result<OlderPage, HostError> {
        let request = OlderRequest {
            session_id: session_id.to_owned(),
            cursor: cursor.to_owned(),
        };
        let connection = self.route(session_id).await?;
        decode(
            connection
                .request("harness.older", serde_json::to_value(&request)?)
                .await?,
        )
    }

    /// One driver call. Never retried: a lost connection may or may not
    /// have delivered it.
    pub async fn command(&self, session_id: &str, command: Command) -> Result<Value, HostError> {
        if self.stopping() && matches!(command, Command::Prompt(_) | Command::FocusPrompt(_)) {
            return Err(HostError::Refused("Patterm is shutting down".to_owned()));
        }
        let request = CommandRequest {
            session_id: session_id.to_owned(),
            command,
        };
        let connection = self.route(session_id).await?;
        connection
            .request_within(
                "harness.command",
                serde_json::to_value(&request)?,
                COMMAND_TIMEOUT,
            )
            .await
    }

    /// Stops a session's agent and forgets it.
    pub async fn stop(&self, session_id: &str) -> Result<(), HostError> {
        let connection = self.route(session_id).await?;
        // Forgotten before the request: a drained host stopping its last
        // session exits right after answering, and that exit is expected
        // only once no session routes to it.
        let generation = lock(&self.routes).remove(session_id);
        let params = serde_json::to_value(SessionRef {
            session_id: session_id.to_owned(),
        })?;
        if let Err(error) = connection
            .request_within("harness.stop", params, COMMAND_TIMEOUT)
            .await
        {
            if let Some(generation) = generation {
                lock(&self.routes).insert(session_id.to_owned(), generation);
            }
            return Err(error);
        }
        lock(&self.streams).remove(session_id);
        lock(&self.snapshots).retain(|entry| entry.session_id != session_id);
        // An older generation exits with its last session: stop holding it.
        if let Some(generation) = generation {
            let mut state = self.state.lock().await;
            let retired = state.current.as_ref() != Some(&generation)
                && !lock(&self.routes)
                    .values()
                    .any(|route| *route == generation);
            if retired {
                state.hosts.remove(&generation);
                self.start_events.notify_waiters();
            }
        }
        Ok(())
    }

    /// Reads one frame from a host into what the session service applies.
    pub fn accept(&self, frame: &Frame) -> Option<Update> {
        match frame.kind {
            FRAME_EVENTS => {
                let batch: EventBatch = match serde_json::from_slice(&frame.payload) {
                    Ok(batch) => batch,
                    Err(error) => {
                        tracing::warn!(%error, "a harness host sent unreadable events");
                        return None;
                    }
                };
                let mut streams = lock(&self.streams);
                let stream = streams.get_mut(&batch.session_id)?;
                match stream.accept(&batch.epoch, batch.events) {
                    stream::Accepted::Apply(events) if events.is_empty() => None,
                    stream::Accepted::Apply(events) => Some(Update::Events {
                        session_id: batch.session_id,
                        events,
                    }),
                    stream::Accepted::Held => None,
                    stream::Accepted::Gap => {
                        streams.remove(&batch.session_id);
                        Some(Update::Resync {
                            session_id: batch.session_id,
                        })
                    }
                }
            }
            FRAME_REALTIME => match serde_json::from_slice::<RealtimeEvent>(&frame.payload) {
                Ok(event) => Some(Update::Realtime {
                    session_id: event.session_id,
                    method: event.method,
                    params: event.params,
                }),
                Err(error) => {
                    tracing::warn!(%error, "a harness host sent an unreadable realtime event");
                    None
                }
            },
            FRAME_SESSION => match serde_json::from_slice(&frame.payload) {
                Ok(info) => Some(Update::Session(info)),
                Err(error) => {
                    tracing::warn!(%error, "a harness host sent an unreadable session");
                    None
                }
            },
            kind => {
                tracing::warn!(kind, "a harness host sent an unknown frame");
                None
            }
        }
    }

    pub fn stopping(&self) -> bool {
        self.stopping.load(Ordering::Relaxed)
    }

    /// Quit: refuses new sessions and prompts from now on.
    pub fn begin_stopping(&self) {
        self.stopping.store(true, Ordering::Relaxed);
        self.start_events.notify_waiters();
    }

    /// A failed Quit allows recovery, sessions and prompts again.
    pub fn end_stopping(&self) {
        self.stopping.store(false, Ordering::Relaxed);
    }

    async fn current(
        &self,
        supervisor: &Supervisor,
    ) -> Result<(String, Arc<HostConnection>), HostError> {
        let mut state = self.state.lock().await;
        if let Some(id) = &state.current
            && let Some(host) = state.hosts.get(id)
        {
            return Ok((id.clone(), host.connection.clone()));
        }
        let generation = supervisor.current(Role::Harness).await?;
        supervisor.start(&generation, &child_environment()).await?;
        let connection = self.connect(supervisor, &generation, false).await?;
        state.current = Some(generation.id.clone());
        state.hosts.insert(
            generation.id.clone(),
            Host {
                connection: connection.clone(),
                generation: Some(generation.clone()),
            },
        );
        Ok((generation.id, connection))
    }

    async fn connect(
        &self,
        supervisor: &Supervisor,
        generation: &crate::hosts::Generation,
        draining: bool,
    ) -> Result<Arc<HostConnection>, HostError> {
        let (connection, frames) = supervisor.connect(generation).await?;
        let retired = draining.then(|| (self.routes.clone(), generation.id.clone()));
        tokio::spawn(forward(
            frames,
            self.frames.clone(),
            generation.clone(),
            retired,
        ));
        Ok(Arc::new(connection))
    }

    /// One worker per disconnected generation. Only a successful handover
    /// starts another reader, so repeated EOFs cannot fork recovery loops.
    pub async fn recover(&self, supervisor: &Supervisor, generation: Generation) {
        let mut delay = Duration::from_millis(500);
        loop {
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_secs(10));
            if self.stopping() {
                continue;
            }
            match self.reattach(supervisor, &generation).await {
                Ok(()) => return,
                Err(error) => {
                    tracing::warn!(%error, generation = %generation.id, "could not reattach harness controller")
                }
            }
            if matches!(supervisor.is_active(&generation).await, Ok(false)) && !self.stopping() {
                self.retire_stopped(&generation).await;
                return;
            }
        }
    }

    /// Only after the supervisor confirms the process is gone. The next
    /// explicit launch may start a fresh current generation as usual.
    pub(crate) async fn retire_stopped(&self, generation: &Generation) {
        let missing = {
            let mut state = self.state.lock().await;
            state.hosts.remove(&generation.id);
            if state.current.as_ref() == Some(&generation.id) {
                state.current = None;
            }
            self.reconcile_routes(generation, HashMap::new(), None)
        };
        lock(&self.reattaching).remove(&generation.id);
        self.start_events.notify_waiters();
        tracing::warn!(generation = %generation.id, sessions = missing.len(), "harness host stopped");
        for update in missing {
            if self.frames.send(update).await.is_err() {
                break;
            }
        }
    }

    fn reconcile_routes(
        &self,
        generation: &Generation,
        mut held: HashMap<String, SessionInfo>,
        connection: Option<Arc<HostConnection>>,
    ) -> Vec<Incoming> {
        let mut routes = lock(&self.routes);
        let mut updates = Vec::new();
        let mut resume = Vec::new();
        lock(&self.snapshots).retain(|base| routes.get(&base.session_id) != Some(&generation.id));
        lock(&self.streams).retain(|session, _| routes.get(session) != Some(&generation.id));
        routes.retain(|session, owner| {
            if *owner != generation.id {
                return true;
            }
            if let Some(info) = held.remove(session) {
                resume.push(info);
                true
            } else {
                updates.push(Incoming::Missing(session.clone()));
                false
            }
        });
        if let Some(connection) = connection {
            updates.push(Incoming::Resume(connection, resume));
        }
        updates
    }

    async fn reattach(
        &self,
        supervisor: &Supervisor,
        generation: &Generation,
    ) -> Result<(), HostError> {
        let reattaching = lock(&self.reattaching)
            .entry(generation.id.clone())
            .or_default()
            .clone();
        let _reattaching = reattaching.lock().await;
        {
            let state = self.state.lock().await;
            if state
                .hosts
                .get(&generation.id)
                .is_some_and(|host| host.connection.is_open() && host.generation.is_some())
            {
                return Ok(());
            }
        }
        let (connection, frames) = supervisor.connect(generation).await?;
        let listed: Sessions = decode(connection.request("harness.list", json!({})).await?)?;
        let held: HashMap<_, _> = listed
            .sessions
            .into_iter()
            .map(|info| (info.session_id.clone(), info))
            .collect();
        let (draining, updates) = {
            let mut state = self.state.lock().await;
            let draining = state.current.as_ref() != Some(&generation.id);
            let Some(host) = state.hosts.get_mut(&generation.id) else {
                return Ok(());
            };
            host.connection = Arc::new(connection);
            if host.generation.is_none() {
                host.generation = Some(generation.clone());
            }
            let updates = self.reconcile_routes(generation, held, Some(host.connection.clone()));
            (draining, updates)
        };
        tracing::info!(generation = %generation.id, "reattached harness controller");
        for update in updates {
            if self.frames.send(update).await.is_err() {
                return Ok(());
            }
        }
        let retired = draining.then(|| (self.routes.clone(), generation.id.clone()));
        tokio::spawn(forward(
            frames,
            self.frames.clone(),
            generation.clone(),
            retired,
        ));
        Ok(())
    }

    async fn route(&self, session_id: &str) -> Result<Arc<HostConnection>, HostError> {
        let generation = lock(&self.routes)
            .get(session_id)
            .cloned()
            .ok_or_else(|| HostError::Refused(format!("session not found: {session_id}")))?;
        let state = self.state.lock().await;
        state
            .hosts
            .get(&generation)
            .map(|host| host.connection.clone())
            .ok_or_else(|| {
                HostError::Refused("the harness host for this session is unavailable".to_owned())
            })
    }

    async fn session_request(
        &self,
        session_id: &str,
        method: &str,
        timeout: Option<Duration>,
    ) -> Result<Value, HostError> {
        let params = serde_json::to_value(SessionRef {
            session_id: session_id.to_owned(),
        })?;
        let connection = self.route(session_id).await?;
        match timeout {
            Some(timeout) => connection.request_within(method, params, timeout).await,
            None => connection.request(method, params).await,
        }
    }
}

/// `retired` names a drained generation and the routes to check: once
/// none leads to it, its exit is the drain finishing, not a lost host.
async fn forward(
    mut from: mpsc::Receiver<Frame>,
    to: mpsc::Sender<Incoming>,
    generation: Generation,
    retired: Option<(Routes, String)>,
) {
    while let Some(frame) = from.recv().await {
        if to.send(Incoming::Frame(frame)).await.is_err() {
            return;
        }
    }
    if let Some((routes, generation)) = retired
        && !lock(&routes).values().any(|route| *route == generation)
    {
        tracing::info!(generation, "a drained harness host finished");
        return;
    }
    tracing::warn!(generation = %generation.id, "harness controller disconnected; reconnecting in place");
    let _ = to.send(Incoming::Disconnected(generation)).await;
}

fn decode<T: DeserializeOwned>(value: Value) -> Result<T, HostError> {
    serde_json::from_value(value).map_err(|error| HostError::Protocol(error.to_string()))
}

/// A failure after `harness.start` was sent that does not prove the host
/// rejected it.
fn ambiguous_start(error: &HostError) -> bool {
    matches!(
        error,
        HostError::ConnectionLost
            | HostError::Timeout(_)
            | HostError::Io(_)
            | HostError::Protocol(_)
    )
}

/// A test-only in-process route, never registered in production: it makes
/// an already-connected fake host the current generation for one session,
/// so a unit test can exercise the real `Harnesses::start`,
/// `subscribe` and `command` paths without systemd.
#[cfg(test)]
impl Harnesses {
    pub(crate) async fn attach_test_host(
        &self,
        generation: &str,
        session_id: &str,
        connection: HostConnection,
    ) {
        let mut state = self.state.lock().await;
        state.current = Some(generation.to_owned());
        state.hosts.insert(
            generation.to_owned(),
            Host {
                connection: Arc::new(connection),
                generation: None,
            },
        );
        lock(&self.routes).insert(session_id.to_owned(), generation.to_owned());
    }
}
