//! Drives OpenCode's shared background service, as `OpenCodeServerService.ts`
//! does.
//!
//! OpenCode runs one daemon for every session on the machine, so this is a
//! client for that daemon, not a child process per agent. Patterm installs a
//! runtime-only MCP bridge per directory and a durable instructions entry per
//! session. It never edits OpenCode's own config and never stops the daemon:
//! other clients' sessions run on it too.
//!
//! Everything with a body goes to the daemon over HTTP. The `opencode` CLI
//! takes a body only as an argument, where the process list shows it, so it
//! stands in for bodiless requests alone.
//!
//! Transcript rows stay native: snapshots and events hand over OpenCode's own
//! message rows and event payloads for the projection layer to shape.

mod activity;
mod controls;
mod launch;
mod mcp;
mod projection;
mod prompt;
mod requests;
mod snapshot;
mod stream;
mod tasks;
mod token;
mod transport;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime};

use hyper::Method;
use serde_json::{Map, Value};
use tokio::sync::mpsc;
use uuid::Uuid;

pub use controls::{
    Choice, GoalAction, ModelChoice, NativeSettings, OpenCodeControls, OpenCodeSetting,
    SlashCommand,
};
pub use launch::OpenCodeLaunch;
pub use mcp::{McpInstall, McpSource, bridge_name};
pub use projection::OpenCodeProjection;
pub use prompt::{
    Admission, AdmitGuard, MemoryUpdate, Prompt, PromptFile, PromptOutcome, QueueAction,
    TrackedPrompt, TrackedState,
};
pub use requests::PendingRequest;
pub use snapshot::{
    OlderRows, OpenCodeSnapshot, OpenCodeUsage, QueueDelivery, Queued, SubagentRows,
};
pub use tasks::{OpenCodeTask, TaskOutput, TaskStatus};
pub use token::BridgeToken;

use crate::{Event, lock};
use activity::{Activity, Job};
use stream::Stream;
use transport::{Cli, Daemon};

// The daemon writes a heartbeat every 15 s, so a stream silent for three of
// them is a dead connection, for example a half-open one after sleep.
const STREAM_IDLE: Duration = Duration::from_secs(45);
// An execution's end is shown only once nothing follows it at once: a
// successor execution, or a parent woken by its finished background subagent.
const SETTLE: Duration = Duration::from_millis(150);
// Shared with the client, which shows it beside the agent.
const MCP_UNAVAILABLE: &str = "OpenCode dropped Patterm's MCP tools for this directory and they could not be restored; restart the agent";
// The daemon is shared and long-lived, so per-session lookups are capped: the
// oldest entry goes first, and a later miss is looked up again.
const LOOKUP_LIMIT: usize = 5_000;

/// How to reach the daemon and what to install in it.
pub struct DaemonConfig {
    /// `$XDG_STATE_HOME`. OpenCode registers its service under it on every
    /// platform, at `opencode/service.json`.
    pub state_home: PathBuf,
    /// Where CLI runs that belong to no session start, the user's home.
    pub home: PathBuf,
    /// The complete environment for `opencode` CLI runs.
    pub env: Vec<(String, String)>,
    pub token: BridgeToken,
    /// Read at each launch and restore, so Patterm never keeps the servers'
    /// credentials between them.
    pub mcp: McpSource,
    /// How long the event stream may stay silent before it is reopened.
    pub stream_idle: Duration,
    /// How long an execution's end is held back in case work resumes.
    pub settle: Duration,
    /// What Patterm has installed in the daemon, which outlives each client.
    pub installed_mcp: InstalledMcp,
}

/// Digests of the server configs installed per directory and name, never the
/// configs: they can hold the servers' credentials. One that could not be
/// applied is blank.
pub type InstalledMcp = Arc<Mutex<HashMap<(PathBuf, String), String>>>;

impl DaemonConfig {
    pub fn new(
        state_home: PathBuf,
        home: PathBuf,
        env: Vec<(String, String)>,
        token: BridgeToken,
        mcp: McpSource,
    ) -> Self {
        Self {
            state_home,
            home,
            env,
            token,
            mcp,
            stream_idle: STREAM_IDLE,
            settle: SETTLE,
            installed_mcp: InstalledMcp::default(),
        }
    }
}

