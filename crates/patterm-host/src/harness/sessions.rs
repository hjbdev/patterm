//! The sessions a harness host holds, and the boundary that keeps one
//! session's failure from reaching the others.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use patterm_harness::projection::{APPEND_FLUSH, DeliveryStatus, Event, OlderPage, Snapshot};
use patterm_protocol::harness_host::{
    Command, EventBatch, Harness, RealtimeEvent, SessionInfo, Start, Subscribed,
};
use serde_json::{Map, Value};
use tokio::sync::{Notify, mpsc, oneshot};

use super::StartRefusal;
use super::socket::Outbox;

pub(super) type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A running session: its driver and projection, behind the operations the
/// wire offers. Errors are messages for the server to show.
pub(super) trait Live: Send + Sync {
    fn native_id(&self) -> String;
    fn status(&self) -> DeliveryStatus;
    /// Flushes streamed text first, so the snapshot's revision covers it.
    fn snapshot(&self) -> Boxed<'_, Result<Snapshot, String>>;
    fn older<'a>(&'a self, cursor: &'a str) -> Boxed<'a, Result<OlderPage, String>>;
    fn command(&self, command: Command) -> Boxed<'_, Result<Value, String>>;
    fn stop(&self) -> Boxed<'_, ()>;
    fn codex_instructions(&self) -> Option<String> {
        None
    }
    /// See [`SessionInfo::saved`].
    fn saved(&self) -> Option<Value> {
        None
    }
}

/// What a harness's start function gets.
pub(super) struct Context {
    /// A private directory for this session's files, removed when it stops.
    pub dir: PathBuf,
    pub images: Option<PathBuf>,
    pub sink: Sink,
    /// The host's shared OpenCode daemon client.
    pub opencode: Arc<opencode_shared::Slot>,
}

/// Where a session's events go: to the controller while it's subscribed.
#[derive(Clone)]
pub(super) struct Sink {
    registry: Weak<Registry>,
    session_id: Arc<str>,
    epoch: Epoch,
}

/// A session's epoch, shared by its entry and its sink: a new one tells the
/// controller to drop what it holds and read a snapshot.
type Epoch = Arc<Mutex<Arc<str>>>;

impl Sink {
    pub fn send(&self, events: Vec<Event>) {
        if events.is_empty() {
            return;
        }
        if let Some(registry) = self.registry.upgrade() {
            let epoch = lock(&self.epoch).clone();
            registry.forward(&self.session_id, &epoch, events);
        }
    }

    /// Passes one native voice notification to the controller.
    pub fn realtime(&self, method: &str, params: &Map<String, Value>) {
        if let Some(registry) = self.registry.upgrade() {
            registry.forward_realtime(&self.session_id, method, params.clone());
        }
    }

    /// Sends the session's info again, such as after its saved launch
    /// fields change.
    pub fn announce(&self) {
        if let Some(registry) = self.registry.upgrade()
            && let Ok(entry) = registry.entry(&self.session_id)
        {
            registry.announce(&self.session_id, &entry);
        }
    }

    /// Starts a new epoch, for a session whose transcript was replaced
    /// wholesale: revisions start again, and the controller resynchronises.
    /// Call while holding the projection, before sending any of its events.
    pub fn renew(&self) {
        if let Some(registry) = self.registry.upgrade() {
            *lock(&self.epoch) = registry.next_epoch();
        }
    }

    /// Runs a session's event pump. A panic in it fails this session alone.
    pub fn spawn(&self, pump: impl Future<Output = ()> + Send + 'static) {
        self.spawn_failing(async move {
            pump.await;
            None
        });
    }

    /// Runs a session's event pump that can end by failing the session,
    /// with the reason it returns. A panic fails it too.
    pub fn spawn_failing(&self, pump: impl Future<Output = Option<String>> + Send + 'static) {
        let (registry, session_id) = (self.registry.clone(), self.session_id.clone());
        let task = tokio::spawn(pump);
        tokio::spawn(async move {
            let ended = task.await;
            let Some(registry) = registry.upgrade() else {
                return;
            };
            match ended {
                Ok(Some(reason)) => registry.fail(&session_id, &reason).await,
                Err(error) if error.is_panic() => {
                    registry
                        .fail(&session_id, "the session's event pump failed")
                        .await;
                }
                _ => registry.ended(&session_id),
            }
        });
    }
}

