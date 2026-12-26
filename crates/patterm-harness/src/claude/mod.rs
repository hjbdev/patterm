//! Drives `claude -p` in stream-json mode, as `ClaudeIntegratedHost.ts` does.

mod process;
pub mod projection;
mod protocol;
mod reports;
mod turn;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime};

use serde_json::{Map, Value, json};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

pub use patterm_protocol::harness_host::ClaudeRemote;
pub use protocol::*;

/// Host-local built-in Claude Code tools that must never be exposed or allowed
/// in a remote Sprites sandbox session.
pub const FORBIDDEN_HOST_BUILTINS: &[&str] = &[
    "Bash",
    "BashOutput",
    "KillShell",
    "PowerShell",
    "Read",
    "Edit",
    "MultiEdit",
    "Write",
    "NotebookEdit",
    "Glob",
    "Grep",
    "LS",
    "WebFetch",
    "WebSearch",
    "ToolSearch",
];

const MUTATING_REMOTE_TOOLS: &[&str] = &[
    "remote_write",
    "remote_edit",
    "remote_shell_exec",
    "remote_shell_cancel",
];

pub fn is_forbidden_host_builtin(tool_name: &str) -> bool {
    FORBIDDEN_HOST_BUILTINS
        .iter()
        .any(|forbidden| forbidden.eq_ignore_ascii_case(tool_name))
}

pub fn is_remote_mcp_tool(tool_name: &str, server_name: &str) -> bool {
    let prefix = format!("mcp__{server_name}__");
    tool_name
        .strip_prefix(&prefix)
        .is_some_and(|bare| !bare.is_empty())
}

pub fn is_mutating_remote_tool(tool_name: &str, server_name: &str) -> bool {
    let prefix = format!("mcp__{server_name}__");
    let bare = tool_name.strip_prefix(&prefix).unwrap_or(tool_name);
    MUTATING_REMOTE_TOOLS.contains(&bare)
}

use reports::native_mode;

use crate::ndjson::{Child, Output};
use crate::{
    BoundedSet, Capture, Delivery, Event, FormAction, LimitReading, PermissionReply, lock,
};

const INITIALIZE_REQUEST_ID: &str = "patterm_initialize";
const SETTINGS_REQUEST_ID: &str = "patterm_settings";
const TITLE_TIMEOUT: Duration = Duration::from_secs(8);
const TASK_LIMIT: usize = 20;
// Native agents have their own, much larger cap: ordinary task churn never
// evicts them, and synthetic frame-only agents cannot grow without bound.
const NATIVE_TASK_LIMIT: usize = 4096;
// Claude never sends a line this long; one would be a runaway tool result.
const MAX_LINE: usize = 64 * 1024 * 1024;

/// Everything the caller decides about a Claude launch. The caller writes the
/// MCP config and any settings file; the driver writes only the context file
/// and removes it when stopped.
#[derive(Debug, Clone)]
pub struct ClaudeLaunch {
    pub executable: PathBuf,
    pub cwd: PathBuf,
    /// The complete environment for the CLI.
    pub env: Vec<(String, String)>,
    pub session_id: Uuid,
    /// Resume `session_id` rather than start it.
    pub resume: bool,
    pub mcp_config: PathBuf,
    /// Appended to Claude's system prompt.
    pub context: String,
    /// The owner-only file the context goes through, never argv. The
    /// driver writes it at each launch and removes it when stopped.
    pub context_file: PathBuf,
    /// `--settings`.
    pub settings: Option<PathBuf>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub auto_approval_managed: bool,
    pub capture: Option<Capture>,
    /// Remote Sprites sandbox configuration: strict remote-only MCP, no host
    /// built-in tools, normal interactive permissions.
    pub remote: Option<ClaudeRemote>,
}

/// What Patterm shows the agent doing. Prompts waiting on the user win, then
/// any work, then a failure once nothing runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudeStatus {
    Idle,
    Working,
    Permission,
    Question,
    Failed,
}