/// One Patterm agent's native session, as launched.
#[derive(Debug, Clone)]
pub struct SessionSpec {
    pub executable: PathBuf,
    /// The launch directory. `session_move` can serve the session elsewhere.
    pub cwd: PathBuf,
    /// OpenCode's session id, `ses…`.
    pub session_id: String,
    /// The launch model and reasoning variant, shown until the native session
    /// reports its own.
    pub model: Option<String>,
    pub reasoning: Option<String>,
    /// Accepted prompts the transcript had not shown when last saved.
    pub tracked: Vec<TrackedPrompt>,
}

/// What Patterm shows the agent doing. A request waiting on the user wins,
/// then this session's own work or a background subagent, then a failure
/// until the next execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenCodeStatus {
    Idle,
    Working,
    Permission,
    /// A form with no permission beside it.
    Question,
    Failed(Option<String>),
}

/// One event from the daemon's stream, as sent.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeEvent {
    /// The session the event is about: the subscriber's own, or a subagent
    /// started by one of its tools.
    pub session_id: String,
    /// OpenCode's event type, such as `session.text.delta`.
    pub kind: String,
    pub id: Option<String>,
    /// The envelope's time; the host clock stands in when it has none.
    pub at: SystemTime,
    pub data: Map<String, Value>,
}

/// A subagent session and the tool call that started it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subagent {
    pub session_id: String,
    pub message_id: String,
    pub tool_call_id: String,
}

/// OpenCode's goal plugin counts review rounds up to a limit and keeps the
/// reviewer's latest verdict as the reason.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenCodeGoal {
    pub objective: String,
    pub status: GoalStatus,
    pub reason: Option<String>,
    pub rounds: Option<u64>,
    pub max_rounds: Option<u64>,
    pub updated_at: Option<SystemTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalStatus {
    Active,
    Paused,
    Complete,
}

