//! Codex `app-server`: JSON-RPC over a WebSocket on a Unix socket (stdio on
//! Windows, where Codex binds a socket file other tools cannot open).
//!
//! The driver owns the app-server for the life of its host and keeps what
//! today's host and RPC client keep: requests waiting on the user, each
//! thread's turn and status, usage and quota, the goal, MCP startup failures
//! and the agent's model picks. Every app-server notification is passed on
//! as it came, for the transcript projection; the driver only interprets the
//! ones that change that state.

/// Keep launch discovery and live controls in sync with Codex 0.177's
/// bundled Astra catalogue when a cached list still stops at Ultra.
pub fn complete_reasoning_efforts(model: &str, levels: &mut Vec<String>) {
    if model == "gpt-6.3-astra"
        && levels.last().is_some_and(|level| level == "ultra")
        && !levels.iter().any(|level| level == "persistent")
    {
        levels.push("persistent".into());
    }
}

mod answers;
mod controls;
mod projection;
mod reads;
mod rpc;
mod start;
mod threads;
mod turns;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime};

use patterm_protocol::harness_host::{
    CodexRemote, RealtimeAudioChunk, RealtimeStart, RealtimeTransport,
};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::ndjson::Child;
use crate::{
    BoundedSet, Capture, Delivery, Event, FormAction, LimitReading, PermissionReply, lock,
};

pub use crate::{Admission, AdmitGuard};
pub use patterm_protocol::harness_host::CodexRemote as RemoteConfig;
pub use projection::{CodexProjection, PLAN_REQUEST};
pub use start::identity_file;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
// Codex answers "no active turn" to an interrupt sent before turn/started.
const TURN_START_WAIT: Duration = Duration::from_secs(10);
/// A voice call's SDP answer, or its error, must arrive within this.
const REALTIME_ANSWER: Duration = Duration::from_secs(20);
const STOP_GRACE: Duration = Duration::from_secs(2);
const MESSAGE_WINDOW: u32 = 200;
const MAX_FRAME: usize = 64 * 1024 * 1024;
const STDERR_TAIL: usize = 4000;
const MAX_THREADS: usize = 500;

#[derive(Debug, Clone)]
pub struct CodexLaunch {
    pub executable: PathBuf,
    pub cwd: PathBuf,
    /// The complete environment for app-server.
    pub env: Vec<(String, String)>,
    /// A private directory for this host alone: app-server's socket and the
    /// identity file live here until the driver stops. The socket is
    /// `runtime_dir/sock`, so keep the path short: AF_UNIX paths stop at
    /// 107 bytes.
    pub runtime_dir: PathBuf,
    /// `-c` overrides, such as MCP servers. They reach `ps`, so nothing
    /// private goes here, and start refuses inline MCP `env`,
    /// `http_headers` or `bearer_token`, and whole-server tables.
    ///
    /// Nor do an upstream server's credentials belong in `env`: Codex hands
    /// its environment to every shell command it runs. As today, a local
    /// server with its own environment runs through Patterm's `--mcp-exec`
    /// shim, which fetches that environment for it alone, and a remote one
    /// goes through Patterm's proxy and header helper. `env_vars` names
    /// only Patterm's own launch metadata, such as the path to
    /// [`identity_file`].
    pub config: Vec<String>,
    /// The agent's MCP identity, written to [`identity_file`] (0600).
    pub identity: Option<String>,
    /// Resume this thread rather than start one.
    pub resume_id: Option<String>,
    /// Developer instructions. Codex keeps a thread's first ones and ignores
    /// them on resume; see [`CodexDriver::inject`].
    pub context: String,
    pub settings: CodexSettings,
    pub capture: Option<Capture>,
    /// When set, bind Codex exclusively to this remote Sprites `exec-server`.
    pub remote: Option<CodexRemote>,
}

/// The agent's picks, sent with every turn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodexSettings {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub service_tier: Option<String>,
    /// Chosen in Patterm, as opposed to a launch preset's default, which
    /// app-server already has from its config.
    pub service_tier_explicit: bool,
    pub mode: CollaborationMode,
    /// When true, route approval requests to `user` (Patterm) instead of
    /// Codex's native `auto_review`.
    pub auto_approval_managed: bool,
}

/// Plan mode is where Codex asks questions and proposes a plan before
/// editing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CollaborationMode {
    #[default]
    Default,
    Plan,
}

impl CollaborationMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Plan => "plan",
        }
    }
}

/// What a thread is doing. A request waiting on the user outranks work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexStatus {
    Idle,
    Working,
    Permission,
    Question,
    Error,
    Exited,
}