/// A request Claude is waiting on a person to answer.
#[derive(Debug, Clone, PartialEq)]
pub enum ClaudePending {
    /// A tool permission, or ExitPlanMode's plan approval.
    Permission {
        request_id: String,
        request: CanUseTool,
    },
    /// AskUserQuestion.
    Question {
        request_id: String,
        request: CanUseTool,
    },
    /// An MCP server's elicitation form.
    Form {
        request_id: String,
        request: Elicitation,
    },
}

impl ClaudePending {
    pub fn request_id(&self) -> &str {
        match self {
            Self::Permission { request_id, .. }
            | Self::Question { request_id, .. }
            | Self::Form { request_id, .. } => request_id,
        }
    }

    fn belongs_to_subagent(&self) -> bool {
        match self {
            Self::Permission { request, .. } | Self::Question { request, .. } => {
                request.from_subagent()
            }
            Self::Form { .. } => false,
        }
    }
}

/// What Patterm knows about a Claude native subagent's lineage and output.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClaudeNativeAgent {
    /// The immediate native parent's task ID, when verified.
    pub parent_id: Option<String>,
    /// Delegation tool rows in the parent transcript.
    pub tool_ids: Vec<String>,
    /// Whether the task output route can read this child's transcript.
    pub readable: bool,
    /// Depth Claude reported for the spawn, used to keep direct children parentless.
    spawn_depth: Option<u32>,
    /// Claude's task type, when a task event supplied it.
    task_type: Option<String>,
    /// Built only from transcript frames, with no task lifecycle event yet.
    synthetic: bool,
}

