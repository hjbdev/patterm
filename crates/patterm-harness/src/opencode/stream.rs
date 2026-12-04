//! The daemon's one event stream. It carries every session on the daemon, so
//! Patterm keeps a single connection for all of its sessions and hands each
//! only the events about it; closing it never stops the daemon or an agent.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime};

use http_body_util::BodyExt as _;
use hyper::body::Incoming;
use serde_json::{Map, Value};
use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;

use super::activity::{self, Activity, Execution, Job, execution_event, is_request};
use super::transport::MAX_RESPONSE_BYTES;
use super::{
    NativeEvent, OpenCodeError, OpenCodeEvent, OpenCodeSession, Shared, State, Subagent, Watch,
    goal, native_time, subagent_session,
};
use crate::lock;

const RECONNECT_ATTEMPTS: u32 = 8;
// Distinct unknown event types counted per session.
const UNHANDLED_LIMIT: usize = 100;

type Opened = Option<Result<(), OpenCodeError>>;

#[derive(Default)]
pub(super) struct Stream {
    // Names the current connection or retry, so a superseded one stops.
    generation: u64,
    task: Option<AbortHandle>,
    connected: bool,
    attempts: u32,
    // The first open in flight, for subscribers that arrive during it.
    opening: Option<watch::Receiver<Opened>>,
}

enum Phase {
    /// Open now. A first open reports its result to the subscribers waiting
    /// on it and leaves a failure to them.
    Open(Option<watch::Sender<Opened>>),
    /// Wait out the backoff, then open.
    Retry,
}

impl OpenCodeSession {
    /// Joins the daemon's event stream. Events about this session then
    /// arrive on its channel, starting with [`OpenCodeEvent::Stale`] so the
    /// reader takes a snapshot to apply them to. Fails when the stream
    /// cannot be opened; a later drop is retried and reported as events.
    pub async fn subscribe(&self) -> Result<(), OpenCodeError> {
        self.shared.daemon().await?;
        let generation = {
            let mut state = lock(&self.shared.state);
            state.generations += 1;
            let generation = state.generations;
            let (jobs, queue) = mpsc::unbounded_channel();
            self.held(&mut state)?.watch = Some(Watch {
                generation,
                activity: Activity::default(),
                jobs,
            });
            tokio::spawn(activity::work(
                self.shared.clone(),
                self.cli.clone(),
                self.id.clone(),
                generation,
                queue,
            ));
            generation
        };
        let joined = self.shared.join_stream().await;
        let mut state = lock(&self.shared.state);
        let Ok(session) = self.held(&mut state) else {
            return joined;
        };
        if session.watch.as_ref().map(|watch| watch.generation) != Some(generation) {
            return joined;
        }
        if joined.is_ok() {
            session.out.emit(OpenCodeEvent::Stale);
        } else {
            state.unwatch(&self.id);
            // Other subscribers may remain; they still get a reconnect.
            if state.watched() && state.stream.idle() {
                state.start_stream(self.shared.clone(), Phase::Retry);
            }
        }
        joined
    }

    /// Leaves the event stream and drops what it derived for this session.
    pub fn unsubscribe(&self) {
        let mut state = lock(&self.shared.state);
        if self.held(&mut state).is_ok() {
            state.unwatch(&self.id);
        }
    }
}

impl Stream {
    // Neither connected nor on its way to be.
    fn idle(&self) -> bool {
        !self.connected && self.opening.is_none() && self.task.is_none()
    }
}

impl State {
    pub(super) fn unwatch(&mut self, id: &str) {
        if let Some(session) = self.sessions.get_mut(id) {
            session.watch = None;
        }
        if !self.watched() {
            self.stream.connected = false;
            self.stream.attempts = 0;
            self.stream.opening = None;
            self.stream.generation += 1;
            if let Some(task) = self.stream.task.take() {
                task.abort();
            }
        }
    }

    fn watched(&self) -> bool {
        self.sessions
            .values()
            .any(|session| session.watch.is_some())
    }

    fn watching(&self, id: &str) -> bool {
        self.sessions
            .get(id)
            .is_some_and(|session| session.watch.is_some())
    }