#[derive(Debug, Clone)]
pub enum OpenCodeEvent {
    /// A stream event that names this session, or content from a subagent
    /// one of its tools started, in order and before anything derived from
    /// it.
    Native(Box<NativeEvent>),
    Status(OpenCodeStatus),
    /// One execution ended and the next began with no idle in between.
    TurnBoundary,
    /// One of this session's tools started a subagent session. Native events
    /// about that session follow.
    Subagent(Subagent),
    Goal(Option<OpenCodeGoal>),
    /// Something only a snapshot carries changed, or events were missed:
    /// read the snapshot again.
    Stale,
    /// The tracked prompts changed; save [`OpenCodeSession::tracked`].
    Tracked,
    /// The shared stream dropped and is reopening.
    Reconnecting,
    /// Reopening was given up. The next `subscribe` tries again.
    Disconnected,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum OpenCodeError {
    /// A request the daemon or the CLI failed. `definitive` means it cannot
    /// have run; otherwise it may have.
    #[error("{message}")]
    Command {
        message: String,
        status: Option<u16>,
        definitive: bool,
    },
    /// The prompt may or may not have been admitted.
    #[error("{0}")]
    UncertainDelivery(String),
    /// The client matches this wording to offer a restart, so it stays as it
    /// is. `running` is unknown when the daemon did not list its turns.
    #[error("OpenCode server version mismatch: CLI {}, server {}, {}.", .cli.as_deref().unwrap_or("unknown"), .server.as_deref().unwrap_or("unknown"), running_turns(*.running))]
    VersionMismatch {
        cli: Option<String>,
        server: Option<String>,
        running: Option<usize>,
    },
    /// Patterm refused before asking OpenCode, or OpenCode's answer made no
    /// sense.
    #[error("{0}")]
    Refused(String),
    #[error("OpenCode bridge token could not be read")]
    Token(#[source] Arc<std::io::Error>),
}

fn running_turns(running: Option<usize>) -> String {
    match running {
        None => "and OpenCode did not say which turns are running".into(),
        Some(1) => "with 1 OpenCode turn running".into(),
        Some(count) => format!("with {count} OpenCode turns running"),
    }
}

impl OpenCodeError {
    fn refused(message: impl Into<String>) -> Self {
        Self::Refused(message.into())
    }

    fn definitive(message: impl Into<String>) -> Self {
        Self::Command {
            message: message.into(),
            status: None,
            definitive: true,
        }
    }

    fn uncertain(message: impl Into<String>) -> Self {
        Self::Command {
            message: message.into(),
            status: None,
            definitive: false,
        }
    }

    fn status(&self) -> Option<u16> {
        match self {
            Self::Command { status, .. } => *status,
            _ => None,
        }
    }

    // A 4xx answer is OpenCode refusing the request.
    fn rejected(&self) -> bool {
        self.status()
            .is_some_and(|status| (400..500).contains(&status))
    }
}

/// The client for one machine's OpenCode daemon, shared by every session.
pub struct OpenCodeDaemon {
    shared: Arc<Shared>,
}

/// One attached session. Dropping it leaves the event stream and forgets
/// what Patterm held for the session; the native session is untouched.
pub struct OpenCodeSession {
    shared: Arc<Shared>,
    id: String,
    cli: Cli,
    attachment: u64,
}

struct Shared {
    config: DaemonConfig,
    this: Weak<Shared>,
    // Names this run in controls revisions, so clients drop controls cached
    // from before a restart.
    run: Uuid,
    // Counts discoveries and stream reconnects: either may be a new daemon.
    epoch: AtomicU64,
    state: Mutex<State>,
    // Verified daemon discovery, shared by every request until a connection
    // or credential failure shows the registration is stale.
    discovery: tokio::sync::Mutex<Option<Daemon>>,
    // Server replacements run one at a time, so a launch never restarts a
    // server another launch has just replaced.
    replacing: tokio::sync::Mutex<()>,
    // Model context windows by `provider/id`, read once.
    windows: tokio::sync::Mutex<Option<Arc<HashMap<String, u64>>>>,
}

struct State {
    sessions: HashMap<String, Session>,
    // Subagents run in child sessions. Parentage never changes, so lookups
    // are cached; None is a root.
    parents: Bounded<Option<String>>,
    // Native session that owns each surfaced request, for routing the reply.
    request_owners: Bounded<String>,
    // Subagent session -> the tool call that started it.
    subagents: Bounded<Subagent>,
    // Background shell -> the session that started it. Only `shell.created`
    // names the session; `shell.exited` and `shell.deleted` carry just the id.
    shell_owners: Bounded<String>,
    // Shells that ended before their owner was known, such as one started
    // before Patterm was watching that ends during the first snapshot's reads.
    unowned_shell_ends: Bounded<()>,
    warming_mcp: HashMap<PathBuf, mcp::Warmup>,
    // One installation at a time per directory, for launches and restores.
    directories: HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>,
    cli_versions: HashMap<PathBuf, (launch::Stamp, Option<String>)>,
    stream: Stream,
    // Numbers attachments and their subscriptions, so nothing left over
    // from a replaced attachment matches its replacement.
    generations: u64,
}

struct Session {
    attachment: u64,
    spec: SessionSpec,
    out: Outbox,
    // The user's picks this run. The native session is authoritative: a
    // restart forgets these, and another client can change them.
    agent: Option<String>,
    model: Option<String>,
    variant: Option<String>,
    // Memory changes since the baseline instruction entry.
    memory_changes: String,
    // Inbox prompts Patterm is cancelling.
    cancelling: HashSet<String>,
    // Tool call id -> name: later tool events carry only the id.
    tools: Bounded<String>,
    // Event types the driver does not know, counted so protocol drift shows.
    unhandled: BTreeMap<String, u64>,
    // The goal last reported, and how many change events said so: a slow
    // read can tell one overtook it.
    goal: Option<OpenCodeGoal>,
    goal_events: u64,
    // Stream-derived state lives as long as the subscription.
    watch: Option<Watch>,
}

struct Outbox {
    events: mpsc::UnboundedSender<Event<OpenCodeEvent>>,
    // Snapshots capture this before their native reads, so an event that
    // lands during a read keeps a newer revision.
    revision: u64,
}

struct Watch {
    generation: u64,
    activity: Activity,
    // Activity events apply in arrival order behind subagent events still
    // waiting on a parent lookup.
    jobs: mpsc::UnboundedSender<Job>,
}

impl Outbox {
    fn emit(&mut self, event: OpenCodeEvent) {
        self.revision += 1;
        let _ = self.events.send(Event {
            revision: self.revision,
            event,
        });
    }
}

impl OpenCodeDaemon {
    pub fn new(config: DaemonConfig) -> Self {
        let shared = Arc::new_cyclic(|this: &Weak<Shared>| Shared {
            config,
            this: this.clone(),
            run: Uuid::new_v4(),
            epoch: AtomicU64::new(0),
            state: Mutex::new(State {
                sessions: HashMap::new(),
                parents: Bounded::default(),
                request_owners: Bounded::default(),
                subagents: Bounded::default(),
                shell_owners: Bounded::default(),
                unowned_shell_ends: Bounded::default(),
                warming_mcp: HashMap::new(),
                directories: HashMap::new(),
                cli_versions: HashMap::new(),
                stream: Stream::default(),
                generations: 0,
            }),
            discovery: tokio::sync::Mutex::new(None),
            replacing: tokio::sync::Mutex::new(()),
            windows: tokio::sync::Mutex::new(None),
        });
        Self { shared }
    }

    /// Attaches a launched session. Its events arrive on the returned channel
    /// once [`OpenCodeSession::subscribe`] has joined the daemon's stream;
    /// its only reader must keep draining it. One handle per native session:
    /// a second replaces what the first held and leaves the first inactive.
    pub fn session(
        &self,
        spec: SessionSpec,
    ) -> (
        OpenCodeSession,
        mpsc::UnboundedReceiver<Event<OpenCodeEvent>>,
    ) {
        let (events, receiver) = mpsc::unbounded_channel();
        let mut state = lock(&self.shared.state);
        state.generations += 1;
        let session = OpenCodeSession {
            shared: self.shared.clone(),
            id: spec.session_id.clone(),
            cli: Cli {
                executable: spec.executable.clone(),
                cwd: spec.cwd.clone(),
            },
            attachment: state.generations,
        };
        state.sessions.insert(
            spec.session_id.clone(),
            Session {
                attachment: session.attachment,
                spec,
                out: Outbox {
                    events,
                    revision: 0,
                },
                agent: None,
                model: None,
                variant: None,
                memory_changes: String::new(),
                cancelling: HashSet::new(),
                tools: Bounded::default(),
                unhandled: BTreeMap::new(),
                goal: None,
                goal_events: 0,
                watch: None,
            },
        );
        drop(state);
        (session, receiver)
    }
}

impl OpenCodeSession {
    pub fn session_id(&self) -> &str {
        &self.id
    }

    // What Patterm holds for this handle, until it is dropped or a later
    // attachment of the same native session replaces it.
    fn held<'a>(&self, state: &'a mut State) -> Result<&'a mut Session, OpenCodeError> {
        state
            .sessions
            .get_mut(&self.id)
            .filter(|session| session.attachment == self.attachment)
            .ok_or_else(|| OpenCodeError::refused("OpenCode Integrated session is not active"))
    }