/// A request from app-server waiting on the user.
#[derive(Debug, Clone, PartialEq)]
pub struct CodexRequest {
    pub id: String,
    pub method: String,
    pub kind: RequestKind,
    /// The thread that asked: the agent's, or a subagent's.
    pub thread_id: Option<String>,
    pub params: Map<String, Value>,
    // The JSON-RPC id as app-server sent it, number or string.
    rpc_id: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestKind {
    Approval,
    /// `item/tool/requestUserInput`.
    Question,
    /// An MCP elicitation.
    Form,
}

impl RequestKind {
    // Patterm registers no dynamic tools and supplies no auth tokens or
    // attestation, so other requests are declined at once.
    fn of(method: &str) -> Option<Self> {
        if method.contains("requestApproval")
            || method == "applyPatchApproval"
            || method == "execCommandApproval"
        {
            Some(Self::Approval)
        } else if method == "item/tool/requestUserInput" {
            Some(Self::Question)
        } else if method == "mcpServer/elicitation/request" {
            Some(Self::Form)
        } else {
            None
        }
    }
}

/// A subagent thread the agent started, directly or through another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentThread {
    pub thread_id: String,
    /// The immediate native parent, absent for direct children of this session.
    pub parent_native_id: Option<String>,
    pub status: Option<CodexStatus>,
    pub active_turn: Option<String>,
    /// How its latest turn ended (`completed`, `interrupted`, `failed`).
    pub last_turn: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CodexGoal {
    pub objective: String,
    pub status: GoalStatus,
    pub tokens_used: Option<u64>,
    pub token_budget: Option<u64>,
    pub time_used_seconds: Option<u64>,
    pub updated_at: Option<SystemTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalStatus {
    Active,
    Paused,
    Blocked,
    UsageLimited,
    BudgetLimited,
    Complete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodexSetting {
    /// Clears the effort picked for the previous model.
    Model(String),
    Effort(String),
    ServiceTier(String),
    Mode(CollaborationMode),
    AutoApprovalManaged(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalAction {
    Pause,
    Resume,
    Clear,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CodexUsage {
    /// The latest model response.
    pub context_tokens: Option<u64>,
    pub context_window: Option<u64>,
    /// Totals for the thread.
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub last_model_activity_at: Option<SystemTime>,
    /// Quota windows by limit and window, such as `codex:primary`. Separate
    /// quotas (per model, say) update independently.
    pub limits: BTreeMap<String, CodexLimit>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CodexLimit {
    pub label: String,
    pub reading: LimitReading,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CodexSnapshot {
    pub revision: u64,
    pub thread_id: String,
    pub status: CodexStatus,
    pub status_detail: Option<String>,
    pub active_turn: Option<String>,
    pub pending: Vec<CodexRequest>,
    pub subagents: Vec<SubagentThread>,
    pub settings: CodexSettings,
    pub usage: CodexUsage,
    /// None while unknown, such as before the start-up read.
    pub goal: Option<Option<CodexGoal>>,
    /// MCP servers that failed to start in the agent's thread, with the
    /// error. Codex retries them on later turns.
    pub mcp_failures: Vec<(String, String)>,
    /// Whether this session is bound to a remote Sprites sandbox.
    pub remote: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CodexEvent {
    /// An app-server notification, after the driver applied it.
    Notification {
        method: String,
        params: Value,
    },
    /// The agent's status changed, or its turn ended while running subagents
    /// kept it unchanged: prompts held for the turn's end wait for this.
    Status {
        status: CodexStatus,
        detail: Option<String>,
    },
    /// A turn started while the previous one was still shown as running.
    TurnBoundary,
    Opened(Box<CodexRequest>),
    Closed {
        request_id: String,
    },
    /// Subagent threads started, or one changed status.
    Subagents,
    Usage,
    Goal(Option<CodexGoal>),
    /// Reported once per server; integrated agents never see Codex's own.
    McpFailed {
        server: String,
        error: String,
    },
    Exited {
        message: String,
    },
}

/// A resolved prompt: Patterm has already put references and non-image
/// attachments into the text as paths, as Codex's own TUI does.
#[derive(Default)]
pub struct CodexPrompt {
    pub text: String,
    pub images: Vec<PathBuf>,
    /// Correlation only: Codex does not deduplicate.
    pub client_message_id: Option<String>,
    /// Asked once more just before `turn/start`, after any reads, so a
    /// message edited or withdrawn meanwhile goes as it is now or not at all.
    pub guard: Option<AdmitGuard>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewTarget {
    UncommittedChanges,
    BaseBranch(String),
    Commit(String),
    Custom(String),
}

/// A page of a thread's items, oldest first.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemsPage {
    pub items: Vec<Value>,
    /// Pages further back; None at the start of the thread.
    pub cursor: Option<String>,
    /// app-server could not list a thread that has history.
    pub unavailable: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum CodexError {
    #[error("Codex app-server is not running")]
    NotRunning,
    #[error("Message is empty")]
    Empty,
    /// The request may have reached app-server; check before resending.
    #[error("{0}")]
    Uncertain(String),
    /// Codex takes no input while a compaction or review turn runs.
    #[error("{message}")]
    Busy { kind: String, message: String },
    /// App-server's JSON-RPC error. Its text can quote paths,
    /// configuration or a provider's reply, so only launch errors show it.
    #[error("Codex refused the request. Check the session and try again")]
    Rejected(String),
    /// A native realtime call's own user-facing error.
    #[error("{0}")]
    Voice(String),
    /// The thread was started but never saved, so it has no rollout to
    /// resume. Only a start failure carries this: it can start fresh.
    #[error("Codex has not saved this conversation yet")]
    Unmaterialised,
    /// App-server doesn't know the method or one of its values.
    #[error("This version of Codex can't do that. Update Codex and restart the agent")]
    Unsupported,
    #[error("Codex app-server did not start the turn")]
    NoTurnStarted,
    #[error("Codex request is no longer pending")]
    NotPending,
    /// The guard withdrew the message before it was sent.
    #[error("The message was withdrawn")]
    Withdrawn,
    #[error("This request is no longer waiting for this parent")]
    Revoked,
    #[error("Provide one answer for every question")]
    AnswerCount,
    #[error("There is no turn to undo")]
    NoTurn,
    #[error("Stop the running turn before undoing it")]
    TurnRunning,
    #[error("That subagent does not belong to this session")]
    NotSubagent,
    #[error("That subagent has no running turn")]
    SubagentIdle,
    #[error("A Codex launch setting would put the MCP identity on the command line")]
    IdentityInArgv,
    #[error("A Codex launch setting would put MCP credentials on the command line: {0}")]
    InlineMcpSecret(String),
    #[error("Sandbox policy violation: {0}")]
    SandboxPolicy(String),
    #[error("Remote sandbox environment is disconnected: {0}")]
    SandboxDisconnected(String),
    #[error("Codex app-server could not start: {0}")]
    Start(String),
    #[error("Codex app-server could not start: {0}")]
    Spawn(#[source] std::io::Error),
}

#[derive(Debug, Clone)]
struct RpcFailure {
    message: String,
    code: Option<i64>,
    // A JSON-RPC error is app-server's answer. A timeout or a lost
    // connection may come after the request ran.
    definitive: bool,
}

impl RpcFailure {
    fn uncertain(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: None,
            definitive: false,
        }
    }

    /// Codex's answer to resuming a thread it never wrote a rollout for.
    /// Newer app-servers return a thread ID from `thread/start` before the
    /// first turn saves anything, so a restart must start fresh instead of
    /// retrying that ID for ever. Any other refusal keeps the conversation.
    fn is_unmaterialised(&self, thread_id: &str) -> bool {
        self.definitive
            && self.code == Some(-32600)
            && self.message == format!("no rollout found for thread id {thread_id}")
    }

    fn into_error(self) -> CodexError {
        if !self.definitive {
            CodexError::Uncertain(self.message)
        } else if unsupported(&self.message) {
            CodexError::Unsupported
        } else {
            CodexError::Rejected(self.message)
        }
    }
}

/// Realtime errors carry the upstream JSON error body as a string. Surface
/// its message when there is one, as the TypeScript client did.
fn realtime_error(message: &Value) -> String {
    let Some(text) = message.as_str() else {
        return "The voice session failed".to_owned();
    };
    if let Ok(body) = serde_json::from_str::<Value>(text)
        && let Some(detail) = body["error"]["message"].as_str()
        && !detail.is_empty()
    {
        return detail.to_owned();
    }
    text.to_owned()
}

/// App-server's answer to a method or value it doesn't know, as
/// TypeScript recognised it.
fn unsupported(message: &str) -> bool {
    let message = message.to_lowercase();
    ["not supported", "unknown variant", "method not found"]
        .iter()
        .any(|known| message.contains(known))
}

type Reply = oneshot::Receiver<Result<Value, RpcFailure>>;

pub struct CodexDriver {
    state: Arc<Mutex<State>>,
}

struct State {
    weak: Weak<Mutex<State>>,
    events: mpsc::UnboundedSender<Event<CodexEvent>>,
    revision: u64,
    child: Option<Child>,
    child_exited: Option<oneshot::Receiver<()>>,
    generation: u64,
    // The WebSocket writer; None on stdio.
    socket: Option<mpsc::UnboundedSender<String>>,
    files: Vec<PathBuf>,
    stderr: String,
    exited: bool,
    sandbox_violation: Option<String>,
    exit_waiters: Vec<oneshot::Sender<()>>,
    next_id: u64,
    requests: HashMap<u64, oneshot::Sender<Result<Value, RpcFailure>>>,
    pending: Vec<CodexRequest>,
    thread_id: String,
    settings: CodexSettings,
    // The agent thread's own status, before requests and subagents count.
    own: (CodexStatus, Option<String>),
    emitted: Option<(CodexStatus, Option<String>)>,
    threads: threads::Threads,
    usage: CodexUsage,
    goal: Option<Option<CodexGoal>>,
    mcp_failures: Vec<(String, String)>,
    // MCP start-up statuses that arrived before the thread ID did: Codex
    // starts the servers, and can report them failed, while thread/start
    // is still in flight. Replayed once the thread is known.
    early_mcp: Vec<Value>,
    reported_mcp: BoundedSet,
    models: Option<Value>,
    realtime_wait: Option<RealtimeWait>,
    realtime_stop_wait: Option<oneshot::Sender<()>>,
    remote: Option<BoundRemote>,
}

/// Verified sole remote environment bound to this Codex thread.
/// The bearer token is discarded after `environment/add`.
#[derive(Debug, Clone)]
pub(super) struct BoundRemote {
    pub environment_id: String,
    pub remote_cwd: String,
}

struct RealtimeWait {
    thread_id: String,
    wait_for: RealtimeWaitFor,
    sender: oneshot::Sender<Result<Value, String>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RealtimeWaitFor {
    Sdp,
    Started,
}

/// Clears the one SDP waiter on every exit path, including a dropped start
/// future, so a timeout or cancellation cannot wedge the next call.
struct RealtimeGuard {
    state: Arc<Mutex<State>>,
    thread_id: String,
    armed: bool,
}

impl Drop for RealtimeGuard {
    fn drop(&mut self) {
        if self.armed {
            clear_realtime_wait(&self.state, &self.thread_id);
        }
    }
}

impl CodexDriver {
    pub fn snapshot(&self) -> CodexSnapshot {
        lock(&self.state).snapshot()
    }

    pub fn thread_id(&self) -> String {
        lock(&self.state).thread_id.clone()
    }

    pub fn is_remote(&self) -> bool {
        lock(&self.state).remote.is_some()
    }

    /// Ends app-server, waiting briefly so a quick restart on the same
    /// thread cannot meet the exiting one, but not for a command under way.
    pub async fn stop(&self) {
        let exited = {
            let mut state = lock(&self.state);
            let (sender, receiver) = oneshot::channel();
            state.exit_waiters.push(sender);
            state.terminate();
            receiver
        };
        let _ = tokio::time::timeout(STOP_GRACE, exited).await;
        lock(&self.state).remove_files();
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, RpcFailure> {
        let reply = lock(&self.state).request(method, &params);
        reply
            .await
            .unwrap_or_else(|_| Err(RpcFailure::uncertain("Codex app-server disconnected")))
    }

    async fn thread_call(&self, method: &str, mut params: Value) -> Result<Value, CodexError> {
        params["threadId"] = json!(self.thread_id());
        self.call(method, params)
            .await
            .map_err(RpcFailure::into_error)
    }

    /// Answers a WebRTC offer on this thread. Codex may put the SDP in the
    /// reply or send it as a `thread/realtime/sdp` notification; the first
    /// wins, as in the TypeScript client.
    pub async fn realtime_start(&self, start: RealtimeStart) -> Result<Value, CodexError> {
        let thread_id = self.thread_id();
        let webrtc = matches!(&start.transport, RealtimeTransport::Webrtc { .. });
        let wait_for = if webrtc {
            RealtimeWaitFor::Sdp
        } else {
            RealtimeWaitFor::Started
        };
        let (sender, receiver) = oneshot::channel();
        {
            let mut state = lock(&self.state);
            if state.realtime_wait.is_some() {
                return Err(CodexError::Voice(
                    "A voice call is already starting".to_owned(),
                ));
            }
            state.realtime_wait = Some(RealtimeWait {
                thread_id: thread_id.clone(),
                wait_for,
                sender,
            });
        }
        let mut guard = RealtimeGuard {
            state: Arc::clone(&self.state),
            thread_id: thread_id.clone(),
            armed: true,
        };
        let transport = match start.transport {
            RealtimeTransport::Websocket => json!({ "type": "websocket" }),
            RealtimeTransport::Webrtc { sdp } => json!({ "type": "webrtc", "sdp": sdp }),
        };
        let mut params = json!({
            "threadId": thread_id.clone(),
            "outputModality": "audio",
            "version": "v3",
            "includeStartupContext": false,
            "transport": transport,
        });
        if let Some(voice) = start.voice {
            params["voice"] = json!(voice);
        }
        if let Some(options) = start.options
            && let Ok(Value::Object(options)) = serde_json::to_value(options)
        {
            for (key, value) in options {
                if !value.is_null() {
                    params[key] = value;
                }
            }
        }
        if !start.initial_items.is_empty()
            && let Ok(items) = serde_json::to_value(start.initial_items)
        {
            params["initialItems"] = items;
        }
        let answer = match self.call("thread/realtime/start", params).await {
            Ok(answer) => answer,
            Err(failure) => {
                clear_realtime_wait(&self.state, &thread_id);
                return Err(failure.into_error());
            }
        };
        if wait_for == RealtimeWaitFor::Sdp
            && let Some(sdp) = answer["sdp"].as_str().map(str::to_owned)
        {
            guard.armed = false;
            return Ok(json!({ "sdp": sdp }));
        }
        let answer = match tokio::time::timeout(REALTIME_ANSWER, receiver).await {
            Ok(Ok(Ok(answer))) => Ok(answer),
            Ok(Ok(Err(message))) => Err(CodexError::Voice(message)),
            Ok(Err(_)) | Err(_) => Err(CodexError::Voice(
                "Codex did not confirm the voice call".to_owned(),
            )),
        };
        if answer.is_ok() {
            guard.armed = false;
        }
        answer
    }

    pub async fn realtime_stop(&self) -> Result<(), CodexError> {
        let thread_id = self.thread_id();
        clear_realtime_wait(&self.state, &thread_id);
        let (sender, receiver) = oneshot::channel();
        lock(&self.state).realtime_stop_wait = Some(sender);
        let result = self.thread_call("thread/realtime/stop", json!({})).await;
        if result.is_err() {
            lock(&self.state).realtime_stop_wait = None;
            return result.map(drop);
        }
        // The stop request is only a submission. Wait for the native close so
        // a replacement cannot start while the old call is still finishing.
        let _ = tokio::time::timeout(REALTIME_ANSWER, receiver).await;
        lock(&self.state).realtime_stop_wait = None;
        Ok(())
    }

    pub async fn realtime_append_text(&self, text: &str) -> Result<(), CodexError> {
        self.thread_call(
            "thread/realtime/appendText",
            json!({ "text": text, "role": "user" }),
        )
        .await
        .map(drop)
    }

    pub async fn realtime_append_audio(&self, chunk: RealtimeAudioChunk) -> Result<(), CodexError> {
        self.thread_call("thread/realtime/appendAudio", json!({ "audio": chunk }))
            .await
            .map(drop)
    }
}

fn clear_realtime_wait(state: &Arc<Mutex<State>>, thread_id: &str) {
    let mut state = lock(state);
    if state
        .realtime_wait
        .as_ref()
        .is_some_and(|wait| wait.thread_id == thread_id)
    {
        state.realtime_wait = None;
    }
}

impl Drop for CodexDriver {
    fn drop(&mut self) {
        let mut state = lock(&self.state);
        state.terminate();
        state.remove_files();
    }
}

impl State {
    fn emit(&mut self, event: CodexEvent) {
        self.revision += 1;
        let _ = self.events.send(Event {
            revision: self.revision,
            event,
        });
    }

    fn snapshot(&self) -> CodexSnapshot {
        let (status, status_detail) = self.effective_status();
        CodexSnapshot {
            revision: self.revision,
            thread_id: self.thread_id.clone(),
            status,
            status_detail,
            active_turn: self.threads.active_turn(&self.thread_id).map(str::to_owned),
            pending: self.pending.clone(),
            subagents: self.threads.subagents(&self.thread_id),
            settings: self.settings.clone(),
            usage: self.usage.clone(),
            goal: self.goal.clone(),
            mcp_failures: self.mcp_failures.clone(),
            remote: self.remote.is_some(),
        }
    }

    fn terminate(&mut self) {
        if let Some(child) = &self.child {
            child.terminate();
        }
    }

    fn remove_files(&mut self) {
        for file in self.files.drain(..) {
            let _ = std::fs::remove_file(file);
        }
    }
}

#[cfg(test)]
mod tests;