/// A session's side of its event pump. Each sends what it publishes
/// through its [`Sink`] while still holding its projection, so events leave
/// in revision order whatever else reads the projection meanwhile.
pub(super) trait Pumped: Send + Sync + 'static {
    type Event: Send + 'static;
    /// Whether the agent is gone after this event, which ends the session:
    /// drivers keep their event channel open after their agent exits.
    fn ends(event: &Self::Event) -> bool;
    /// Applies one driver event and sends what it changed. Returns whether
    /// streamed text is held back for [`Pumped::flush`].
    fn apply(&self, event: Self::Event) -> impl Future<Output = bool> + Send;
    /// Sends the streamed text held back.
    fn flush(&self) -> impl Future<Output = ()> + Send;
}

/// Applies a session's driver events as they come, holding streamed text
/// back up to [`APPEND_FLUSH`] so bursts go as one event. Ends with the
/// driver's events or the session.
pub(super) async fn pump<P: Pumped>(
    session: Weak<P>,
    mut events: mpsc::UnboundedReceiver<P::Event>,
) {
    // Set by the first held delta, never pushed back by later ones, so a
    // steady stream still goes out every APPEND_FLUSH.
    let mut flush_at: Option<tokio::time::Instant> = None;
    loop {
        let event = match flush_at {
            Some(deadline) => {
                tokio::select! {
                    event = events.recv() => event,
                    () = tokio::time::sleep_until(deadline) => {
                        flush_at = None;
                        match session.upgrade() {
                            Some(session) => session.flush().await,
                            None => return,
                        }
                        continue;
                    }
                }
            }
            None => events.recv().await,
        };
        let Some(session) = session.upgrade() else {
            return;
        };
        let Some(event) = event else {
            session.flush().await;
            return;
        };
        let ends = P::ends(&event);
        if !session.apply(event).await {
            flush_at = None;
        } else if flush_at.is_none() {
            flush_at = Some(tokio::time::Instant::now() + APPEND_FLUSH);
        }
        if ends {
            session.flush().await;
            return;
        }
    }
}

struct Entry {
    harness: Harness,
    epoch: Epoch,
    live: Arc<dyn Live>,
    dir: PathBuf,
    subscribed: AtomicBool,
    ended: AtomicBool,
    failure: Mutex<Option<String>>,
    /// Commands that must reach the agent in order, run one at a time.
    ordered: mpsc::UnboundedSender<Ordered>,
}

type Reply = oneshot::Sender<Result<Value, String>>;
type Ordered = (Command, Reply);

pub(super) struct Registry {
    sessions: Mutex<HashMap<String, Arc<Entry>>>,
    /// Starts accepted but not yet finished. Registered synchronously before
    /// the start task runs so the controller can tell pending from missing.
    pending: Mutex<HashSet<String>>,
    /// The session directories' parent, in the generation's directory.
    root: PathBuf,
    incarnation: String,
    epochs: AtomicU64,
    /// Names session directories: `s/<n>`, never the session ID, whose
    /// length would push Codex's `s/<n>/sock` past the AF_UNIX limit.
    directories: AtomicU64,
    outbox: Mutex<Option<Outbox>>,
    draining: AtomicBool,
    pub emptied: Notify,
    pub opencode: Arc<opencode_shared::Slot>,
}

pub(super) use super::opencode::shared as opencode_shared;

