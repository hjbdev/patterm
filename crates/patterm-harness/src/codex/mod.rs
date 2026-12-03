//! Codex `app-server`: JSON-RPC over a WebSocket on a Unix socket (stdio on
//! Windows, where Codex binds a socket file other tools cannot open).
//!
//! The driver owns the app-server for the life of its host and keeps what
//! today's host and RPC client keep: requests waiting on the user, each
//! thread's turn and status, usage and quota, the goal, MCP startup failures
//! and the agent's model picks. Every app-server notification is passed on
//! as it came, for the transcript projection; the driver only interprets the
//! ones that change that state.

mod rpc;
mod start;
mod threads;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime};

use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::ndjson::Child;
use crate::{
    BoundedSet, Capture, Delivery, Event, FormAction, LimitReading, PermissionReply, lock,
};

pub use start::identity_file;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
// Codex answers "no active turn" to an interrupt sent before turn/started.
const TURN_START_WAIT: Duration = Duration::from_secs(10);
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
    /// identity file live here until the driver stops.
    pub runtime_dir: PathBuf,
    /// `-c` overrides, such as MCP servers. They reach `ps`, so they name
    /// the identity by [`identity_file`], never by value.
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
    /// The thread compacted since memory last reached it in full, so the
    /// next memory update must be the whole memory.
    pub memory_stale: bool,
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
    MemoryStale,
    Exited {
        message: String,
    },
}

/// A resolved prompt: Patterm has already put references and non-image
/// attachments into the text as paths, as Codex's own TUI does.
#[derive(Debug, Clone, Default)]
pub struct CodexPrompt {
    pub text: String,
    pub images: Vec<PathBuf>,
    /// Correlation only: Codex does not deduplicate.
    pub client_message_id: Option<String>,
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
    #[error("{0}")]
    Rejected(String),
    #[error("Codex request is no longer pending")]
    NotPending,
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
    #[error("Codex app-server could not start: {0}")]
    Start(String),
    #[error("Codex app-server could not start: {0}")]
    Spawn(#[source] std::io::Error),
}

#[derive(Debug, Clone)]
struct RpcFailure {
    message: String,
    // A JSON-RPC error is app-server's answer. A timeout or a lost
    // connection may come after the request ran.
    definitive: bool,
}

impl RpcFailure {
    fn uncertain(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            definitive: false,
        }
    }

    fn into_error(self) -> CodexError {
        if self.definitive {
            CodexError::Rejected(self.message)
        } else {
            CodexError::Uncertain(self.message)
        }
    }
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
    // The WebSocket writer; None on stdio.
    socket: Option<mpsc::UnboundedSender<String>>,
    files: Vec<PathBuf>,
    stderr: String,
    exited: bool,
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
    reported_mcp: BoundedSet,
    memory_stale: bool,
    models: Option<Value>,
}

impl CodexDriver {
    pub fn snapshot(&self) -> CodexSnapshot {
        lock(&self.state).snapshot()
    }

    pub fn thread_id(&self) -> String {
        lock(&self.state).thread_id.clone()
    }

    /// Starts a turn, or steers the running one. Returns the turn's id.
    pub async fn prompt(&self, prompt: CodexPrompt) -> Result<String, CodexError> {
        let mut input = Vec::new();
        if !prompt.text.is_empty() {
            input.push(json!({ "type": "text", "text": prompt.text, "text_elements": [] }));
        }
        input.extend(
            prompt
                .images
                .iter()
                .map(|path| json!({ "type": "localImage", "path": path })),
        );
        if input.is_empty() {
            return Err(CodexError::Empty);
        }
        let settings = lock(&self.state).settings.clone();
        // A collaboration mode must name a model; its settings take
        // precedence over the turn's. Null instructions keep Codex's own.
        let mode_model = match &settings.model {
            Some(model) => Some(model.clone()),
            None => self.default_model().await,
        };
        let mut params = json!({ "threadId": self.thread_id(), "input": input });
        if let Some(model) = &settings.model {
            params["model"] = json!(model);
        }
        if let Some(effort) = &settings.effort {
            params["effort"] = json!(effort);
        }
        if settings.service_tier_explicit
            && let Some(tier) = &settings.service_tier
        {
            params["serviceTier"] = json!(tier);
        }
        if let Some(model) = mode_model {
            params["collaborationMode"] = json!({
                "mode": settings.mode.as_str(),
                "settings": {
                    "model": model,
                    "reasoning_effort": settings.effort,
                    "developer_instructions": null,
                },
            });
        }
        if let Some(id) = &prompt.client_message_id {
            params["clientUserMessageId"] = json!(id);
        }
        let reply = self.call("turn/start", params).await.map_err(|failure| {
            if failure.definitive
                && let Some(kind) = not_steerable(&failure.message)
            {
                return CodexError::Busy {
                    kind,
                    message: failure.message,
                };
            }
            failure.into_error()
        })?;
        let Some(turn) = reply["turn"]["id"].as_str() else {
            return Err(CodexError::Rejected(
                "Codex app-server did not start the turn".into(),
            ));
        };
        lock(&self.state).turn_accepted(turn);
        Ok(turn.to_owned())
    }