/// Background work Claude reports.
#[derive(Debug, Clone, PartialEq)]
pub struct ClaudeTask {
    pub id: String,
    pub label: String,
    pub kind: Option<String>,
    /// `running`, `pending`, `paused`, `completed`, `failed`, `stopped`, or a
    /// newer status Claude reports.
    pub status: String,
    pub detail: Option<TaskDetail>,
    pub stoppable: bool,
    /// Native subagent metadata, only for real native agents.
    pub native_agent: Option<ClaudeNativeAgent>,
    foreground: bool,
    ambient: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TaskDetail {
    Summary(String),
    UsingTool(String),
    Error(String),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClaudeUsage {
    /// The main agent's latest request.
    pub context_tokens: Option<u64>,
    pub context_window: Option<u64>,
    /// Totals for the current Claude process.
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub last_model_activity_at: Option<SystemTime>,
    /// Account quota windows by Claude's window type, such as `five_hour`.
    pub limits: BTreeMap<String, LimitReading>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClaudeControls {
    pub model: String,
    /// Patterm's name for it: Claude's `default` mode is `manual`.
    pub mode: String,
    /// None leaves the level to Claude, per model.
    pub effort: Option<String>,
    /// The level Claude resolved, for the Default label.
    pub applied_effort: Option<String>,
    /// The account's selectable models and slash commands from `initialize`.
    /// Both carry the user's environment, so treat them as private.
    pub models: Vec<Value>,
    pub commands: Vec<Value>,
    pub title: Option<String>,
    pub auto_approval_managed: bool,
}

/// Everything a reconnecting reader needs, as of `revision`.
#[derive(Debug, Clone)]
pub struct ClaudeSnapshot {
    pub revision: u64,
    pub running: bool,
    pub status: ClaudeStatus,
    /// Why the last turn failed, while the status is `Failed`.
    pub status_detail: Option<String>,
    pub last_turn_boundary_at: Option<SystemTime>,
    pub controls: ClaudeControls,
    pub pending: Vec<ClaudePending>,
    pub tasks: Vec<ClaudeTask>,
    /// Background agents that keep the agent working after its turn.
    pub background_agents: usize,
    pub usage: ClaudeUsage,
    /// Native frame types Patterm does not handle, counted so protocol drift
    /// shows up instead of being silently dropped.
    pub unhandled: BTreeMap<String, u64>,
    /// Whether this session is bound to a remote Sprites sandbox.
    pub remote: bool,
}

#[derive(Debug, Clone)]
pub enum ClaudeEvent {
    /// Every frame Claude wrote, in order, before anything derived from it.
    Native(Box<Inbound>),
    /// A harness warning, not something the model said.
    Stderr(String),
    /// The CLI process ended or could not start. Its turn, prompts and
    /// stoppable tasks went with it.
    Exited {
        failure: bool,
        detail: Option<String>,
    },
    Status(ClaudeStatus),
    Opened(Box<ClaudePending>),
    /// Answered, withdrawn by Claude, or closed because its turn ended.
    Closed {
        request_id: String,
    },
    /// A result ended a main turn. `prompt` is the client uuid it settles.
    TurnEnded {
        prompt: Option<String>,
        interrupted: bool,
        error: Option<String>,
    },
    /// One turn ended and the next began with no idle in between.
    TurnBoundary,
    Controls,
    Tasks,
    Usage,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClaudeSetting {
    Model(String),
    /// None returns to the model's default level.
    Effort(Option<String>),
    /// Claude's mode name, such as `default`, `acceptEdits` or `plan`.
    Mode(String),
}

#[derive(Debug, thiserror::Error)]
pub enum ClaudeError {
    #[error("Message is empty")]
    EmptyPrompt,
    #[error("Claude process is not running")]
    NotRunning,
    #[error("Claude Code could not start: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("Claude {0} is no longer pending")]
    NotPending(&'static str),
    #[error("Provide one answer for every question")]
    AnswerCount,
    #[error("Claude background task is no longer known")]
    UnknownTask,
    #[error("Sandbox policy violation: {0}")]
    SandboxPolicy(String),
    #[error("Remote sandbox daemon is disconnected: {0}")]
    SandboxDisconnected(String),
}

/// Where a prompt Patterm wrote stands, until Claude reports its fate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PromptFate {
    Written,
    Queued,
    Started,
}

/// A bounded ownership map (tool ID -> task ID) with FIFO eviction. Task
/// pruning removes its entries promptly; the cap is a backstop for a single
/// long-lived task that keeps claiming tools.
#[derive(Default)]
pub(super) struct ToolOwners {
    entries: HashMap<String, String>,
    order: VecDeque<String>,
}

impl ToolOwners {
    const CAP: usize = NATIVE_TASK_LIMIT * 2;

    pub(super) fn get(&self, key: &str) -> Option<&String> {
        self.entries.get(key)
    }

    pub(super) fn insert(&mut self, key: &str, value: &str) -> bool {
        if self.entries.contains_key(key) {
            return false;
        }
        self.entries.insert(key.to_owned(), value.to_owned());
        self.order.push_back(key.to_owned());
        if self.order.len() > Self::CAP
            && let Some(oldest) = self.order.pop_front()
        {
            self.entries.remove(&oldest);
        }
        true
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&str, &str) -> bool) {
        self.entries.retain(|key, value| keep(key, value));
        self.order.retain(|key| self.entries.contains_key(key));
    }
}

pub struct ClaudeDriver {
    state: Arc<Mutex<State>>,
}

struct State {
    launch: ClaudeLaunch,
    weak: Weak<Mutex<State>>,
    events: mpsc::UnboundedSender<Event<ClaudeEvent>>,
    revision: u64,
    // Derived events wait here while a native frame is handled, so the frame
    // reaches readers first.
    deferred: Option<Vec<ClaudeEvent>>,
    child: Option<Child>,
    generation: u64,
    stopping: bool,
    pending: Vec<ClaudePending>,
    // Client uuids written but not yet acknowledged by a replay or reply,
    // then the ones Claude acknowledged. A local transcript row is not
    // native acceptance.
    unacknowledged: HashSet<String>,
    acknowledged: BoundedSet,
    // A prompt Claude has not read yet keeps the agent working through an
    // idle report that predates it.
    prompts: HashMap<String, PromptFate>,
    // Builds without command_lifecycle end every prompt with the turn's result.
    lifecycle_reported: bool,
    status: ClaudeStatus,
    status_detail: Option<String>,
    // Claude ends an interrupted turn with `error_during_execution`; this lets
    // that result settle as idle, not failed. Only set while a turn runs.
    interrupted: bool,
    failed: bool,
    // A main-agent turn runs, by lifecycle, model stream or tool call. Only
    // its result or the process's exit ends it.
    turn_active: bool,
    session_state: Option<String>,
    // Live background agents, for builds that do not report session state.
    background_agent_level: Option<usize>,
    last_turn_boundary_at: Option<SystemTime>,
    controls: ClaudeControls,
    title_requests: HashMap<String, oneshot::Sender<Option<String>>>,
    tasks: Vec<ClaudeTask>,
    // Native subagent lineage learned from delegation tool calls: the agent
    // that called a tool use, and the child a delegation tool use started.
    tool_owner: ToolOwners,
    spawn_tool_agent: ToolOwners,
    usage: ClaudeUsage,
    unhandled: BTreeMap<String, u64>,
    // Set if a remote sandboxed session violated fail-closed policy at runtime.
    sandbox_violation: Option<String>,
    // Remote control requests currently awaiting an async socket liveness check.
    checking_remote_requests: HashSet<String>,
}

impl ClaudeDriver {
    /// Starts the CLI. Events arrive on the returned channel until the driver
    /// is stopped; its only reader is the host that owns the driver, which
    /// must keep draining it.
    pub fn start(
        launch: ClaudeLaunch,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Event<ClaudeEvent>>), ClaudeError> {
        if let Some(remote) = &launch.remote {
            process::validate_remote_launch(&launch, remote)?;
            if let Some(socket) = &remote.socket {
                process::check_remote_socket_connected(socket)?;
            }
        }
        let initial_mode = if launch.remote.is_some() || launch.auto_approval_managed {
            "manual".into()
        } else {
            // Integrated sessions start in auto mode. Claude falls back
            // to manual when the model or account lacks auto, so the
            // mode shown is the one it reports.
            "auto".into()
        };
        let (events, receiver) = mpsc::unbounded_channel();
        let state = Arc::new_cyclic(|weak| {
            Mutex::new(State {
                controls: ClaudeControls {
                    model: launch.model.clone().unwrap_or_else(|| "default".into()),
                    mode: initial_mode,
                    effort: launch.effort.clone(),
                    applied_effort: None,
                    models: Vec::new(),
                    commands: Vec::new(),
                    title: None,
                    auto_approval_managed: launch.auto_approval_managed,
                },
                launch,
                weak: weak.clone(),
                events,
                revision: 0,
                deferred: None,
                child: None,
                generation: 0,
                stopping: false,
                pending: Vec::new(),
                unacknowledged: HashSet::new(),
                acknowledged: BoundedSet::default(),
                prompts: HashMap::new(),
                lifecycle_reported: false,
                status: ClaudeStatus::Idle,
                status_detail: None,
                interrupted: false,
                failed: false,
                turn_active: false,
                session_state: None,
                background_agent_level: None,
                last_turn_boundary_at: None,
                title_requests: HashMap::new(),
                tasks: Vec::new(),
                tool_owner: ToolOwners::default(),
                spawn_tool_agent: ToolOwners::default(),
                usage: ClaudeUsage::default(),
                unhandled: BTreeMap::new(),
                sandbox_violation: None,
                checking_remote_requests: HashSet::new(),
            })
        });
        // Until the driver exists to clean up on drop, a failed start must
        // remove the context file itself: the spawn can succeed and the
        // first write still fail when the CLI exits at once.
        let guard = StartGuard(Some(state));
        lock(guard.state()).start_process(false)?;
        Ok((
            Self {
                state: guard.disarm(),
            },
            receiver,
        ))
    }

    pub fn snapshot(&self) -> ClaudeSnapshot {
        lock(&self.state).snapshot()
    }

    pub fn is_remote(&self) -> bool {
        lock(&self.state).launch.remote.is_some()
    }

    pub fn delivery(&self, client_message_id: Uuid) -> Delivery {
        if lock(&self.state)
            .acknowledged
            .contains(&client_message_id.to_string())
        {
            Delivery::Accepted
        } else {
            Delivery::Unknown
        }
    }

    /// Writes a prompt, restarting the CLI with `--resume` if it has exited.
    /// The client uuid makes a retry idempotent: Claude drops a uuid it has.
    pub fn prompt(
        &self,
        client_message_id: Uuid,
        content: Vec<UserContent>,
    ) -> Result<(), ClaudeError> {
        if content.is_empty() {
            return Err(ClaudeError::EmptyPrompt);
        }
        let mut state = lock(&self.state);
        // One that was under way when the agent stopped must not restart it.
        if state.stopping {
            return Err(ClaudeError::NotRunning);
        }
        if let Some(violation) = &state.sandbox_violation {
            return Err(ClaudeError::SandboxPolicy(violation.clone()));
        }
        if let Some(remote) = &state.launch.remote
            && let Some(socket) = &remote.socket
        {
            process::check_remote_socket_connected(socket)?;
        }
        if !state.child.as_ref().is_some_and(Child::writable) {
            state.start_process(true)?;
        }
        let uuid = client_message_id.to_string();
        let accepted = state.acknowledged.contains(&uuid);
        if !accepted {
            state.unacknowledged.insert(uuid.clone());
        }
        let session_id = state.launch.session_id.to_string();
        state.write(&Outbound::User {
            message: UserMessage {
                role: "user",
                content,
            },
            parent_tool_use_id: None,
            session_id,
            uuid: uuid.clone(),
        })?;
        // A retry of a prompt Claude already accepted starts nothing new.
        if !accepted && !state.prompts.contains_key(&uuid) {
            state.prompts.insert(uuid, PromptFate::Written);
        }
        state.update_status();
        Ok(())
    }

    pub fn interrupt(&self) -> Result<(), ClaudeError> {
        let mut state = lock(&self.state);
        // An interrupt with no turn running produces no result to settle.
        state.interrupted = state.turn_active || !state.prompts.is_empty();
        state.control(ControlRequest::Interrupt)
    }

    pub fn configure(&self, setting: ClaudeSetting) -> Result<(), ClaudeError> {
        let mut state = lock(&self.state);
        match setting {
            ClaudeSetting::Model(model) => {
                state.control(ControlRequest::SetModel {
                    model: model.clone(),
                })?;
                state.controls.model = model;
                state.request_settings();
            }
            ClaudeSetting::Effort(effort) => {
                state.controls.effort = effort.clone();
                state.control(ControlRequest::ApplyFlagSettings {
                    settings: FlagSettings {
                        effort_level: effort,
                    },
                })?;
                state.request_settings();
            }
            ClaudeSetting::Mode(mode) => {
                if state.launch.remote.is_some()
                    && !matches!(mode.as_str(), "manual" | "default" | "plan")
                {
                    return Err(ClaudeError::SandboxPolicy(format!(
                        "permission mode '{mode}' is disallowed in Sprites sandboxes"
                    )));
                }
                if state.controls.auto_approval_managed
                    && matches!(mode.as_str(), "auto" | "acceptEdits" | "dontAsk")
                {
                    return Ok(());
                }
                let wire = if mode == "manual" {
                    "default".to_owned()
                } else {
                    mode.clone()
                };
                state.control(ControlRequest::SetPermissionMode { mode: wire })?;
                state.controls.mode = native_mode(&mode);
            }
        }
        state.emit(ClaudeEvent::Controls);
        Ok(())
    }

    /// Toggles Patterm Auto mode's forced ask-Patterm state on a live session.
    /// No-ops when the managed state is unchanged so an unmanaged session in
    /// `manual` mode is never flipped to native `auto`. Preserves `plan` mode
    /// and never enables native `auto` on remote Sprites sandboxes.
    pub fn set_auto_approval_managed(&self, enabled: bool) -> Result<(), ClaudeError> {
        let mut state = lock(&self.state);
        if state.controls.auto_approval_managed == enabled {
            return Ok(());
        }
        state.controls.auto_approval_managed = enabled;
        if state.launch.remote.is_none() && state.controls.mode != "plan" {
            let (wire, display) = if enabled {
                ("default", "manual")
            } else {
                ("auto", "auto")
            };
            if state.controls.mode != display {
                if state.child.as_ref().is_some_and(Child::writable) {
                    state.control(ControlRequest::SetPermissionMode {
                        mode: wire.to_owned(),
                    })?;
                }
                state.controls.mode = display.to_owned();
            }
        }
        state.emit(ClaudeEvent::Controls);
        Ok(())
    }

    pub fn answer_permission(
        &self,
        request_id: &str,
        reply: PermissionReply,
    ) -> Result<(), ClaudeError> {
        let mut state = lock(&self.state);
        let Some(ClaudePending::Permission { request, .. }) =
            state.find_pending(request_id).cloned()
        else {
            return Err(ClaudeError::NotPending("permission request"));
        };
        if matches!(reply, PermissionReply::Once | PermissionReply::Always)
            && let Some(remote) = &state.launch.remote
            && let Some(socket) = &remote.socket
            && let Err(error) = process::check_remote_socket_connected(socket)
        {
            let _ = state.reply(
                request_id,
                ControlReply::Permission(PermissionDecision::Deny {
                    message: "Remote Sprites sandbox disconnected; failing closed".into(),
                    interrupt: false,
                }),
            );
            state.settle(request_id);
            return Err(error);
        }
        // Plan approval mirrors the TUI: approve with manual or auto-accepted
        // edits (a session mode change), or keep planning with feedback. When
        // Patterm Auto mode manages approvals, suppress switching to
        // `acceptEdits` so Claude stays in manual (`default`) mode.
        let plan_mode = request.is_plan().then_some(
            if reply == PermissionReply::Always
                && !state.controls.auto_approval_managed
                && state.launch.remote.is_none()
            {
                "acceptEdits"
            } else {
                "default"
            },
        );
        let decision = match reply {
            PermissionReply::Once | PermissionReply::Always => PermissionDecision::Allow {
                updated_input: request.input.clone(),
                updated_permissions: match plan_mode {
                    Some(mode) => {
                        Some(json!([{ "type": "setMode", "mode": mode, "destination": "session" }]))
                    }
                    None if reply == PermissionReply::Always => {
                        request.permission_suggestions.clone()
                    }
                    None => None,
                },
            },
            PermissionReply::Reject(feedback) => PermissionDecision::Deny {
                message: feedback.filter(|text| !text.trim().is_empty()).map_or_else(
                    || {
                        if plan_mode.is_some() {
                            "Keep planning"
                        } else {
                            "Rejected by user"
                        }
                        .to_owned()
                    },
                    |text| text.trim().to_owned(),
                ),
                interrupt: false,
            },
        };
        let allowed = matches!(decision, PermissionDecision::Allow { .. });
        state.reply(request_id, ControlReply::Permission(decision))?;
        if let (true, Some(mode)) = (allowed, plan_mode) {
            state.controls.mode = native_mode(mode);
            state.emit(ClaudeEvent::Controls);
        }
        state.settle(request_id);
        Ok(())
    }

    /// One answer per question, in order; a multi-select answer has several.
    pub fn answer_question(
        &self,
        request_id: &str,
        answers: &[Vec<String>],
    ) -> Result<(), ClaudeError> {
        let mut state = lock(&self.state);
        let Some(ClaudePending::Question { request, .. }) = state.find_pending(request_id).cloned()
        else {
            return Err(ClaudeError::NotPending("question"));
        };
        let questions = request.questions().cloned().unwrap_or_default();
        if answers.len() != questions.len() {
            return Err(ClaudeError::AnswerCount);
        }
        // AskUserQuestion keys answers by the full question text, and joins a
        // multi-select answer into one string.
        let mut keyed = Map::new();
        for (index, (question, answer)) in questions.iter().zip(answers).enumerate() {
            let key = ["question", "header"]
                .iter()
                .find_map(|field| {
                    question
                        .get(field)
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| index.to_string());
            keyed.insert(key, Value::String(answer.join(", ")));
        }
        let mut input = request.input.clone();
        if let Some(object) = input.as_object_mut() {
            object.insert("answers".into(), Value::Object(keyed));
        }
        state.reply(
            request_id,
            ControlReply::Permission(PermissionDecision::Allow {
                updated_input: input,
                updated_permissions: None,
            }),
        )?;
        state.settle(request_id);
        Ok(())
    }

    /// Answers an elicitation form. `content` is already shaped to the
    /// form's schema and is sent only with `Accept`.
    pub fn answer_form(
        &self,
        request_id: &str,
        action: FormAction,
        content: Map<String, Value>,
    ) -> Result<(), ClaudeError> {
        let mut state = lock(&self.state);
        if !matches!(
            state.find_pending(request_id),
            Some(ClaudePending::Form { .. })
        ) {
            return Err(ClaudeError::NotPending("input request"));
        }
        let content = (action == FormAction::Accept).then_some(content);
        state.reply(
            request_id,
            ControlReply::Form(FormResult {
                action: action.as_str(),
                content,
            }),
        )?;
        state.settle(request_id);
        Ok(())
    }

    pub fn stop_task(&self, task_id: &str) -> Result<(), ClaudeError> {
        let mut state = lock(&self.state);
        if !state.tasks.iter().any(|task| task.id == task_id) {
            return Err(ClaudeError::UnknownTask);
        }
        state.control(ControlRequest::StopTask {
            task_id: task_id.to_owned(),
        })
    }

    /// Claude's own session title, generated and persisted as the TUI does.
    /// A persisted title is kept; only a slash command such as `/rename` can
    /// change it.
    pub async fn title(&self, prompt: &str) -> Option<String> {
        let prompt = prompt.trim();
        let waiting = {
            let mut state = lock(&self.state);
            let wanted = state.child.is_some()
                && !prompt.is_empty()
                && (state.controls.title.is_none() || prompt.starts_with('/'));
            if wanted {
                state.request_title(prompt)
            } else {
                None
            }
        };
        if let Some(receiver) = waiting
            && let Ok(Some(title)) = receiver.await
        {
            let mut state = lock(&self.state);
            state.controls.title = Some(title);
            state.emit(ClaudeEvent::Controls);
        }
        lock(&self.state).controls.title.clone()
    }

    /// Ends the CLI and removes the files the driver wrote.
    /// Doesn't wait for a command under way.
    pub fn stop(&self) {
        lock(&self.state).stop();
    }
}

/// Stops a driver whose start did not finish, removing its files.
struct StartGuard(Option<Arc<Mutex<State>>>);

impl StartGuard {
    fn state(&self) -> &Arc<Mutex<State>> {
        self.0
            .as_ref()
            .unwrap_or_else(|| unreachable!("disarmed only on success"))
    }

    fn disarm(mut self) -> Arc<Mutex<State>> {
        self.0
            .take()
            .unwrap_or_else(|| unreachable!("disarmed once"))
    }
}

impl Drop for StartGuard {
    fn drop(&mut self) {
        if let Some(state) = &self.0 {
            lock(state).stop();
        }
    }
}

impl Drop for ClaudeDriver {
    fn drop(&mut self) {
        lock(&self.state).stop();
    }
}

impl State {
    fn emit(&mut self, event: ClaudeEvent) {
        if let Some(deferred) = &mut self.deferred {
            deferred.push(event);
            return;
        }
        self.revision += 1;
        let _ = self.events.send(Event {
            revision: self.revision,
            event,
        });
    }

    fn snapshot(&self) -> ClaudeSnapshot {
        ClaudeSnapshot {
            revision: self.revision,
            running: self.child.is_some(),
            status: self.status,
            status_detail: (self.status == ClaudeStatus::Failed)
                .then(|| self.status_detail.clone())
                .flatten(),
            last_turn_boundary_at: self.last_turn_boundary_at,
            controls: self.controls.clone(),
            pending: self.pending.clone(),
            tasks: self.snapshot_tasks().cloned().collect(),
            background_agents: self.background_agent_count(),
            usage: self.usage.clone(),
            unhandled: self.unhandled.clone(),
            remote: self.launch.remote.is_some(),
        }
    }
}