    fn start_stream(&mut self, shared: Arc<Shared>, phase: Phase) {
        self.stream.generation += 1;
        if let Some(task) = self.stream.task.take() {
            task.abort();
        }
        let generation = self.stream.generation;
        let supervisor = tokio::spawn(supervise(shared.clone(), generation, phase));
        self.stream.task = Some(supervisor.abort_handle());
        // A panic would leave the stream marked connected with nothing
        // reading it: reconnect as a dropped stream does, so watched
        // sessions hear it reconnecting and reseed when it reopens. Aborts
        // are deliberate.
        tokio::spawn(async move {
            if let Err(error) = supervisor.await
                && error.is_panic()
            {
                tracing::warn!("OpenCode's event stream supervisor panicked");
                let restart = shared.clone();
                shared.current(generation, |state| {
                    state.stream.connected = false;
                    state.stream.opening = None;
                    state.stream.task = None;
                    if state.watched() {
                        state.start_stream(restart, Phase::Retry);
                    }
                });
            }
        });
    }

    fn broadcast(&mut self, event: &OpenCodeEvent) {
        for session in self.sessions.values_mut() {
            if session.watch.is_some() {
                session.out.emit(event.clone());
            }
        }
    }
}

impl Shared {
    async fn join_stream(self: &Arc<Self>) -> Result<(), OpenCodeError> {
        let mut opening = {
            let mut state = lock(&self.state);
            if state.stream.connected {
                return Ok(());
            }
            match &state.stream.opening {
                Some(opening) => opening.clone(),
                None => {
                    let (opened, opening) = watch::channel(None);
                    state.stream.opening = Some(opening.clone());
                    state.start_stream(self.clone(), Phase::Open(Some(opened)));
                    opening
                }
            }
        };
        match opening.wait_for(Option::is_some).await {
            Ok(opened) => opened.clone().unwrap_or(Ok(())),
            Err(_) => Err(OpenCodeError::refused(
                "OpenCode event stream could not be opened",
            )),
        }
    }

    // Runs against the stream's state, unless this connection was replaced
    // or closed.
    fn current<T>(&self, generation: u64, run: impl FnOnce(&mut State) -> T) -> Option<T> {
        let mut state = lock(&self.state);
        (state.stream.generation == generation).then(|| run(&mut state))
    }

    async fn pump(&self, mut body: Incoming) {
        let mut buffer = Vec::new();
        // Heartbeats count as traffic; a connection silent for longer is
        // dead even when the socket never closes, so it is dropped.
        while let Ok(Some(Ok(frame))) =
            tokio::time::timeout(self.config.stream_idle, body.frame()).await
        {
            let Some(chunk) = frame.data_ref() else {
                continue;
            };
            buffer.extend_from_slice(chunk);
            while let Some(boundary) = buffer.windows(2).position(|pair| pair == b"\n\n") {
                let block: Vec<u8> = buffer.drain(..boundary + 2).collect();
                if let Some(envelope) = envelope(&block) {
                    lock(&self.state).dispatch(&envelope);
                }
            }
            // No event is this large; the stream is not one Patterm reads.
            if buffer.len() > MAX_RESPONSE_BYTES {
                return;
            }
        }
    }
}

async fn supervise(shared: Arc<Shared>, generation: u64, mut phase: Phase) {
    loop {
        if let Phase::Open(first) = phase {
            match (shared.open_events().await, first) {
                (Ok(body), first) => {
                    let reopened = first.is_none();
                    let connected = shared.current(generation, |state| {
                        state.stream.attempts = 0;
                        state.stream.opening = None;
                        state.stream.connected = true;
                        if reopened {
                            // The daemon may be a new one, and events were
                            // missed either way.
                            shared.epoch.fetch_add(1, Ordering::SeqCst);
                            state.broadcast(&OpenCodeEvent::Stale);
                        }
                    });
                    if connected.is_none() {
                        return;
                    }
                    if let Some(first) = first {
                        let _ = first.send(Some(Ok(())));
                    }
                    shared.pump(body).await;
                    if shared
                        .current(generation, |state| state.stream.connected = false)
                        .is_none()
                    {
                        return;
                    }
                }
                (Err(error), Some(first)) => {
                    shared.current(generation, |state| {
                        state.stream.opening = None;
                        state.stream.task = None;
                    });
                    let _ = first.send(Some(Err(error)));
                    return;
                }
                (Err(_), None) => {}
            }
        }
        let delay = shared.current(generation, |state| {
            if !state.watched() {
                state.stream.task = None;
                return None;
            }
            state.broadcast(&OpenCodeEvent::Reconnecting);
            state.stream.attempts += 1;
            if state.stream.attempts > RECONNECT_ATTEMPTS {
                state.broadcast(&OpenCodeEvent::Disconnected);
                state.stream.task = None;
                return None;
            }
            let backoff = 250u64 << (state.stream.attempts - 1);
            Some(Duration::from_millis(backoff.min(5_000)))
        });
        let Some(Some(delay)) = delay else {
            return;
        };
        tokio::time::sleep(delay).await;
        phase = Phase::Open(None);
    }
}