    /// Whether app-server admitted a prompt whose `turn/start` reply was
    /// lost. The window read can prove admission, never its absence.
    pub async fn delivery(&self, client_message_id: &str) -> Result<Delivery, CodexError> {
        let page = self.items(&self.thread_id(), MESSAGE_WINDOW, None).await?;
        let admitted = page.items.iter().any(|entry| {
            entry["item"]["type"] == "userMessage" && entry["item"]["clientId"] == client_message_id
        });
        Ok(if admitted {
            Delivery::Accepted
        } else {
            Delivery::Unknown
        })
    }

    pub async fn interrupt(&self) -> Result<(), CodexError> {
        let thread = self.thread_id();
        let Some(turn) = self.started_turn(&thread).await else {
            return Ok(());
        };
        self.call(
            "turn/interrupt",
            json!({ "threadId": thread, "turnId": turn }),
        )
        .await
        .map(drop)
        .map_err(RpcFailure::into_error)
    }

    /// Stops a subagent thread the agent started by interrupting its turn.
    pub async fn interrupt_subagent(&self, thread_id: &str) -> Result<(), CodexError> {
        if !lock(&self.state).threads.is_descendant(thread_id) {
            return Err(CodexError::NotSubagent);
        }
        let Some(turn) = self.started_turn(thread_id).await else {
            return Err(CodexError::SubagentIdle);
        };
        self.call(
            "turn/interrupt",
            json!({ "threadId": thread_id, "turnId": turn }),
        )
        .await
        .map(drop)
        .map_err(RpcFailure::into_error)
    }