    fn state<T>(&self, read: impl FnOnce(&mut Session) -> T) -> Result<T, OpenCodeError> {
        self.held(&mut lock(&self.shared.state)).map(read)
    }

    fn route(&self, rest: &str) -> String {
        format!("/api/session/{}{rest}", transport::component(&self.id))
    }

    async fn get(&self, rest: &str) -> Result<Value, OpenCodeError> {
        self.native_get(&self.route(rest)).await
    }

    // Every native call goes through these. A handle a later attachment of
    // the same session replaced makes none: the replacement owns the
    // session now, and an interrupt or reply from the old one would act on
    // its turn.
    async fn native_api(
        &self,
        method: Method,
        route: &str,
        body: Option<Value>,
    ) -> Result<Value, OpenCodeError> {
        self.state(|_| ())?;
        self.shared.api(&self.cli, method, route, body).await
    }

    async fn native_get(&self, route: &str) -> Result<Value, OpenCodeError> {
        self.native_api(Method::GET, route, None).await
    }

    async fn native_send(
        &self,
        method: Method,
        route: &str,
        body: &mut (dyn FnMut() -> Result<Option<Value>, OpenCodeError> + Send),
    ) -> Result<Value, OpenCodeError> {
        self.state(|_| ())?;
        self.shared.send(&self.cli, method, route, body).await
    }
}