// One server-sent event's JSON payload, from its `data:` lines.
fn envelope(block: &[u8]) -> Option<Value> {
    let payload: String = String::from_utf8_lossy(block)
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim)
        .collect();
    serde_json::from_str(&payload).ok()
}

fn string(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str)
}

impl State {
    // Hands one event to the sessions it concerns: the session it names, and
    // for requests, executions and subagent content, the watched sessions it
    // descends from.
    fn dispatch(&mut self, envelope: &Value) {
        if !self.watched() {
            return;
        }
        let kind = string(envelope.get("type")).unwrap_or_default();
        let Some(data) = envelope.get("data").and_then(Value::as_object) else {
            return;
        };
        // Only subagent parentage is kept from the daemon-wide stream; other
        // sessions are looked up when one asks for something or runs. v2
        // events carry the session fields in data; v1 nests them in info.
        if kind == "session.created" {
            let field = |key: &str, nested: &str| {
                string(data.get(key))
                    .or_else(|| string(data.get("info").and_then(|info| info.get(nested))))
                    .filter(|value| !value.is_empty())
            };
            if let (Some(created), Some(parent)) =
                (field("sessionID", "id"), field("parentID", "parentID"))
            {
                self.parents.insert(created, Some(parent.to_owned()));
            }
        }
        // A background shell starting or ending changes the tasks, which
        // only the snapshot lists. `shell.created` names its session in the
        // shell's metadata, and the later events are routed by the shell id.
        // An end whose owner is not known yet is held until a shell listing
        // names the owner.
        if matches!(kind, "shell.created" | "shell.exited" | "shell.deleted") {
            let info = data.get("info");
            let shell = string(info.and_then(|info| info.get("id")))
                .or_else(|| string(data.get("id")))
                .unwrap_or_default();
            let named = string(info.and_then(|info| info.get("metadata")?.get("sessionID")))
                .or_else(|| {
                    string(
                        data.get("metadata")
                            .and_then(|metadata| metadata.get("sessionID")),
                    )
                });
            if let Some(named) = named
                && !shell.is_empty()
            {
                self.shell_owners.insert(shell, named.to_owned());
            }
            let owner = named.or_else(|| self.shell_owners.get(shell).map(String::as_str));
            if let Some(owner) = owner {
                if let Some(session) = self.sessions.get_mut(owner)
                    && session.watch.is_some()
                {
                    session.out.emit(OpenCodeEvent::Stale);
                }
            } else if !shell.is_empty() && kind != "shell.created" {
                self.unowned_shell_ends.insert(shell, ());
            }
            return;
        }
        let named = string(data.get("sessionID"))
            .or_else(|| string(data.get("form").and_then(|form| form.get("sessionID"))));
        let Some(about) = named.filter(|session| !session.is_empty()) else {
            return;
        };

        let mut targets = Vec::new();
        if self.watching(about) {
            targets.push(about.to_owned());
        }
        if is_request(kind)
            || execution_event(kind, data).is_some()
            || self.subagents.contains(about)
        {
            let mut current = about;
            let mut matched = false;
            let mut unknown = false;
            // Depth is bounded so a malformed cycle cannot loop.
            for _ in 0..8 {
                match self.parents.get(current) {
                    None => {
                        unknown = true;
                        break;
                    }
                    // A known root.
                    Some(None) => break,
                    Some(Some(parent)) => {
                        if self.watching(parent) {
                            matched = true;
                            if !targets.contains(parent) {
                                targets.push(parent.clone());
                            }
                        }
                        current = parent;
                    }
                }
            }
            // Parentage is not fully cached yet; every watched session
            // resolves whether the event is its descendant's.
            if unknown && !matched {
                for (id, session) in &self.sessions {
                    if session.watch.is_some() && id != about && !targets.contains(id) {
                        targets.push(id.clone());
                    }
                }
            }
        }
        for target in targets {
            self.handle(&target, about, kind, data, envelope);
        }
    }