impl Registry {
    pub fn new(root: PathBuf, incarnation: String) -> Arc<Self> {
        Arc::new(Self {
            sessions: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashSet::new()),
            root,
            incarnation,
            epochs: AtomicU64::new(0),
            directories: AtomicU64::new(0),
            outbox: Mutex::new(None),
            draining: AtomicBool::new(false),
            emptied: Notify::new(),
            opencode: Arc::default(),
        })
    }

    fn next_epoch(&self) -> Arc<str> {
        format!(
            "{}-{}",
            self.incarnation,
            self.epochs.fetch_add(1, Ordering::SeqCst)
        )
        .into()
    }

    pub fn attach(&self, outbox: Outbox) {
        *lock(&self.outbox) = Some(outbox);
    }

    /// The controller left: nothing it subscribed to streams any more.
    pub fn detach(&self) {
        *lock(&self.outbox) = None;
        for entry in lock(&self.sessions).values() {
            entry.subscribed.store(false, Ordering::SeqCst);
        }
    }

    pub fn drain(&self) {
        self.draining.store(true, Ordering::SeqCst);
    }

    /// Lets the host exit if it's draining and holds nothing. Called once
    /// the reply that emptied it is queued, so the controller gets it.
    pub fn retire_if_empty(&self) {
        if self.draining.load(Ordering::SeqCst)
            && lock(&self.sessions).is_empty()
            && lock(&self.pending).is_empty()
        {
            self.emptied.notify_one();
        }
    }

    /// Registers a start synchronously, before its task runs.
    pub(super) fn reserve_start(&self, session_id: &str) -> Result<(), StartRefusal> {
        if !lock(&self.pending).insert(session_id.to_owned()) {
            return Err(StartRefusal::message(format!(
                "session {session_id} is already starting"
            )));
        }
        Ok(())
    }

    /// Clears a start once it has succeeded or failed.
    pub(super) fn finish_start(&self, session_id: &str) {
        lock(&self.pending).remove(session_id);
    }

    pub fn pending_starts(&self) -> Vec<String> {
        let mut pending: Vec<_> = lock(&self.pending).iter().cloned().collect();
        pending.sort();
        pending
    }

    /// Waits, briefly, until the controller has been sent everything queued
    /// for it.
    pub async fn flushed(&self) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while lock(&self.outbox).as_ref().is_some_and(Outbox::pending)
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    pub fn list(&self) -> Vec<SessionInfo> {
        let sessions: Vec<_> = lock(&self.sessions)
            .iter()
            .map(|(id, entry)| (id.clone(), entry.clone()))
            .collect();
        sessions
            .into_iter()
            .map(|(id, entry)| info(&id, &entry))
            .collect()
    }

    pub async fn start(self: &Arc<Self>, start: Start) -> Result<SessionInfo, StartRefusal> {
        if self.draining.load(Ordering::SeqCst) {
            return Err(StartRefusal::message(
                "this harness host is draining; start the session on the current one",
            ));
        }
        if !is_session_id(&start.session_id) {
            return Err(StartRefusal::message(
                "a session ID must be 1–128 ASCII letters, digits, hyphens or underscores",
            ));
        }
        if lock(&self.sessions).contains_key(&start.session_id) {
            return Err(StartRefusal::message(format!(
                "session {} is already running",
                start.session_id
            )));
        }
        let epoch: Epoch = Arc::new(Mutex::new(self.next_epoch()));
        let dir = self
            .root
            .join(self.directories.fetch_add(1, Ordering::SeqCst).to_string());
        private_directory(&dir).map_err(|error| {
            StartRefusal::message(format!("could not prepare the session: {error}"))
        })?;
        let harness = start.launch.harness();
        let context = Context {
            dir: dir.clone(),
            images: start.images,
            sink: Sink {
                registry: Arc::downgrade(self),
                session_id: start.session_id.clone().into(),
                epoch: epoch.clone(),
            },
            opencode: self.opencode.clone(),
        };
        let launch = start.launch;
        // A start that panics fails alone; its directory goes with it.
        let started = tokio::spawn(async move {
            match launch {
                patterm_protocol::harness_host::Launch::Claude(launch) => {
                    super::claude::start(launch, context)
                        .await
                        .map_err(StartRefusal::message)
                }
                patterm_protocol::harness_host::Launch::Codex(launch) => {
                    super::codex::start(launch, context).await
                }
                patterm_protocol::harness_host::Launch::Agy(launch) => {
                    super::acp::start(launch, context)
                        .await
                        .map_err(StartRefusal::message)
                }
                patterm_protocol::harness_host::Launch::OpenCode(launch) => {
                    super::opencode::start(launch, context)
                        .await
                        .map_err(StartRefusal::message)
                }
            }
        })
        .await
        .unwrap_or_else(|_| Err(StartRefusal::message("the session failed to start")));
        let live = match started {
            Ok(live) => live,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(error);
            }
        };
        let (ordered, queue) = mpsc::unbounded_channel();
        let entry = Arc::new(Entry {
            harness,
            epoch,
            live,
            dir,
            subscribed: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            failure: Mutex::new(None),
            ordered,
        });
        tokio::spawn(run_ordered(
            Arc::downgrade(self),
            start.session_id.clone(),
            queue,
        ));
        lock(&self.sessions).insert(start.session_id.clone(), entry.clone());
        Ok(info(&start.session_id, &entry))
    }

    /// Streams the session's events from now, and returns a snapshot: the
    /// controller applies only events past its revision.
    pub async fn subscribe(self: &Arc<Self>, session_id: &str) -> Result<Subscribed, String> {
        let entry = self.entry(session_id)?;
        entry.subscribed.store(true, Ordering::SeqCst);
        self.snapshot(session_id).await
    }

    pub fn unsubscribe(&self, session_id: &str) -> Result<(), String> {
        self.entry(session_id)?
            .subscribed
            .store(false, Ordering::SeqCst);
        Ok(())
    }

    pub async fn snapshot(self: &Arc<Self>, session_id: &str) -> Result<Subscribed, String> {
        let entry = self.entry(session_id)?;
        // A renewal while the snapshot was read leaves it in either epoch,
        // so it's read again in the new one.
        loop {
            let epoch = lock(&entry.epoch).clone();
            let live = entry.live.clone();
            let snapshot = self
                .guarded(session_id, async move { live.snapshot().await })
                .await?;
            if *lock(&entry.epoch) == epoch {
                return Ok(Subscribed {
                    epoch: epoch.to_string(),
                    snapshot,
                });
            }
        }
    }

    pub async fn older(
        self: &Arc<Self>,
        session_id: &str,
        cursor: String,
    ) -> Result<OlderPage, String> {
        let live = self.entry(session_id)?.live.clone();
        self.guarded(session_id, async move { live.older(&cursor).await })
            .await
    }

    pub async fn command(
        self: &Arc<Self>,
        session_id: &str,
        command: Command,
    ) -> Result<Value, String> {
        let entry = self.entry(session_id)?;
        if let Some(failure) = lock(&entry.failure).clone() {
            return Err(failure);
        }
        if entry.ended.load(Ordering::SeqCst) {
            return Err("the agent has exited".into());
        }
        let live = entry.live.clone();
        self.guarded(session_id, async move { live.command(command).await })
            .await
    }

    /// Queues a command behind the session's other ordered commands.
    pub fn enqueue(
        &self,
        session_id: &str,
        command: Command,
    ) -> Result<oneshot::Receiver<Result<Value, String>>, String> {
        let (reply, result) = oneshot::channel();
        self.entry(session_id)?
            .ordered
            .send((command, reply))
            .map_err(|_| "the session stopped".to_owned())?;
        Ok(result)
    }

    pub async fn stop(&self, session_id: &str) -> Result<(), String> {
        let entry = lock(&self.sessions)
            .remove(session_id)
            .ok_or_else(|| format!("session not found: {session_id}"))?;
        let live = entry.live.clone();
        // A stop that panics still forgets the session.
        let _ = tokio::spawn(async move { live.stop().await }).await;
        let _ = std::fs::remove_dir_all(&entry.dir);
        Ok(())
    }

    /// Stops every session, for the host's own shutdown.
    pub async fn stop_all(&self) {
        let ids: Vec<String> = lock(&self.sessions).keys().cloned().collect();
        for id in ids {
            let _ = self.stop(&id).await;
        }
    }

    fn entry(&self, session_id: &str) -> Result<Arc<Entry>, String> {
        lock(&self.sessions)
            .get(session_id)
            .cloned()
            .ok_or_else(|| format!("session not found: {session_id}"))
    }

    /// Runs one session's work on its own task: a panic fails that session
    /// and stops its agent, and the others carry on.
    async fn guarded<T: Send + 'static>(
        &self,
        session_id: &str,
        work: impl Future<Output = Result<T, String>> + Send + 'static,
    ) -> Result<T, String> {
        match tokio::spawn(work).await {
            Ok(result) => result,
            Err(_) => {
                self.fail(session_id, "the session failed").await;
                Err("the session failed; its agent was stopped".into())
            }
        }
    }

    async fn fail(&self, session_id: &str, reason: &str) {
        let Ok(entry) = self.entry(session_id) else {
            return;
        };
        {
            let mut failure = lock(&entry.failure);
            if failure.is_some() {
                return;
            }
            *failure = Some(reason.to_owned());
        }
        tracing::error!(
            session_id,
            harness = entry.harness.as_str(),
            reason,
            "a harness session failed"
        );
        let live = entry.live.clone();
        let _ = tokio::spawn(async move { live.stop().await }).await;
        entry.ended.store(true, Ordering::SeqCst);
        self.announce(session_id, &entry);
    }

    /// The driver's events ended: its agent exited.
    fn ended(&self, session_id: &str) {
        let Ok(entry) = self.entry(session_id) else {
            return;
        };
        if !entry.ended.swap(true, Ordering::SeqCst) {
            self.announce(session_id, &entry);
        }
    }

    fn announce(&self, session_id: &str, entry: &Entry) {
        if let Some(outbox) = lock(&self.outbox).as_ref() {
            outbox.session(&info(session_id, entry));
        }
    }

    fn forward(&self, session_id: &str, epoch: &str, events: Vec<Event>) {
        let subscribed = lock(&self.sessions)
            .get(session_id)
            .is_some_and(|entry| entry.subscribed.load(Ordering::SeqCst));
        if !subscribed {
            return;
        }
        let batch = EventBatch {
            session_id: session_id.to_owned(),
            epoch: epoch.to_owned(),
            events,
        };
        if let Some(outbox) = lock(&self.outbox).as_ref() {
            outbox.events(&batch);
        }
    }

    fn forward_realtime(&self, session_id: &str, method: &str, params: Map<String, Value>) {
        let subscribed = lock(&self.sessions)
            .get(session_id)
            .is_some_and(|entry| entry.subscribed.load(Ordering::SeqCst));
        if !subscribed {
            return;
        }
        if let Some(outbox) = lock(&self.outbox).as_ref() {
            outbox.realtime(&RealtimeEvent {
                session_id: session_id.to_owned(),
                method: method.to_owned(),
                params,
            });
        }
    }
}

async fn run_ordered(
    registry: Weak<Registry>,
    session_id: String,
    mut queue: mpsc::UnboundedReceiver<Ordered>,
) {
    while let Some((command, reply)) = queue.recv().await {
        let Some(registry) = registry.upgrade() else {
            return;
        };
        let _ = reply.send(registry.command(&session_id, command).await);
    }
}

fn info(session_id: &str, entry: &Entry) -> SessionInfo {
    let failure = lock(&entry.failure).clone();
    SessionInfo {
        session_id: session_id.to_owned(),
        harness: entry.harness,
        native_id: entry.live.native_id(),
        epoch: lock(&entry.epoch).to_string(),
        ended: entry.ended.load(Ordering::SeqCst),
        status: if failure.is_some() {
            DeliveryStatus::Error
        } else {
            entry.live.status()
        },
        failure,
        saved: entry.live.saved(),
        codex_instructions: entry.live.codex_instructions(),
    }
}

fn is_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn private_directory(dir: &std::path::Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // Nothing here holds an invariant across a panic; a poisoned lock is as
    // good as any.
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