impl Drop for OpenCodeSession {
    fn drop(&mut self) {
        let mut state = lock(&self.shared.state);
        if self.held(&mut state).is_ok() {
            state.unwatch(&self.id);
            state.sessions.remove(&self.id);
        }
    }
}

/// Insertion-ordered map that forgets its oldest entries past a cap.
/// Setting a key again makes it the newest.
struct Bounded<V> {
    order: VecDeque<String>,
    items: HashMap<String, V>,
}

impl<V> Default for Bounded<V> {
    fn default() -> Self {
        Self {
            order: VecDeque::new(),
            items: HashMap::new(),
        }
    }
}

impl<V> Bounded<V> {
    fn insert(&mut self, key: &str, value: V) {
        if self.items.insert(key.to_owned(), value).is_some() {
            self.order.retain(|item| item != key);
        }
        self.order.push_back(key.to_owned());
        while self.order.len() > LOOKUP_LIMIT {
            if let Some(oldest) = self.order.pop_front() {
                self.items.remove(&oldest);
            }
        }
    }

    fn get(&self, key: &str) -> Option<&V> {
        self.items.get(key)
    }

    fn contains(&self, key: &str) -> bool {
        self.items.contains_key(key)
    }

    fn remove(&mut self, key: &str) -> Option<V> {
        let removed = self.items.remove(key)?;
        self.order.retain(|item| item != key);
        Some(removed)
    }

    fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        self.items.iter()
    }
}

/// A string field that is present and not empty.
fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// The rows of a `{ data: [...] }` listing, or of a bare array.
fn rows(value: &Value) -> &[Value] {
    value
        .as_array()
        .or_else(|| value.get("data").and_then(Value::as_array))
        .map_or(&[], Vec::as_slice)
}

// OpenCode times are epoch milliseconds. They stay whole: through seconds
// as a float, 1767225601123 ms came back as …122. A fraction is dropped, as
// JavaScript's `Date` drops it.
fn native_time(value: Option<&Value>) -> Option<SystemTime> {
    let value = value?;
    let millis = match value.as_u64() {
        Some(millis) => millis,
        None => {
            // Past any date JavaScript can hold, a time is not one.
            let millis = value
                .as_f64()
                .filter(|millis| millis.is_finite() && (1.0..8.64e15).contains(millis))?;
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "checked to be a positive time above"
            )]
            let whole = millis.trunc() as u64;
            whole
        }
    };
    (millis > 0).then(|| SystemTime::UNIX_EPOCH + Duration::from_millis(millis))
}

// The subagent tool (alias task) reports the session it started in its
// metadata. Shell tools also carry a sessionID, their own, so only subagent
// tools naming another session count.
fn subagent_session<'a>(name: Option<&str>, metadata: &'a Value, own: &str) -> Option<&'a str> {
    let name = name?;
    if !name.eq_ignore_ascii_case("subagent") && !name.eq_ignore_ascii_case("task") {
        return None;
    }
    text(metadata, "sessionID").filter(|child| *child != own)
}

fn goal(value: &Value) -> Option<OpenCodeGoal> {
    Some(OpenCodeGoal {
        objective: text(value, "objective")?.to_owned(),
        status: match value.get("status").and_then(Value::as_str) {
            Some("paused") => GoalStatus::Paused,
            Some("complete") => GoalStatus::Complete,
            _ => GoalStatus::Active,
        },
        reason: text(value, "reason").map(str::to_owned),
        rounds: value.get("rounds").and_then(Value::as_u64),
        max_rounds: value.get("maxRounds").and_then(Value::as_u64),
        updated_at: native_time(value.get("updatedAt")),
    })
}