    fn handle(
        &mut self,
        target: &str,
        about: &str,
        kind: &str,
        data: &Map<String, Value>,
        envelope: &Value,
    ) {
        let native = || {
            OpenCodeEvent::Native(Box::new(NativeEvent {
                session_id: about.to_owned(),
                kind: kind.to_owned(),
                id: string(envelope.get("id")).map(str::to_owned),
                at: native_time(envelope.get("created"))
                    .or_else(|| native_time(data.get("timestamp")))
                    .unwrap_or_else(SystemTime::now),
                data: data.clone(),
            }))
        };
        // A direct subagent's content nests under its tool row.
        let nested = self.subagents.contains(about)
            && self.parents.get(about).and_then(Option::as_deref) == Some(target);
        let Some(session) = self.sessions.get_mut(target) else {
            return;
        };
        let Some(watch) = &mut session.watch else {
            return;
        };
        let mut queue = |job: Job| {
            if watch.jobs.send(job).is_ok() {
                watch.activity.queued += 1;
            }
        };
        // The built-in goal plugin publishes its state as an RPC event.
        if kind == "rpc.opencode.goal.changed" {
            if about == target {
                let reported = data.get("goal").and_then(goal);
                session.goal_events += 1;
                if session.goal != reported {
                    session.goal.clone_from(&reported);
                    session.out.emit(OpenCodeEvent::Goal(reported));
                }
            }
            return;
        }
        if about != target {
            let request = is_request(kind);
            if request || execution_event(kind, data).is_some() {
                queue(Job::Child {
                    session: about.to_owned(),
                    kind: kind.to_owned(),
                    data: data.clone(),
                });
            }
            let content = ["session.text.", "session.reasoning.", "session.tool."]
                .iter()
                .any(|family| kind.starts_with(family))
                || kind == "session.inbox.enqueued";
            if nested && content && !request {
                session.out.emit(native());
            }
            return;
        }
        session.out.emit(native());
        if let Some(execution) = execution_event(kind, data) {
            let failure = if execution == Execution::Failed {
                string(data.get("error").and_then(|error| error.get("message")))
                    .or_else(|| string(data.get("message")))
                    .unwrap_or_default()
                    .trim()
            } else {
                ""
            };
            queue(Job::Root(execution, failure.to_owned()));
            return;
        }
        if kind.starts_with("session.tool.") {
            let (Some(message), Some(tool)) = (
                string(data.get("assistantMessageID")).filter(|id| !id.is_empty()),
                string(data.get("id")).filter(|id| !id.is_empty()),
            ) else {
                return;
            };
            // Later tool events carry only the id.
            if let Some(name) = string(data.get("name")) {
                session.tools.insert(tool, name.to_owned());
            }
            let name = session.tools.get(tool).map(String::as_str);
            let metadata = data.get("metadata").unwrap_or(&Value::Null);
            if let Some(child) = subagent_session(name, metadata, target)
                && !self.subagents.contains(child)
            {
                let subagent = Subagent {
                    session_id: child.to_owned(),
                    message_id: message.to_owned(),
                    tool_call_id: tool.to_owned(),
                };
                self.subagents.insert(child, subagent.clone());
                self.parents.insert(child, Some(target.to_owned()));
                session.out.emit(OpenCodeEvent::Subagent(subagent));
            }
            return;
        }
        if is_request(kind) || kind == "session.diff" {
            queue(Job::Request {
                kind: kind.to_owned(),
                data: data.clone(),
            });
            return;
        }
        // The queue or the rows changed in a way only the snapshot carries:
        // the inbox, a removal, or the usage after a compaction.
        if matches!(
            kind,
            "session.compaction.ended"
                | "session.inbox.cancelled"
                | "session.inbox.delivery.changed"
                | "session.inbox.delivered"
                | "message.removed"
                | "message.part.removed"
        ) {
            session.out.emit(OpenCodeEvent::Stale);
            return;
        }
        let known = matches!(
            kind,
            "session.retry.scheduled"
                | "session.compaction.started"
                | "session.compaction.failed"
                | "session.inbox.enqueued"
                | "message.part.updated"
                | "message.part.delta"
        ) || [
            "session.text.",
            "session.reasoning.",
            "session.step.",
            "session.usage.",
            "session.instructions.",
        ]
        .iter()
        .any(|family| kind.starts_with(family));
        if !known
            && (session.unhandled.len() < UNHANDLED_LIMIT || session.unhandled.contains_key(kind))
        {
            *session.unhandled.entry(kind.to_owned()).or_default() += 1;
        }
    }
}