    pub fn answer_permission(
        &self,
        request_id: &str,
        reply: &PermissionReply,
    ) -> Result<(), CodexError> {
        let mut state = lock(&self.state);
        let request = state.take_pending(request_id, RequestKind::Approval)?;
        let result = match request.method.as_str() {
            "item/permissions/requestApproval" => json!({
                "permissions": match reply {
                    PermissionReply::Reject(_) => json!({}),
                    _ => request.params.get("permissions").cloned().unwrap_or_else(|| json!({})),
                },
                "scope": if *reply == PermissionReply::Always { "session" } else { "turn" },
            }),
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                json!({ "decision": match reply {
                    PermissionReply::Once => "accept",
                    PermissionReply::Always => "acceptForSession",
                    PermissionReply::Reject(_) => "decline",
                } })
            }
            // The older review-decision shape.
            _ => match reply {
                PermissionReply::Once => json!("approved"),
                PermissionReply::Always => json!("approved_for_session"),
                PermissionReply::Reject(_) => {
                    json!({ "denied": { "rejection": "Rejected by user" } })
                }
            },
        };
        state.respond(&request, result);
        Ok(())
    }

    /// One list of chosen labels or typed text per question, in order.
    pub fn answer_question(
        &self,
        request_id: &str,
        answers: Vec<Vec<String>>,
    ) -> Result<(), CodexError> {
        let mut state = lock(&self.state);
        let questions = state
            .find_pending(request_id, RequestKind::Question)?
            .params
            .get("questions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if answers.len() != questions.len() {
            return Err(CodexError::AnswerCount);
        }
        let request = state.take_pending(request_id, RequestKind::Question)?;
        let answers: Map<String, Value> = questions
            .iter()
            .zip(answers)
            .filter_map(|(question, answers)| {
                let id = question["id"].as_str()?;
                Some((id.to_owned(), json!({ "answers": answers })))
            })
            .collect();
        state.respond(&request, json!({ "answers": answers }));
        Ok(())
    }

    /// `content` is the form's answer, already shaped to its schema.
    pub fn answer_form(
        &self,
        request_id: &str,
        action: FormAction,
        content: Option<Value>,
    ) -> Result<(), CodexError> {
        let mut state = lock(&self.state);
        let request = state.take_pending(request_id, RequestKind::Form)?;
        let content = if action == FormAction::Accept {
            content
        } else {
            None
        };
        state.respond(
            &request,
            json!({ "action": action.as_str(), "content": content, "_meta": null }),
        );
        Ok(())
    }

    /// Takes effect from the next turn.
    pub fn configure(&self, setting: CodexSetting) {
        let settings = &mut lock(&self.state).settings;
        match setting {
            CodexSetting::Model(model) => {
                settings.model = Some(model);
                settings.effort = None;
            }
            CodexSetting::Effort(effort) => settings.effort = Some(effort),
            CodexSetting::ServiceTier(tier) => {
                settings.service_tier = Some(tier);
                settings.service_tier_explicit = true;
            }
            CodexSetting::Mode(mode) => settings.mode = mode,
        }
    }

    /// A hidden developer message Codex keeps in the thread, for memory and
    /// changed instructions. `full_memory` marks text carrying the whole
    /// memory, which settles a compaction.
    pub async fn inject(&self, text: &str, full_memory: bool) -> Result<(), CodexError> {
        let was_stale = {
            let mut state = lock(&self.state);
            let stale = state.memory_stale;
            if full_memory {
                state.memory_stale = false;
            }
            stale
        };
        let params = json!({
            "threadId": self.thread_id(),
            "items": [{ "type": "message", "role": "developer", "content": [{ "type": "input_text", "text": text }] }],
        });
        let result = self.call("thread/inject_items", params).await;
        if result.is_err() && full_memory && was_stale {
            lock(&self.state).memory_stale = true;
        }
        result.map(drop).map_err(RpcFailure::into_error)
    }

    pub async fn set_goal(&self, objective: &str) -> Result<Value, CodexError> {
        self.thread_call(
            "thread/goal/set",
            json!({ "objective": objective, "status": "active", "origin": "user" }),
        )
        .await
    }

    pub async fn goal_action(&self, action: GoalAction) -> Result<Value, CodexError> {
        match action {
            GoalAction::Clear => {
                self.thread_call("thread/goal/clear", json!({ "origin": "user" }))
                    .await
            }
            GoalAction::Pause | GoalAction::Resume => {
                let status = if action == GoalAction::Pause {
                    "paused"
                } else {
                    "active"
                };
                self.thread_call(
                    "thread/goal/set",
                    json!({ "status": status, "origin": "user" }),
                )
                .await
            }
        }
    }

    pub async fn compact(&self) -> Result<Value, CodexError> {
        self.thread_call("thread/compact/start", json!({})).await
    }

    pub async fn review(&self, target: ReviewTarget) -> Result<Value, CodexError> {
        let target = match target {
            ReviewTarget::UncommittedChanges => json!({ "type": "uncommittedChanges" }),
            ReviewTarget::BaseBranch(branch) => json!({ "type": "baseBranch", "branch": branch }),
            ReviewTarget::Commit(sha) => json!({ "type": "commit", "sha": sha, "title": null }),
            ReviewTarget::Custom(instructions) => {
                json!({ "type": "custom", "instructions": instructions })
            }
        };
        self.thread_call(
            "review/start",
            json!({ "target": target, "delivery": "inline" }),
        )
        .await
    }

    pub async fn rename(&self, name: &str) -> Result<Value, CodexError> {
        self.thread_call("thread/name/set", json!({ "name": name }))
            .await
    }

    /// Runs a command outside the sandbox.
    pub async fn shell(&self, command: &str) -> Result<Value, CodexError> {
        self.thread_call("thread/shellCommand", json!({ "command": command }))
            .await
    }

    /// Removes the latest turn from the history; files are not reverted.
    pub async fn undo(&self) -> Result<Value, CodexError> {
        let turn = self.latest_turn().await?;
        let Some(id) = turn["id"].as_str() else {
            return Err(CodexError::NoTurn);
        };
        if turn["status"] == "inProgress" {
            return Err(CodexError::TurnRunning);
        }
        self.thread_call("thread/revert", json!({ "beforeTurnId": id }))
            .await
    }

    /// The thread's name, set natively from any client. Codex generates none.
    pub async fn title(&self) -> Result<Option<String>, CodexError> {
        let thread = self.read_thread(&self.thread_id()).await?;
        Ok(thread["name"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned))
    }

    /// When the agent last worked: now while a turn runs, else when its
    /// latest turn started.
    pub async fn last_activity(&self) -> Result<Option<SystemTime>, CodexError> {
        let turn = self.latest_turn().await?;
        if turn["status"] == "inProgress" {
            return Ok(Some(SystemTime::now()));
        }
        Ok(turn["startedAt"]
            .as_u64()
            .map(|seconds| SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)))
    }

    /// `model/list`, read once: the catalogue is fixed for one app-server.
    pub async fn models(&self) -> Result<Value, CodexError> {
        if let Some(models) = lock(&self.state).models.clone() {
            return Ok(models);
        }
        let models = self
            .call("model/list", json!({ "includeHidden": false }))
            .await
            .map_err(RpcFailure::into_error)?;
        lock(&self.state).models = Some(models.clone());
        Ok(models)
    }

    /// The service tier app-server was configured with, such as a preset's
    /// launch override.
    pub async fn config_tier(&self) -> Option<String> {
        let config = self.call("config/read", json!({})).await.ok()?;
        config["config"]["service_tier"].as_str().map(str::to_owned)
    }

    /// Items of the agent's thread or one of its subagents, newest page
    /// first, each page oldest first.
    pub async fn items(
        &self,
        thread_id: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<ItemsPage, CodexError> {
        let mut params = json!({ "threadId": thread_id, "limit": limit, "sortDirection": "desc" });
        if let Some(cursor) = cursor {
            params["cursor"] = parse_cursor(cursor);
        }
        let response = match self.call("thread/items/list", params).await {
            Ok(response) => response,
            // Codex 0.156 advertises the method but answers this; 0.158
            // gives a new thread before its first message the same answer,
            // which is not missing history.
            Err(failure)
                if failure
                    .message
                    .contains("thread/items/list is not supported yet") =>
            {
                let unavailable = !self.unmaterialized(thread_id).await;
                return Ok(ItemsPage {
                    items: Vec::new(),
                    cursor: None,
                    unavailable,
                });
            }
            Err(failure) => return Err(failure.into_error()),
        };
        let mut items = response["data"].as_array().cloned().unwrap_or_default();
        items.reverse();
        Ok(ItemsPage {
            cursor: next_cursor(&response),
            items,
            unavailable: false,
        })
    }

    /// A subagent's own items for the task drawer. Its rollout also holds a
    /// copy of the parent's history, which app-server leaves out.
    pub async fn subagent_items(
        &self,
        thread_id: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<ItemsPage, CodexError> {
        let own = self.thread_id();
        let thread = self.read_thread(thread_id).await?;
        if thread_id == own || thread["parentThreadId"] != own.as_str() {
            return Err(CodexError::NotSubagent);
        }
        self.items(thread_id, limit, cursor).await
    }

    /// Terminals still running in the background, as `(item id, process
    /// id)`. Builds without the experimental method report none.
    pub async fn background_terminals(&self) -> Vec<(String, String)> {
        let Ok(response) = self
            .thread_call("thread/backgroundTerminals/list", json!({}))
            .await
        else {
            return Vec::new();
        };
        response["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|terminal| {
                Some((
                    terminal["itemId"].as_str()?.to_owned(),
                    terminal["processId"].as_str()?.to_owned(),
                ))
            })
            .filter(|(item, process)| !item.is_empty() && !process.is_empty())
            .collect()
    }

    pub async fn terminate_terminal(&self, process_id: &str) -> Result<(), CodexError> {
        self.thread_call(
            "thread/backgroundTerminals/terminate",
            json!({ "processId": process_id }),
        )
        .await
        .map(drop)
    }

    /// Ends app-server, waiting briefly so a quick restart on the same
    /// thread cannot meet the exiting one.
    pub async fn stop(self) {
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

    async fn read_thread(&self, thread_id: &str) -> Result<Value, CodexError> {
        let response = self
            .call(
                "thread/read",
                json!({ "threadId": thread_id, "includeTurns": false }),
            )
            .await
            .map_err(RpcFailure::into_error)?;
        Ok(response["thread"].clone())
    }

    async fn latest_turn(&self) -> Result<Value, CodexError> {
        let response = self
            .thread_call(
                "thread/turns/list",
                json!({ "limit": 1, "sortDirection": "desc", "itemsView": "notLoaded" }),
            )
            .await?;
        Ok(response["data"][0].clone())
    }

    async fn unmaterialized(&self, thread_id: &str) -> bool {
        let params = json!({ "threadId": thread_id, "limit": 1, "sortDirection": "desc", "itemsView": "notLoaded" });
        match self.call("thread/turns/list", params).await {
            Ok(_) => false,
            Err(failure) => failure.message.contains("not materialized yet"),
        }
    }

    async fn default_model(&self) -> Option<String> {
        let models = self.models().await.ok()?;
        let list = models["data"].as_array()?;
        let model = list
            .iter()
            .find(|model| model["isDefault"] == true)
            .or(list.first())?;
        model["id"]
            .as_str()
            .or(model["model"].as_str())
            .map(str::to_owned)
    }

    // The thread's active turn once app-server has announced it.
    async fn started_turn(&self, thread_id: &str) -> Option<String> {
        let waiting = {
            let mut state = lock(&self.state);
            let turn = state.threads.active_turn(thread_id)?.to_owned();
            if state.threads.started(&turn) {
                return Some(turn);
            }
            state.threads.wait_for_start(&turn)
        };
        let _ = tokio::time::timeout(TURN_START_WAIT, waiting).await;
        lock(&self.state)
            .threads
            .active_turn(thread_id)
            .map(str::to_owned)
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
            subagents: self.threads.subagents(),
            settings: self.settings.clone(),
            usage: self.usage.clone(),
            goal: self.goal.clone(),
            mcp_failures: self.mcp_failures.clone(),
            memory_stale: self.memory_stale,
        }
    }

    fn find_pending(&self, id: &str, kind: RequestKind) -> Result<&CodexRequest, CodexError> {
        self.pending
            .iter()
            .find(|request| request.id == id && request.kind == kind)
            .ok_or(CodexError::NotPending)
    }

    fn take_pending(&mut self, id: &str, kind: RequestKind) -> Result<CodexRequest, CodexError> {
        let index = self
            .pending
            .iter()
            .position(|request| request.id == id && request.kind == kind)
            .ok_or(CodexError::NotPending)?;
        Ok(self.pending.remove(index))
    }

    // An accepted turn runs from now, though its turn/started may still be
    // on its way, so a snapshot read right after a send never says idle.
    fn turn_accepted(&mut self, turn: &str) {
        let thread = self.thread_id.clone();
        self.threads.set_active_turn(&thread, Some(turn));
        if self.threads.active_turn(&thread) == Some(turn)
            && !matches!(
                self.own.0,
                CodexStatus::Working | CodexStatus::Permission | CodexStatus::Question
            )
        {
            self.own = (CodexStatus::Working, None);
            self.update_status(false);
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

// Codex rejects input while a compaction or review turn runs, and says so
// only in the message: `failed to submit turn input: ActiveTurnNotSteerable
// { turn_kind: Compact }`.
fn not_steerable(message: &str) -> Option<String> {
    let rest = message.split("ActiveTurnNotSteerable").nth(1)?;
    let rest = rest.trim_start().strip_prefix('{')?.trim_start();
    let rest = rest.strip_prefix("turn_kind:")?.trim_start();
    let kind: String = rest
        .chars()
        .take_while(|character| character.is_alphanumeric() || *character == '_')
        .collect();
    (!kind.is_empty()).then(|| kind.to_lowercase())
}

// Cursors travel as strings. Codex 0.159 returns an opaque string, which
// happens to hold JSON, and takes it back only as that string; builds that
// returned an object get an object back, so it is marked. Only the cursor
// marks the start of the thread: Codex caps a page below the limit asked
// for, so a short page can still have older items.
const OBJECT_CURSOR: &str = "object:";

fn next_cursor(response: &Value) -> Option<String> {
    if response["data"].as_array().is_none_or(Vec::is_empty) {
        return None;
    }
    match &response["nextCursor"] {
        Value::String(cursor) if !cursor.is_empty() => Some(cursor.clone()),
        Value::Object(_) => Some(format!("{OBJECT_CURSOR}{}", response["nextCursor"])),
        _ => None,
    }
}

fn parse_cursor(cursor: &str) -> Value {
    cursor
        .strip_prefix(OBJECT_CURSOR)
        .and_then(|object| serde_json::from_str(object).ok())
        .unwrap_or_else(|| json!(cursor))
}

#[cfg(test)]
mod tests;
