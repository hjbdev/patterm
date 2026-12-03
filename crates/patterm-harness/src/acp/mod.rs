//! Drives Antigravity's `agy acp` over ACP, as `AcpIntegratedHost.ts` does.
//!
//! ACP is a native CLI transport, not a model API. Patterm advertises no
//! filesystem or terminal capabilities: the agent owns its tools and sandbox.

mod protocol;
mod receipt;
mod settings;
mod subagents;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

use agent_client_protocol_schema::v1::{
    ContentBlock, PermissionOptionKind, RequestPermissionRequest, SessionNotification,
    SessionUpdate, ToolCallContent, ToolCallStatus,
};
use serde_json::{Map, Value, json};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

pub use protocol::{AcpUpdate, Elicitation};
pub use settings::{McpPolicy, SavedControls};
pub use subagents::{AgentTask, SubagentDetail, SubagentEvent, SubagentStep, TaskStatus};

use crate::ndjson::{Child, Output};
use crate::{BoundedSet, Capture, Delivery, Event, FormAction, PermissionReply, lock};
use protocol::{Frame, Message};
use receipt::Receipt;
use subagents::Tracker;

const MAX_FRAME: usize = 32 * 1024 * 1024;
const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(60);
// Under the server's 10 s host call, so a stalled change frees the lock
// before the caller retries.
const CONFIGURE_TIMEOUT: Duration = Duration::from_millis(8_500);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const ADMISSION_TIMEOUT: Duration = Duration::from_secs(8);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(15);
const BACKGROUND_QUIET: Duration = Duration::from_secs(10);
const SUBAGENT_POLL: Duration = Duration::from_millis(400);
const MAX_TRACKED_TOOLS: usize = 1000;
const MAX_FINISHED_COMMANDS: usize = 20;
const STDERR_TAIL: usize = 8192;
// Tools whose output names the background agents they start.
const AGENT_TOOLS: [&str; 3] = ["invoke_subagent", "run_workflow", "swarm"];

/// Everything the caller decides about an `agy acp` launch.
#[derive(Debug, Clone)]
pub struct AcpLaunch {
    pub executable: PathBuf,
    pub cwd: PathBuf,
    /// The complete environment for the CLI.
    pub env: Vec<(String, String)>,
    /// A session to load rather than start.
    pub resume_id: Option<String>,
    /// Appended to agy's system prompt.
    pub context: String,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    /// Prefer the session's saved model and reasoning over `model` and
    /// `reasoning`, as when the user resumes rather than relaunches.
    pub restore_saved_settings: bool,
    /// ACP `McpServer` entries, passed through as given.
    pub mcp_servers: Vec<Value>,
    /// Where per-session controls are saved, `harness/acp/settings/`.
    pub settings_directory: PathBuf,
    /// agy's private session store, `~/.gemini/antigravity-cli/brain`.
    pub brain: PathBuf,
    pub capture: Option<Capture>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpStatus {
    Starting,
    Idle,
    Working(Option<WorkingDetail>),
    Permission,
    Question,
    Failed(String),
}

/// Why the agent counts as working with no turn running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkingDetail {
    Stopping,
    BackgroundTools,
    RecentActivity,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AcpPending {
    Permission {
        request_id: String,
        request: Box<RequestPermissionRequest>,
    },
    Form {
        request_id: String,
        request: Box<Elicitation>,
        /// agy's ask_question pairs each choice with an "Other" text field.
        pair_other_fields: bool,
    },
}

impl AcpPending {
    pub fn request_id(&self) -> &str {
        match self {
            Self::Permission { request_id, .. } | Self::Form { request_id, .. } => request_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AcpTask {
    Agent(AgentTask),
    /// A command that outlived its turn, such as a dev server. Listing it
    /// keeps an idle agent from hibernating, which would kill it.
    Command {
        id: String,
        label: String,
        status: TaskStatus,
        stoppable: bool,
        stop_scope: Option<StopScope>,
    },
}

/// What Stop on a command also ends: ACP has no per-task cancel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopScope {
    Turn,
    AllCommands,
}

/// Why Patterm settled tools agy left open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolEnd {
    ResponseStopped,
    EndedBeforeStart,
    Stopped,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpNotice {
    StoppedAtTokenLimit,
    StoppedAtRequestLimit,
    Refused,
    /// Saved settings were unreadable, so MCP calls ask again.
    SettingsUnreadable(String),
    SavedModelUnavailable(String),
    SavedReasoningNotRestored(String),
    SavedReasoningNotOffered(String),
    ModeNotOffered(String),
    /// agy may drop MCP tools from a large combined catalogue.
    ManyMcpServers,
    SettingsNotSaved {
        code: Option<String>,
    },
    SettingsSavedAgain,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AcpUsage {
    pub context_tokens: Option<u64>,
    pub context_window: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub last_model_activity_at: Option<SystemTime>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AcpControls {
    pub model: Option<String>,
    /// agy's config options (`model`, `thought_level`, `mode`) as sent.
    pub config_options: Vec<Value>,
    pub mcp_policy: McpPolicy,
    pub commands: Vec<Value>,
    pub title: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AcpSnapshot {
    pub revision: u64,
    pub session_id: Option<String>,
    pub status: AcpStatus,
    pub last_turn_boundary_at: Option<SystemTime>,
    pub controls: AcpControls,
    pub pending: Vec<AcpPending>,
    pub tasks: Vec<AcpTask>,
    pub usage: AcpUsage,
}

#[derive(Debug, Clone)]
pub enum AcpEvent {
    /// Every session update, in order, before anything derived from it. A
    /// user chunk echoing a prompt Patterm sent is left out.
    Native(AcpUpdate),
    Status(AcpStatus),
    /// A prompt went to agy; rows that follow may answer it.
    PromptSent {
        client_message_id: String,
    },
    /// agy confirmed it received the prompt.
    PromptAdmitted {
        client_message_id: String,
        text: String,
    },
    ToolsEnded {
        tool_call_ids: Vec<String>,
        reason: ToolEnd,
    },
    Notice(AcpNotice),
    Opened(Box<AcpPending>),
    Closed {
        request_id: String,
    },
    TurnBoundary,
    Controls,
    Tasks,
    Usage,
    Subagent(SubagentEvent),
}

#[derive(Debug, Clone, PartialEq)]
pub enum AcpSetting {
    McpPolicy(McpPolicy),
    /// One of agy's config options, by id.
    Option {
        id: String,
        value: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum AcpError {
    #[error("{0}")]
    NotReady(String),
    #[error("ACP turn is busy")]
    Busy,
    #[error("Message is empty")]
    EmptyPrompt,
    #[error("ACP prompt delivery is uncertain{}", .0.as_deref().map(|detail| format!(": {detail}")).unwrap_or_default())]
    Uncertain(Option<String>),
    #[error("{0}")]
    Rejected(String),
    #[error("ACP {0} is no longer pending")]
    NotPending(&'static str),
    #[error("This permission choice was not offered by the agent")]
    NotOffered,
    #[error("That background command is not running")]
    NotRunning,
    #[error("Wait for the ACP turn to finish before changing settings")]
    TurnRunning,
    #[error("Wait for the ACP settings update to finish")]
    Configuring,
    #[error("Unknown ACP setting")]
    UnknownSetting,
    #[error("Unknown ACP setting value")]
    UnknownValue,
    #[error("MCP policy was not changed because its settings could not be saved")]
    PolicyNotSaved,
    #[error("Antigravity applied the setting, but Patterm could not save it for resume")]
    SettingNotSaved,
    /// The agent stopped before answering, so the setting may or may not
    /// have changed.
    #[error("Antigravity stopped before confirming the setting")]
    SettingUnconfirmed,
    #[error("Antigravity could not start: {0}")]
    Spawn(#[source] std::io::Error),
}

#[derive(Debug, Clone)]
struct RpcFailure {
    message: String,
    // Losing the pipe after dispatch cannot prove whether agy did the work;
    // an RPC error or a timeout is agy's own answer.
    transport: bool,
}

impl RpcFailure {
    fn transport(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            transport: true,
        }
    }

    fn agent(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            transport: false,
        }
    }
}

type Apply = Box<dyn FnOnce(&mut State, Result<Value, RpcFailure>) + Send>;

enum Waiter {
    Channel(oneshot::Sender<Result<Value, RpcFailure>>),
    // Applied by the reader before it reads the next line, so a result is in
    // effect before later updates are classified.
    Apply(Apply),
}

struct Tool {
    name: Option<String>,
    kind: Option<String>,
    input: Option<Value>,
    status: ToolCallStatus,
    // Output text, kept only for tools that name the agents they start.
    text: String,
    // The assistant row count when it appeared, to tell whether the reply
    // has moved past it.
    row: u64,
}

impl Tool {
    // The name the TypeScript host gave the tool's row: agy's name, else
    // its kind.
    fn display_name(&self) -> &str {
        self.name
            .as_deref()
            .or(self.kind.as_deref())
            .unwrap_or("Tool")
    }
}

struct Command_ {
    id: String,
    label: String,
    stop_requested: bool,
}

#[derive(Clone)]
struct Echo {
    client_message_id: String,
    text: String,
}

struct Joined {
    turn: u64,
    echo: Option<Echo>,
    plain: bool,
}

pub struct AcpDriver {
    state: Arc<Mutex<State>>,
}

struct State {
    launch: AcpLaunch,
    weak: Weak<Mutex<State>>,
    events: mpsc::UnboundedSender<Event<AcpEvent>>,
    revision: u64,
    deferred: Option<Vec<AcpEvent>>,
    child: Option<Child>,
    stderr: String,
    next_id: u64,
    requests: HashMap<String, Waiter>,
    // Pending prompts with the JSON-RPC id their reply goes to.
    pending: Vec<(Value, AcpPending)>,
    deliveries: BoundedSet,
    session_id: String,
    tracker: Option<Tracker>,
    last_sync: Instant,
    status: AcpStatus,
    status_detail: String,
    active: bool,
    // A steer ends the session/prompt it joins; only the newest ends the turn.
    turn_seq: u64,
    current_turn: u64,
    open_turns: HashSet<u64>,
    timer_seq: u64,
    background_quiet: Option<u64>,
    cancel_deadline: Option<u64>,
    cancel_watching_tools: bool,
    tools: HashMap<String, Tool>,
    tool_order: Vec<String>,
    running: HashSet<String>,
    // Tools Patterm reported as failed: never auto-approve them later.
    abandoned: BoundedSet,
    stopped: BoundedSet,
    commands: Vec<Command_>,
    rows: u64,
    block: Option<(bool, bool, Option<String>)>,
    native_close: bool,
    stopping: bool,
    loaded: bool,
    failed: bool,
    echo: Option<Echo>,
    user_confirmed: bool,
    plain_text_prompt: bool,
    receipt: Option<Receipt>,
    admission: Option<(u64, oneshot::Sender<Result<(), AcpError>>)>,
    model: Option<String>,
    options: Vec<Value>,
    available_commands: Vec<Value>,
    title: Option<String>,
    mcp_policy: McpPolicy,
    cancelling: bool,
    configuring: bool,
    saved: Option<SavedControls>,
    save_warning: bool,
    usage: AcpUsage,
    last_turn_boundary_at: Option<SystemTime>,
    layout_checked: bool,
}

impl AcpDriver {
    /// Starts `agy acp` and opens or loads the session in the background:
    /// the status leaves `Starting` once agy is ready, or fails.
    pub fn start(
        launch: AcpLaunch,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Event<AcpEvent>>), AcpError> {
        let (events, receiver) = mpsc::unbounded_channel();
        let mut command = Command::new(&launch.executable);
        command
            .arg("acp")
            .current_dir(&launch.cwd)
            .env_clear()
            .envs(launch.env.iter().map(|(key, value)| (key, value)));
        let state = Arc::new_cyclic(|weak: &Weak<Mutex<State>>| {
            Mutex::new(State {
                session_id: launch.resume_id.clone().unwrap_or_default(),
                launch: launch.clone(),
                weak: weak.clone(),
                events,
                revision: 0,
                deferred: None,
                child: None,
                stderr: String::new(),
                next_id: 0,
                requests: HashMap::new(),
                pending: Vec::new(),
                deliveries: BoundedSet::default(),
                tracker: None,
                last_sync: Instant::now(),
                status: AcpStatus::Starting,
                status_detail: String::new(),
                active: false,
                turn_seq: 0,
                current_turn: 0,
                open_turns: HashSet::new(),
                timer_seq: 0,
                background_quiet: None,
                cancel_deadline: None,
                cancel_watching_tools: false,
                tools: HashMap::new(),
                tool_order: Vec::new(),
                running: HashSet::new(),
                abandoned: BoundedSet::default(),
                stopped: BoundedSet::default(),
                commands: Vec::new(),
                rows: 0,
                block: None,
                native_close: false,
                stopping: false,
                loaded: false,
                failed: false,
                echo: None,
                user_confirmed: false,
                plain_text_prompt: false,
                receipt: None,
                admission: None,
                model: None,
                options: Vec::new(),
                available_commands: Vec::new(),
                title: None,
                mcp_policy: McpPolicy::Allow,
                cancelling: false,
                configuring: false,
                saved: None,
                save_warning: false,
                usage: AcpUsage::default(),
                last_turn_boundary_at: None,
                layout_checked: false,
            })
        });
        let weak = Arc::downgrade(&state);
        let child = Child::spawn(command, MAX_FRAME, launch.capture.as_ref(), move |output| {
            if let Some(state) = weak.upgrade() {
                lock(&state).output(output);
            }
        })
        .map_err(AcpError::Spawn)?;
        lock(&state).child = Some(child);
        let starting = state.clone();
        tokio::spawn(async move {
            if let Err(error) = open_session(&starting).await {
                lock(&starting).fail(&error, true);
            }
        });
        let ticking = Arc::downgrade(&state);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(receipt::POLL);
            loop {
                interval.tick().await;
                let Some(state) = ticking.upgrade() else {
                    return;
                };
                let mut state = lock(&state);
                if state.stopping {
                    return;
                }
                state.tick();
            }
        });
        Ok((Self { state }, receiver))
    }

    pub fn snapshot(&self) -> AcpSnapshot {
        lock(&self.state).snapshot()
    }

    pub fn delivery(&self, client_message_id: Uuid) -> Delivery {
        if lock(&self.state)
            .deliveries
            .contains(&client_message_id.to_string())
        {
            Delivery::Accepted
        } else {
            Delivery::Unknown
        }
    }

    /// Whether a task id is background work this session started.
    pub fn owns_task(&self, task_id: &str) -> bool {
        lock(&self.state)
            .tracker
            .as_ref()
            .is_some_and(|tracker| tracker.owns(task_id))
    }

    /// Sends a prompt and waits until agy confirms it received it. `text` is
    /// what the user typed; `prompt` is the content sent, leading with it.
    /// The client uuid makes a retry of an accepted prompt a no-op.
    pub async fn prompt(
        &self,
        client_message_id: Uuid,
        text: String,
        prompt: Vec<ContentBlock>,
    ) -> Result<(), AcpError> {
        let admitted =
            lock(&self.state).send_prompt(client_message_id.to_string(), text, prompt)?;
        match admitted {
            Some(admitted) => admitted
                .await
                .unwrap_or(Err(AcpError::Uncertain(Some("ACP host stopped".into())))),
            None => Ok(()),
        }
    }

    pub fn interrupt(&self) -> Result<(), AcpError> {
        let mut state = lock(&self.state);
        state.ready()?;
        if (!state.busy() && state.running.is_empty()) || state.cancelling {
            return Ok(());
        }
        if state.active {
            state.cancel_turn()
        } else {
            state.stop_background()
        }
    }

    /// ACP has no per-task cancel: `session/cancel` ends every background
    /// command, and the turn agy holds open for them.
    pub fn stop_task(&self, task_id: &str) -> Result<(), AcpError> {
        let mut state = lock(&self.state);
        state.ready()?;
        if state.cancelling || !state.running.contains(task_id) {
            return Err(AcpError::NotRunning);
        }
        if !state.active {
            return state.stop_background();
        }
        state.request_command_stops();
        state.cancel_turn()
    }

    pub fn answer_permission(
        &self,
        request_id: &str,
        reply: &PermissionReply,
    ) -> Result<(), AcpError> {
        let mut state = lock(&self.state);
        state.ready()?;
        let Some((rpc_id, AcpPending::Permission { request, .. })) =
            state.find_pending(request_id).cloned()
        else {
            return Err(AcpError::NotPending("permission request"));
        };
        let kind = match reply {
            PermissionReply::Once => PermissionOptionKind::AllowOnce,
            PermissionReply::Always => PermissionOptionKind::AllowAlways,
            PermissionReply::Reject(_) => PermissionOptionKind::RejectOnce,
        };
        let option = request.options.iter().find(|option| option.kind == kind);
        let outcome = match option {
            Some(option) => {
                json!({ "outcome": "selected", "optionId": option.option_id.0.as_ref() })
            }
            None if matches!(reply, PermissionReply::Reject(_)) => {
                json!({ "outcome": "cancelled" })
            }
            None => return Err(AcpError::NotOffered),
        };
        state.write(&Message::result(&rpc_id, &json!({ "outcome": outcome })));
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
    ) -> Result<(), AcpError> {
        let mut state = lock(&self.state);
        state.ready()?;
        let Some((rpc_id, AcpPending::Form { .. })) = state.find_pending(request_id).cloned()
        else {
            return Err(AcpError::NotPending("input request"));
        };
        let mut result = json!({ "action": action.as_str() });
        if action == FormAction::Accept {
            result["content"] = Value::Object(content);
        }
        state.write(&Message::result(&rpc_id, &result));
        state.settle(request_id);
        Ok(())
    }

    pub async fn configure(&self, setting: AcpSetting) -> Result<(), AcpError> {
        let applied = {
            let mut state = lock(&self.state);
            state.ready()?;
            if state.busy() {
                return Err(AcpError::TurnRunning);
            }
            if state.configuring {
                return Err(AcpError::Configuring);
            }
            let (id, value) = match setting {
                AcpSetting::McpPolicy(policy) => {
                    // Commit the policy only once it is saved, so a failed save
                    // never enables approvals the UI still shows as Ask.
                    if let Err(error) = state.remember_settings(policy) {
                        state.warn_settings(&error);
                        return Err(AcpError::PolicyNotSaved);
                    }
                    state.mcp_policy = policy;
                    state.emit(AcpEvent::Controls);
                    return Ok(());
                }
                AcpSetting::Option { id, value } => (id, value),
            };
            let option = state.option(&id).ok_or(AcpError::UnknownSetting)?;
            if !option_values(option).any(|entry| entry == value) {
                return Err(AcpError::UnknownValue);
            }
            state.configuring = true;
            let params = json!({ "sessionId": state.session_id, "configId": id, "value": value });
            // The reply is applied as it arrives, so a caller that gives up
            // waiting cannot leave the session locked against prompts.
            let (sender, receiver) = oneshot::channel();
            let apply = move |state: &mut State, result: Result<Value, RpcFailure>| {
                let _ = sender.send(state.configured(&id, value, result));
            };
            state.send_request(
                "session/set_config_option",
                &params,
                Some(CONFIGURE_TIMEOUT),
                Waiter::Apply(Box::new(apply)),
            );
            receiver
        };
        applied.await.unwrap_or(Err(AcpError::SettingUnconfirmed))
    }

    /// Closes the session if agy supports it, then ends the CLI.
    pub async fn stop(&self) {
        let closing = lock(&self.state).begin_stop();
        if let Some(closing) = closing {
            let _ = closing.await;
        }
        if let Some(child) = &lock(&self.state).child {
            child.terminate();
        }
    }
}

impl Drop for AcpDriver {
    fn drop(&mut self) {
        let mut state = lock(&self.state);
        state.stopping = true;
        if let Some(child) = &state.child {
            child.terminate();
        }
    }
}

async fn call(
    shared: &Arc<Mutex<State>>,
    method: &str,
    params: Value,
) -> Result<Value, RpcFailure> {
    let receiver = lock(shared).request(method, params, Some(DEFAULT_RPC_TIMEOUT));
    receiver
        .await
        .unwrap_or_else(|_| Err(RpcFailure::transport("ACP host stopped")))
}

// Opens or loads the session, then restores the controls `session/load`
// does not: model, reasoning and mode.
async fn open_session(shared: &Arc<Mutex<State>>) -> Result<(), RpcFailure> {
    let launch = lock(shared).launch.clone();
    let init = call(
        shared,
        "initialize",
        json!({
            "protocolVersion": 1,
            "clientCapabilities": { "elicitation": { "form": {}, "url": {} } },
            "clientInfo": { "name": "Patterm", "version": "0.6.0" },
        }),
    )
    .await?;
    if init.get("protocolVersion").and_then(Value::as_u64) != Some(1) {
        return Err(RpcFailure::agent("Unsupported ACP protocol version"));
    }
    let capabilities = init.get("agentCapabilities").cloned().unwrap_or_default();
    let either = |camel: &str, snake: &str| {
        capabilities
            .pointer(camel)
            .or_else(|| capabilities.pointer(snake))
            .cloned()
    };
    let native_close = either("/sessionCapabilities/close", "/session_capabilities/close")
        .is_some_and(|close| truthy(&close));
    let supports_context =
        capabilities.pointer("/_meta/antigravity/systemPrompt/append") == Some(&Value::Bool(true));
    // Never silently drop Patterm's identity and safety context.
    if !launch.context.is_empty() && !supports_context {
        return Err(RpcFailure::agent(
            "This ACP agent does not support appending Patterm system context",
        ));
    }
    let mut params = json!({ "cwd": launch.cwd, "mcpServers": launch.mcp_servers });
    if supports_context {
        params["_meta"] =
            json!({ "antigravity": { "systemPrompt": { "append": launch.context } } });
    }
    let method = match &launch.resume_id {
        Some(resume_id) => {
            if !either("/loadSession", "/load_session").is_some_and(|load| truthy(&load)) {
                return Err(RpcFailure::agent("This ACP agent cannot load sessions"));
            }
            params["sessionId"] = json!(resume_id);
            "session/load"
        }
        None => "session/new",
    };
    let session = call(shared, method, params).await?;

    let (session_id, saved) = {
        let mut state = lock(shared);
        state.native_close = native_close;
        let session_id = session
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or(launch.resume_id.clone());
        let Some(session_id) = session_id.filter(|id| !id.is_empty()) else {
            return Err(RpcFailure::agent("ACP agent returned no session id"));
        };
        state.session_id.clone_from(&session_id);
        state.options = session
            .get("configOptions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        state.model = session
            .pointer("/models/currentModelId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let saved = if launch.resume_id.is_some() {
            settings::read(&launch.settings_directory, &session_id).unwrap_or_else(|error| {
                // Fail closed, so a resumed Auto session cannot silently
                // auto-approve MCP calls after an Ask policy was lost.
                state.emit(AcpEvent::Notice(AcpNotice::SettingsUnreadable(
                    error.to_string(),
                )));
                SavedControls {
                    mcp_policy: Some(McpPolicy::Ask),
                    ..SavedControls::default()
                }
            })
        } else {
            SavedControls::default()
        };
        state.saved = Some(saved.clone());
        state.mcp_policy = saved.mcp_policy.unwrap_or_default();
        (session_id, saved)
    };

    let restore = launch.restore_saved_settings;
    let model_from_saved = (restore || launch.model.is_none()) && saved.model.is_some();
    let wanted_model = if restore && saved.model.is_some() {
        saved.model.clone().flatten()
    } else {
        launch.model.clone().or(saved.model.clone().flatten())
    };
    // A combined model id can choose its own effort (flash-low, say); saved
    // effort must not undo that choice at resume.
    let reasoning_from_saved = (restore || (launch.reasoning.is_none() && launch.model.is_none()))
        && saved.reasoning.is_some();
    let wanted_reasoning = if restore && saved.reasoning.is_some() {
        saved.reasoning.clone().flatten()
    } else {
        launch.reasoning.clone().or(if launch.model.is_some() {
            None
        } else {
            saved.reasoning.clone().flatten()
        })
    };

    if let Some(wanted) = wanted_model {
        let (current, offered) = {
            let state = lock(shared);
            let option = state.option("model");
            (
                option
                    .and_then(current_value)
                    .map(str::to_owned)
                    .or(state.model.clone()),
                option.is_some_and(|option| option_values(option).any(|value| value == wanted)),
            )
        };
        if current.as_deref() != Some(&wanted) {
            let set = if offered {
                call(
                    shared,
                    "session/set_config_option",
                    json!({ "sessionId": session_id, "configId": "model", "value": wanted }),
                )
                .await
            } else {
                call(
                    shared,
                    "session/set_model",
                    json!({ "sessionId": session_id, "modelId": wanted }),
                )
                .await
            };
            let mut state = lock(shared);
            match set {
                Ok(result) => {
                    state.take_options(&result);
                    state.model = Some(wanted);
                }
                Err(error) if !model_from_saved => return Err(error),
                Err(_) => state.emit(AcpEvent::Notice(AcpNotice::SavedModelUnavailable(wanted))),
            }
        }
    }
    if let Some(wanted) = wanted_reasoning {
        let (current, offered) = {
            let state = lock(shared);
            let option = state.option("thought_level");
            (
                option.and_then(current_value).map(str::to_owned),
                option.is_none_or(|option| option_values(option).any(|value| value == wanted)),
            )
        };
        if current.as_deref() != Some(&wanted) {
            if offered {
                let set =
                    call(shared, "session/set_config_option", json!({ "sessionId": session_id, "configId": "thought_level", "value": wanted }))
                        .await;
                let mut state = lock(shared);
                match set {
                    Ok(result) => state.take_options(&result),
                    Err(error) if !reasoning_from_saved => return Err(error),
                    Err(_) => state.emit(AcpEvent::Notice(AcpNotice::SavedReasoningNotRestored(
                        wanted,
                    ))),
                }
            } else if reasoning_from_saved {
                lock(shared).emit(AcpEvent::Notice(AcpNotice::SavedReasoningNotOffered(
                    wanted,
                )));
            }
        }
    }
    let wanted_mode = saved.mode.clone().unwrap_or_else(|| "auto".into());
    let (current, offered) = {
        let state = lock(shared);
        let option = state.option("mode");
        (
            option.and_then(current_value).map(str::to_owned),
            option.is_some_and(|option| option_values(option).any(|value| value == wanted_mode)),
        )
    };
    if !offered {
        lock(shared).emit(AcpEvent::Notice(AcpNotice::ModeNotOffered(wanted_mode)));
    } else if current.as_deref() != Some(&wanted_mode) {
        let result = call(
            shared,
            "session/set_config_option",
            json!({ "sessionId": session_id, "configId": "mode", "value": wanted_mode }),
        )
        .await?;
        lock(shared).take_options(&result);
    }

    let mut state = lock(shared);
    if launch.mcp_servers.len() > 1 {
        state.emit(AcpEvent::Notice(AcpNotice::ManyMcpServers));
    }
    state.save_settings();
    check_brain(&launch.brain, &session_id, launch.resume_id.is_some());
    let mut tracker = Tracker::new(&launch.brain, &session_id);
    tracker.sync(true);
    state.tracker = Some(tracker);
    state.drain_tracker();
    state.loaded = true;
    state.block = None;
    state.emit(AcpEvent::Controls);
    state.update_status();
    Ok(())
}

// Prompt receipts and subagent progress come from agy's private files, not
// the protocol. Say so loudly when the layout is not where it was.
fn check_brain(brain: &std::path::Path, session_id: &str, resumed: bool) {
    if !brain.is_dir() {
        tracing::error!(path = %brain.display(), "Antigravity's brain directory is missing; prompt receipts and subagents will not work");
    } else if resumed
        && !brain
            .join(session_id)
            .join(".system_generated")
            .join("logs")
            .is_dir()
    {
        tracing::error!(
            "Antigravity's brain/<id>/.system_generated/logs layout is missing for a resumed session; agy may have changed it"
        );
    }
}

fn truthy(value: &Value) -> bool {
    !matches!(value, Value::Null | Value::Bool(false))
}

fn current_value(option: &Value) -> Option<&str> {
    option.get("currentValue").and_then(Value::as_str)
}

// Option values, flattening grouped options.
fn option_values(option: &Value) -> impl Iterator<Item = &str> {
    option
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(
            |entry| match entry.get("options").and_then(Value::as_array) {
                Some(group) => group.iter().collect::<Vec<_>>(),
                None => vec![entry],
            },
        )
        .filter_map(|entry| entry.get("value").and_then(Value::as_str))
}

fn id_string(id: &Value) -> String {
    id.as_str().map_or_else(|| id.to_string(), str::to_owned)
}

// The text of a tool's raw output, looking inside common wrappers.
fn raw_output_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(raw_output_text)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(row) => ["output", "text", "content", "result"]
            .iter()
            .filter_map(|key| row.get(*key))
            .map(raw_output_text)
            .find(|text| !text.is_empty())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

// The configured server a namespaced MCP tool belongs to: agy names direct
// MCP calls `mcp_<server>_<tool>`, sometimes with `-` as `_`.
fn configured_mcp_server<'a>(servers: &'a [Value], name: &str) -> Option<&'a str> {
    let lower = name.to_lowercase();
    let normalized = lower.replace('-', "_");
    servers
        .iter()
        .filter_map(|server| {
            server
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
        })
        .flat_map(|server| {
            let expected = server.to_lowercase();
            [
                (format!("mcp_{expected}_"), &lower),
                (format!("mcp_{}_", expected.replace('-', "_")), &normalized),
            ]
            .into_iter()
            .filter(|(prefix, target)| {
                target.starts_with(prefix.as_str()) && name.len() > prefix.len()
            })
            .map(move |(prefix, _)| (server, prefix.len()))
        })
        .max_by_key(|(_, length)| *length)
        .map(|(server, _)| server)
}

impl State {
    fn emit(&mut self, event: AcpEvent) {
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

    fn ready(&self) -> Result<(), AcpError> {
        if !self.loaded || self.failed || self.stopping {
            let detail = if self.status_detail.is_empty() {
                "ACP agent is not ready"
            } else {
                &self.status_detail
            };
            return Err(AcpError::NotReady(detail.to_owned()));
        }
        Ok(())
    }

    fn write(&mut self, message: &Message<'_>) -> bool {
        let Ok(line) = serde_json::to_string(message) else {
            return false;
        };
        self.child
            .as_ref()
            .is_some_and(|child| child.writable() && child.send(line))
    }

    fn request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> oneshot::Receiver<Result<Value, RpcFailure>> {
        let (sender, receiver) = oneshot::channel();
        self.send_request(method, &params, timeout, Waiter::Channel(sender));
        receiver
    }

    fn send_request(
        &mut self,
        method: &str,
        params: &Value,
        timeout: Option<Duration>,
        waiter: Waiter,
    ) {
        self.next_id += 1;
        let id = Value::from(self.next_id);
        let key = id_string(&id);
        if !self.write(&Message::request(&id, method, params)) {
            settle(
                self,
                waiter,
                Err(RpcFailure::transport("ACP agent is not running")),
            );
            return;
        }
        self.requests.insert(key.clone(), waiter);
        if let Some(timeout) = timeout {
            let message = format!("ACP request timed out: {method}");
            self.after(timeout, move |state| {
                if let Some(waiter) = state.requests.remove(&key) {
                    settle(state, waiter, Err(RpcFailure::agent(message)));
                }
            });
        }
    }

    fn after(&self, delay: Duration, then: impl FnOnce(&mut Self) + Send + 'static) {
        let weak = self.weak.clone();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            if let Some(state) = weak.upgrade() {
                then(&mut lock(&state));
            }
        });
    }

    fn next_timer(&mut self) -> u64 {
        self.timer_seq += 1;
        self.timer_seq
    }

    fn option(&self, id: &str) -> Option<&Value> {
        self.options
            .iter()
            .find(|option| option.get("id").and_then(Value::as_str) == Some(id))
    }

    fn take_options(&mut self, result: &Value) {
        if let Some(options) = result.get("configOptions").and_then(Value::as_array) {
            self.options.clone_from(options);
        }
    }

    fn find_pending(&self, request_id: &str) -> Option<&(Value, AcpPending)> {
        self.pending
            .iter()
            .find(|(_, pending)| pending.request_id() == request_id)
    }

    fn settle(&mut self, request_id: &str) {
        self.pending
            .retain(|(_, pending)| pending.request_id() != request_id);
        self.emit(AcpEvent::Closed {
            request_id: request_id.to_owned(),
        });
        self.background_activity();
        self.update_status();
    }

    fn snapshot(&mut self) -> AcpSnapshot {
        self.refresh_commands();
        AcpSnapshot {
            revision: self.revision,
            session_id: (!self.session_id.is_empty()).then(|| self.session_id.clone()),
            status: self.status.clone(),
            last_turn_boundary_at: self.last_turn_boundary_at,
            controls: AcpControls {
                model: self
                    .option("model")
                    .and_then(current_value)
                    .map(str::to_owned)
                    .or(self.model.clone()),
                config_options: self.options.clone(),
                mcp_policy: self.mcp_policy,
                commands: self.available_commands.clone(),
                title: self.title.clone(),
            },
            pending: self
                .pending
                .iter()
                .map(|(_, pending)| pending.clone())
                .collect(),
            tasks: self.tasks(),
            usage: self.usage.clone(),
        }
    }

    // agy takes a prompt while its own background tools run, and queues one
    // sent during an unsolicited reply. Since 1.5 it keeps a turn open until
    // its background tasks and subagents finish, and a prompt sent into that
    // turn steers it. It refuses one while an approval waits. A steer waits
    // for the earlier prompt's receipt, which must not pass for its own, and
    // an unconfirmed Stop keeps input out.
    fn accepts_prompt(&self) -> bool {
        !self.cancelling
            && self.pending.is_empty()
            && !self.configuring
            && (!self.active || (self.user_confirmed && self.admission.is_none()))
    }

    // A tool left running after its turn is not model work: a daemon can
    // outlive the session. Only fresh output or an approval keeps it working.
    fn busy(&self) -> bool {
        self.active
            || self.background_quiet.is_some()
            || !self.pending.is_empty()
            || self.cancelling
    }

    fn update_status(&mut self) {
        let next = if self.failed {
            AcpStatus::Failed(self.status_detail.clone())
        } else if self
            .pending
            .iter()
            .any(|(_, pending)| matches!(pending, AcpPending::Permission { .. }))
        {
            AcpStatus::Permission
        } else if !self.pending.is_empty() {
            AcpStatus::Question
        } else if self.busy() {
            AcpStatus::Working(if self.cancelling {
                Some(WorkingDetail::Stopping)
            } else if self.active {
                None
            } else if !self.running.is_empty() {
                Some(WorkingDetail::BackgroundTools)
            } else {
                Some(WorkingDetail::RecentActivity)
            })
        } else if self.loaded {
            AcpStatus::Idle
        } else {
            self.status.clone()
        };
        if next != self.status {
            self.status = next.clone();
            self.emit(AcpEvent::Status(next));
        }
    }

    // ACP has no stop reason for an unsolicited burst. Running tools and open
    // approvals outlive the quiet window; silence covers text alone.
    fn background_activity(&mut self) {
        if !self.loaded || self.active || self.failed || self.cancelling || self.stopping {
            return;
        }
        let token = self.next_timer();
        self.background_quiet = Some(token);
        self.after(BACKGROUND_QUIET, move |state| {
            if state.background_quiet == Some(token) {
                state.background_quiet = None;
                state.update_status();
            }
        });
        self.update_status();
    }

    // Without a foreground turn ACP has no reply to confirm Stop. agy fails
    // each background tool it kills; an unsolicited reply has no signal at
    // all. Neither can leave a turn stuck, so this never fails the session.
    fn stop_background(&mut self) -> Result<(), AcpError> {
        let params = json!({ "sessionId": self.session_id });
        self.write(&Message::notification("session/cancel", &params));
        self.cancel_pending();
        self.background_quiet = None;
        self.request_command_stops();
        if !self.running.is_empty() {
            self.cancelling = true;
            self.cancel_watching_tools = true;
            let token = self.next_timer();
            self.cancel_deadline = Some(token);
            self.after(CANCEL_TIMEOUT, move |state| {
                if state.cancel_deadline != Some(token) {
                    return;
                }
                for id in state.running.clone() {
                    state.stopped.insert(&id);
                }
                state.finish_tools(ToolEnd::Stopped, false);
                state.running.clear();
                state.finish_cancellation();
                state.update_status();
                state.emit(AcpEvent::Tasks);
            });
        }
        self.update_status();
        self.emit(AcpEvent::Tasks);
        Ok(())
    }

    fn request_command_stops(&mut self) {
        for command in &mut self.commands {
            if self.running.contains(&command.id) {
                command.stop_requested = true;
            }
        }
    }

    fn cancel_turn(&mut self) -> Result<(), AcpError> {
        let params = json!({ "sessionId": self.session_id });
        self.write(&Message::notification("session/cancel", &params));
        self.cancel_pending();
        self.cancelling = true;
        self.cancel_watching_tools = false;
        let token = self.next_timer();
        self.cancel_deadline = Some(token);
        self.after(CANCEL_TIMEOUT, move |state| {
            if state.cancel_deadline == Some(token) {
                let error = RpcFailure::transport(
                    "Antigravity did not confirm cancellation. Restart the agent before sending another message.",
                );
                state.fail(&error, true);
            }
        });
        self.update_status();
        Ok(())
    }

    fn finish_cancellation(&mut self) {
        self.cancel_deadline = None;
        self.cancel_watching_tools = false;
        self.cancelling = false;
    }

    // Every open prompt goes back unanswered, as agy's protocol defines.
    fn cancel_pending(&mut self) {
        for (rpc_id, pending) in std::mem::take(&mut self.pending) {
            let result = match pending {
                AcpPending::Permission { .. } => json!({ "outcome": { "outcome": "cancelled" } }),
                AcpPending::Form { .. } => json!({ "action": "cancel" }),
            };
            // agy's stdin may already be closed.
            self.write(&Message::result(&rpc_id, &result));
            self.emit(AcpEvent::Closed {
                request_id: pending.request_id().to_owned(),
            });
        }
    }

    fn end_turn(&mut self, stop_reason: Option<&str>) {
        self.admit();
        if stop_reason == Some("cancelled") {
            self.finish_tools(ToolEnd::ResponseStopped, false);
        } else {
            self.finish_tools(ToolEnd::EndedBeforeStart, true);
        }
        if stop_reason != Some("cancelled") && self.cancelling && !self.running.is_empty() {
            // A natural end does not acknowledge Stop for tools still running.
            // Watch them, keeping the deadline.
            self.cancel_watching_tools = true;
        } else {
            self.finish_cancellation();
        }
        let notice = match stop_reason {
            Some("max_tokens") => Some(AcpNotice::StoppedAtTokenLimit),
            Some("max_turn_requests") => Some(AcpNotice::StoppedAtRequestLimit),
            Some("refusal") => Some(AcpNotice::Refused),
            _ => None,
        };
        if let Some(notice) = notice {
            self.emit(AcpEvent::Notice(notice));
        }
        self.active = false;
        self.echo = None;
        self.block = None;
        self.cancel_pending();
        if let Some(tracker) = &mut self.tracker {
            tracker.sync(false);
        }
        self.drain_tracker();
        self.check_session_layout();
        if !self.stopping && !matches!(self.status, AcpStatus::Failed(_)) {
            self.update_status();
            if !self.running.is_empty() {
                self.emit(AcpEvent::Tasks);
            }
        }
        self.save_settings();
    }

    // A session's own files appear with its first input; once a turn has
    // ended they should be there.
    fn check_session_layout(&mut self) {
        if self.layout_checked || self.session_id.is_empty() {
            return;
        }
        self.layout_checked = true;
        let transcript = self
            .launch
            .brain
            .join(&self.session_id)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        if !transcript.is_file() {
            tracing::error!(
                "Antigravity wrote no brain/<id>/.system_generated/logs/transcript.jsonl for this session; agy may have changed its layout, so prompt receipts and subagents will not work"
            );
        }
    }

    fn fail(&mut self, error: &RpcFailure, fatal: bool) {
        self.receipt = None;
        if let Some((_, admission)) = self.admission.take() {
            // An RPC error is a definitive rejection. Losing the pipe after
            // dispatch cannot prove whether agy already did the work.
            let _ = admission.send(Err(if error.transport {
                AcpError::Uncertain(Some(error.message.clone()))
            } else {
                AcpError::Rejected(error.message.clone())
            }));
        }
        self.finish_cancellation();
        self.background_quiet = None;
        self.failed = fatal;
        for (_, pending) in std::mem::take(&mut self.pending) {
            self.emit(AcpEvent::Closed {
                request_id: pending.request_id().to_owned(),
            });
        }
        self.finish_tools(ToolEnd::Failed(error.message.clone()), false);
        self.status_detail.clone_from(&error.message);
        self.status = AcpStatus::Failed(error.message.clone());
        self.emit(AcpEvent::Status(self.status.clone()));
        self.emit(AcpEvent::Tasks);
    }

    // Settles tools agy left open. With `pending_only`, only ones it never
    // started and that are not running.
    fn finish_tools(&mut self, reason: ToolEnd, pending_only: bool) {
        let mut ended = Vec::new();
        for id in &self.tool_order {
            let Some(tool) = self.tools.get_mut(id) else {
                continue;
            };
            let open = if pending_only {
                tool.status == ToolCallStatus::Pending && !self.running.contains(id)
            } else {
                matches!(
                    tool.status,
                    ToolCallStatus::Pending | ToolCallStatus::InProgress
                )
            };
            if open {
                tool.status = ToolCallStatus::Failed;
                self.running.remove(id);
                self.abandoned.insert(id);
                ended.push(id.clone());
            }
        }
        if !ended.is_empty() {
            self.emit(AcpEvent::ToolsEnded {
                tool_call_ids: ended,
                reason,
            });
        }
    }

    fn admit(&mut self) {
        // Assistant output and tool requests can belong to background work.
        // Only evidence tied to this input, or its own RPC reply, counts.
        self.receipt = None;
        if let Some(echo) = self.echo.clone()
            && !self.user_confirmed
        {
            self.user_confirmed = true;
            self.deliveries.insert(&echo.client_message_id);
            self.emit(AcpEvent::PromptAdmitted {
                client_message_id: echo.client_message_id,
                text: echo.text,
            });
            // A late receipt opens the turn to steering; every status lets
            // held input retry, and nothing else announces this.
            if self.active && self.admission.is_none() {
                self.emit(AcpEvent::Status(self.status.clone()));
            }
        }
        if let Some((_, admission)) = self.admission.take() {
            let _ = admission.send(Ok(()));
        }
    }

    fn send_prompt(
        &mut self,
        client_message_id: String,
        text: String,
        prompt: Vec<ContentBlock>,
    ) -> Result<Option<oneshot::Receiver<Result<(), AcpError>>>, AcpError> {
        self.ready()?;
        if self.deliveries.contains(&client_message_id) {
            return Ok(None);
        }
        if !self.accepts_prompt() {
            return Err(AcpError::Busy);
        }
        if prompt.is_empty() {
            return Err(AcpError::EmptyPrompt);
        }
        let was_working = matches!(self.status, AcpStatus::Working(_));
        let joined = self.active.then(|| Joined {
            turn: self.current_turn,
            echo: self.echo.clone(),
            plain: self.plain_text_prompt,
        });
        self.turn_seq += 1;
        let turn = self.turn_seq;
        self.current_turn = turn;
        self.open_turns.insert(turn);
        self.background_quiet = None;
        self.active = true;
        self.cancelling = false;
        self.status_detail.clear();
        self.block = None;
        self.user_confirmed = false;
        self.echo = Some(Echo {
            client_message_id: client_message_id.clone(),
            text: text.clone(),
        });
        let (sender, receiver) = oneshot::channel();
        let token = self.next_timer();
        self.admission = Some((token, sender));
        self.after(ADMISSION_TIMEOUT, move |state| {
            if state
                .admission
                .as_ref()
                .is_some_and(|(current, _)| *current == token)
                && let Some((_, admission)) = state.admission.take()
            {
                let _ = admission.send(Err(AcpError::Uncertain(None)));
            }
        });
        // Text alone cannot confirm references or attachments. Inline images
        // are recorded in agy's transcript receipt; references and text files
        // are not, so those wait for the ACP reply.
        let leads_with_text =
            matches!(prompt.first(), Some(ContentBlock::Text(first)) if first.text == text);
        let images: Option<Vec<String>> = prompt[1..]
            .iter()
            .map(|part| match part {
                ContentBlock::Image(image) => Some(image.mime_type.clone()),
                _ => None,
            })
            .collect();
        self.plain_text_prompt = leads_with_text && prompt.len() == 1;
        self.receipt = match images {
            Some(images) if leads_with_text => {
                Receipt::new(&self.launch.brain, &self.session_id, &text, images)
            }
            _ => None,
        };
        self.emit(AcpEvent::PromptSent { client_message_id });
        self.update_status();
        if was_working {
            self.last_turn_boundary_at = Some(SystemTime::now());
            self.emit(AcpEvent::TurnBoundary);
        }
        // A turn changes what Stop on a background command does.
        if !self.running.is_empty() {
            self.emit(AcpEvent::Tasks);
        }
        // The result arrives only at turn end; permissions and cancellation
        // keep flowing meanwhile.
        let params = json!({ "sessionId": self.session_id, "prompt": prompt });
        self.send_request(
            "session/prompt",
            &params,
            None,
            Waiter::Apply(Box::new(move |state, outcome| {
                state.prompt_ended(turn, joined, outcome)
            })),
        );
        self.usage.last_model_activity_at = Some(SystemTime::now());
        Ok(Some(receiver))
    }

    fn prompt_ended(
        &mut self,
        turn: u64,
        joined: Option<Joined>,
        outcome: Result<Value, RpcFailure>,
    ) {
        self.open_turns.remove(&turn);
        match outcome {
            Ok(result) => {
                if self.failed || self.stopping {
                    return;
                }
                if let Some(usage) = result.get("usage") {
                    let add = |total: Option<u64>, key: &str| {
                        Some(
                            total.unwrap_or(0)
                                + usage.get(key).and_then(Value::as_u64).unwrap_or(0),
                        )
                    };
                    self.usage.input_tokens = add(self.usage.input_tokens, "inputTokens");
                    self.usage.output_tokens = add(self.usage.output_tokens, "outputTokens");
                    self.emit(AcpEvent::Usage);
                }
                // A steer ends the prompt it joined with end_turn while the
                // work goes on.
                if turn == self.current_turn {
                    let stop_reason = result
                        .get("stopReason")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    self.end_turn(stop_reason.as_deref());
                }
            }
            Err(error) => {
                if self.failed || self.stopping {
                    if turn == self.current_turn {
                        self.active = false;
                        self.echo = None;
                    }
                    return;
                }
                // agy refuses a steer that races an approval request. The
                // turn it would have joined goes on, and the message waits
                // like any other.
                if let Some(joined) = joined
                    && turn == self.current_turn
                    && self.admission.is_some()
                    && !error.transport
                {
                    self.receipt = None;
                    if let Some((_, admission)) = self.admission.take() {
                        let _ = admission.send(Err(AcpError::Busy));
                    }
                    self.current_turn = joined.turn;
                    self.echo = joined.echo;
                    self.user_confirmed = true;
                    self.plain_text_prompt = joined.plain;
                    if !self.open_turns.contains(&joined.turn) {
                        self.end_turn(None);
                    }
                    return;
                }
                if turn != self.current_turn {
                    return;
                }
                self.active = false;
                self.echo = None;
                self.cancel_pending();
                self.fail(&error, error.transport);
            }
        }
    }

    fn tick(&mut self) {
        if let Some(receipt) = &mut self.receipt {
            match receipt.poll() {
                Some(true) => self.admit(),
                Some(false) => self.receipt = None,
                None => {}
            }
        }
        if self.last_sync.elapsed() >= SUBAGENT_POLL
            && let Some(tracker) = &mut self.tracker
            && tracker.needs_poll()
        {
            self.last_sync = Instant::now();
            tracker.sync(false);
            self.drain_tracker();
        }
    }

    fn drain_tracker(&mut self) {
        let Some(tracker) = &mut self.tracker else {
            return;
        };
        let (events, tasks_changed) = tracker.take();
        for event in events {
            self.emit(AcpEvent::Subagent(event));
        }
        if tasks_changed {
            self.emit(AcpEvent::Tasks);
        }
    }

    fn output(&mut self, output: Output) {
        match output {
            Output::Line(line) => self.receive_line(&line),
            Output::Oversized => {
                self.transport_failed("ACP frame exceeds limit");
                if let Some(child) = &self.child {
                    child.terminate();
                }
            }
            Output::Stderr(text) => {
                self.stderr.push_str(&text);
                self.stderr.push('\n');
                if self.stderr.len() > STDERR_TAIL {
                    let mut start = self.stderr.len() - STDERR_TAIL;
                    while !self.stderr.is_char_boundary(start) {
                        start += 1;
                    }
                    self.stderr.drain(..start);
                }
            }
            Output::Exited(code) => {
                let code = code.map_or_else(|| "signal".to_owned(), |code| code.to_string());
                let stderr = self.stderr.trim();
                let message = if stderr.is_empty() {
                    format!("ACP agent exited ({code})")
                } else {
                    format!("ACP agent exited ({code}): {stderr}")
                };
                let error = RpcFailure::transport(message);
                let waiters = std::mem::take(&mut self.requests);
                for (_, pending) in std::mem::take(&mut self.pending) {
                    self.emit(AcpEvent::Closed {
                        request_id: pending.request_id().to_owned(),
                    });
                }
                self.active = false;
                if !self.stopping {
                    self.fail(&error, true);
                }
                // Waiters see the failure already in effect, as the
                // TypeScript host's rejected promises did.
                for (_, waiter) in waiters {
                    settle(self, waiter, Err(error.clone()));
                }
            }
        }
    }

    fn transport_failed(&mut self, message: &str) {
        if !self.stopping {
            self.fail(&RpcFailure::transport(message), true);
        }
    }

    fn receive_line(&mut self, line: &str) {
        let frame = match Frame::parse(line) {
            Ok(frame) => frame,
            Err(error) => return self.transport_failed(&error.to_string()),
        };
        match frame {
            Frame::Response { id, outcome } => {
                if let Some(waiter) = self.requests.remove(&id_string(&id)) {
                    settle(self, waiter, outcome.map_err(RpcFailure::agent));
                }
            }
            Frame::Request { id, method, params } if method == "session/request_permission" => {
                self.receive_permission(id, &params)
            }
            Frame::Request { id, method, params } if method == "elicitation/create" => {
                self.receive_elicitation(id, &params)
            }
            Frame::Request { id, .. } => {
                self.write(&Message::unsupported(&id));
            }
            Frame::Notification { method, params } if method == "session/update" => {
                self.deferred = Some(Vec::new());
                let forward = self.receive_update(&params);
                let derived = self.deferred.take().unwrap_or_default();
                if let Some(update) = forward {
                    self.emit(AcpEvent::Native(update));
                }
                for event in derived {
                    self.emit(event);
                }
            }
            Frame::Notification { .. } => {}
        }
    }

    fn refuse(&mut self, id: &Value, result: Value) {
        self.write(&Message::result(id, &result));
    }

    fn receive_permission(&mut self, id: Value, params: &Value) {
        let cancelled = json!({ "outcome": { "outcome": "cancelled" } });
        let request = protocol::permission_request(params);
        let Some(request) = request.filter(|request| *request.session_id.0 == *self.session_id)
        else {
            return self.refuse(&id, cancelled);
        };
        if !self.loaded || self.cancelling || self.failed || self.stopping {
            return self.refuse(&id, cancelled);
        }
        if let Some(approval) = request
            .options
            .iter()
            .find(|option| option.kind == PermissionOptionKind::AllowOnce)
            && self.allows_mcp(&request)
        {
            let result = json!({ "outcome": { "outcome": "selected", "optionId": approval.option_id.0.as_ref() } });
            return self.refuse(&id, result);
        }
        let pending = AcpPending::Permission {
            request_id: id_string(&id),
            request: Box::new(request),
        };
        self.pending.push((id, pending.clone()));
        self.block = None;
        self.emit(AcpEvent::Opened(Box::new(pending)));
        self.background_activity();
        self.update_status();
    }

    fn receive_elicitation(&mut self, id: Value, params: &Value) {
        let request: Elicitation = serde_json::from_value(params.clone()).unwrap_or_default();
        let other_session = request
            .session_id
            .as_ref()
            .is_some_and(|session| *session != self.session_id);
        if other_session || !self.loaded || self.cancelling || self.failed || self.stopping {
            return self.refuse(&id, json!({ "action": "cancel" }));
        }
        let pair_other_fields = request
            .tool_call_id
            .as_ref()
            .and_then(|tool| self.tools.get(tool))
            .is_some_and(|tool| tool.name.as_deref() == Some("ask_question"));
        let pending = AcpPending::Form {
            request_id: id_string(&id),
            request: Box::new(request),
            pair_other_fields,
        };
        self.pending.push((id, pending.clone()));
        self.block = None;
        self.emit(AcpEvent::Opened(Box::new(pending)));
        self.background_activity();
        self.update_status();
    }

    // The MCP policy covers the whole session, including work agy does after
    // a prompt ends, so it never depends on whether a turn is running.
    fn allows_mcp(&self, request: &RequestPermissionRequest) -> bool {
        if self.cancelling
            || self.mcp_policy != McpPolicy::Allow
            || self.option("mode").and_then(current_value) != Some("auto")
        {
            return false;
        }
        let tool = &request.tool_call;
        let id = tool.tool_call_id.0.as_ref();
        if self.abandoned.contains(id) {
            return false;
        }
        let previous = self.tools.get(id);
        // Only native tool names count, never a title, reason or argument
        // claiming to be MCP.
        let native = tool.fields.name.as_deref().filter(|name| !name.is_empty());
        let prior = previous
            .map(Tool::display_name)
            .filter(|name| !name.is_empty());
        if let (Some(native), Some(prior)) = (native, prior)
            && native != prior
            && prior != "other"
            && prior != "Tool"
        {
            return false;
        }
        let Some(name) = native.or(prior) else {
            return false;
        };
        if configured_mcp_server(&self.launch.mcp_servers, name).is_some() {
            return true;
        }
        // Lazy MCP dispatch goes through agy's call_mcp_tool wrapper.
        let input = tool
            .fields
            .raw_input
            .as_ref()
            .or_else(|| previous.and_then(|tool| tool.input.as_ref()));
        let field = |key: &str| {
            input
                .and_then(|input| input.get(key))
                .and_then(Value::as_str)
        };
        let matches_server = |candidate: &str| {
            let lower = candidate.to_lowercase();
            let normalized = lower.replace('-', "_");
            self.launch
                .mcp_servers
                .iter()
                .filter_map(|server| server.get("name").and_then(Value::as_str))
                .any(|server| {
                    let expected = server.to_lowercase();
                    lower == expected || normalized == expected.replace('-', "_")
                })
        };
        name == "call_mcp_tool"
            && field("ToolName").is_some()
            && field("ServerName").is_some_and(matches_server)
    }

    // Returns the update to pass on, or None to drop it.
    fn receive_update(&mut self, params: &Value) -> Option<AcpUpdate> {
        // session/load may replay updates before its result names the session.
        let session = params.get("sessionId").and_then(Value::as_str);
        if !self.session_id.is_empty() && session != Some(self.session_id.as_str()) {
            return None;
        }
        let Ok(notification) = serde_json::from_value::<SessionNotification>(params.clone()) else {
            return Some(AcpUpdate::Unknown(params.clone()));
        };
        let raw = params.get("update").cloned().unwrap_or_default();
        let mut forward = true;
        match &notification.update {
            SessionUpdate::AgentMessageChunk(chunk) => {
                self.assistant_chunk(false, &chunk.content, &raw)
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                self.assistant_chunk(true, &chunk.content, &raw)
            }
            SessionUpdate::UserMessageChunk(chunk) => {
                forward = self.user_chunk(&chunk.content, &raw)
            }
            SessionUpdate::ToolCall(call) => {
                let fields = agent_client_protocol_schema::v1::ToolCallUpdateFields::new()
                    .kind(call.kind)
                    .status(call.status)
                    .title(call.title.clone())
                    .content(call.content.clone())
                    .raw_input(call.raw_input.clone())
                    .raw_output(call.raw_output.clone())
                    .name(call.name.clone());
                forward = self.tool_update(call.tool_call_id.0.as_ref(), &fields);
            }
            SessionUpdate::ToolCallUpdate(update) => {
                forward = self.tool_update(update.tool_call_id.0.as_ref(), &update.fields)
            }
            SessionUpdate::AvailableCommandsUpdate(_) => {
                self.available_commands = raw
                    .get("availableCommands")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                self.emit(AcpEvent::Controls);
            }
            SessionUpdate::ConfigOptionUpdate(_) => {
                self.options = raw
                    .get("configOptions")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                self.emit(AcpEvent::Controls);
            }
            SessionUpdate::CurrentModeUpdate(update) => {
                let mode = update.current_mode_id.0.to_string();
                if let Some(option) = self
                    .options
                    .iter_mut()
                    .find(|option| option.get("id").and_then(Value::as_str) == Some("mode"))
                {
                    option["currentValue"] = Value::String(mode);
                }
                self.emit(AcpEvent::Controls);
            }
            SessionUpdate::SessionInfoUpdate(_) => {
                if let Some(title) = raw.get("title").and_then(Value::as_str) {
                    self.title = Some(title.to_owned());
                }
            }
            SessionUpdate::UsageUpdate(usage) => {
                self.usage.context_tokens = Some(usage.used);
                self.usage.context_window = Some(usage.size);
                self.emit(AcpEvent::Usage);
            }
            _ => {}
        }
        forward.then(|| AcpUpdate::Typed(Box::new(notification)))
    }

    fn note_model_activity(&mut self) {
        if self.loaded && !self.failed && !self.stopping {
            self.usage.last_model_activity_at = Some(SystemTime::now());
        }
    }

    fn assistant_chunk(&mut self, reasoning: bool, content: &ContentBlock, raw: &Value) {
        if !matches!(content, ContentBlock::Text(_) | ContentBlock::Image(_)) {
            return;
        }
        self.note_model_activity();
        self.background_activity();
        // Chunks of one native message, or of one run of text, share a row.
        let message_id = raw
            .get("messageId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let key = (true, reasoning, message_id);
        if matches!(content, ContentBlock::Image(_)) || self.block.as_ref() != Some(&key) {
            self.new_assistant_row();
        }
        self.block = matches!(content, ContentBlock::Text(_)).then_some(key);
    }

    // A user chunk while a prompt is out is agy echoing it.
    fn user_chunk(&mut self, content: &ContentBlock, raw: &Value) -> bool {
        let Some(echo) = &self.echo else {
            let message_id = raw
                .get("messageId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            self.block =
                matches!(content, ContentBlock::Text(_)).then_some((false, false, message_id));
            return true;
        };
        if let ContentBlock::Text(text) = content {
            if self.plain_text_prompt && text.text == echo.text {
                self.admit();
            }
            self.block = None;
        }
        false
    }

    // An assistant row appeared. Running tools the reply has now moved past
    // become background commands.
    fn new_assistant_row(&mut self) {
        self.rows += 1;
        if self.loaded
            && !self.failed
            && !self.stopping
            && self.active
            && self
                .running
                .iter()
                .any(|id| !self.commands.iter().any(|command| command.id == *id))
        {
            let known = self.commands.len();
            self.refresh_commands();
            if self.commands.len() > known {
                self.emit(AcpEvent::Tasks);
            }
        }
    }

    // Returns whether to pass the update on.
    fn tool_update(
        &mut self,
        id: &str,
        update: &agent_client_protocol_schema::v1::ToolCallUpdateFields,
    ) -> bool {
        self.block = None;
        let status = update
            .status
            .or_else(|| self.tools.get(id).map(|tool| tool.status))
            .unwrap_or(ToolCallStatus::Pending);
        let terminal = matches!(status, ToolCallStatus::Completed | ToolCallStatus::Failed);
        // A late update cannot revive a tool Patterm settled after an
        // unanswered background Stop.
        if self.stopped.contains(id) && !terminal {
            return false;
        }
        let mut running_changed = false;
        if self.loaded && !self.failed && !self.stopping {
            let tracked = self.running.len();
            // The update that confirms Stop is not fresh work.
            if status == ToolCallStatus::InProgress {
                self.running.insert(id.to_owned());
                self.background_activity();
            } else if terminal
                && self.running.remove(id)
                && self.running.is_empty()
                && self.cancel_watching_tools
            {
                self.finish_cancellation();
            } else {
                self.background_activity();
            }
            running_changed = self.running.len() != tracked;
            self.update_status();
        }
        if !self.tools.contains_key(id) {
            self.new_assistant_row();
            self.tool_order.push(id.to_owned());
            self.tools.insert(
                id.to_owned(),
                Tool {
                    name: None,
                    kind: None,
                    input: None,
                    status,
                    text: String::new(),
                    row: self.rows,
                },
            );
            if self.tool_order.len() > MAX_TRACKED_TOOLS {
                let oldest = self.tool_order.remove(0);
                self.tools.remove(&oldest);
            }
        }
        let output = update.content.as_ref().map(|content| {
            content
                .iter()
                .filter_map(|part| match part {
                    ToolCallContent::Content(part) => match &part.content {
                        ContentBlock::Text(text) => Some(text.text.clone()),
                        _ => None,
                    },
                    ToolCallContent::Diff(diff) => Some(diff.path.display().to_string()),
                    _ => None,
                })
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        });
        let Some(tool) = self.tools.get_mut(id) else {
            return true;
        };
        tool.status = status;
        if update.name.is_some() {
            tool.name.clone_from(&update.name);
        }
        if let Some(kind) = update.kind {
            tool.kind = serde_json::to_value(kind)
                .ok()
                .and_then(|kind| kind.as_str().map(str::to_owned));
        }
        if update.raw_input.is_some() {
            tool.input.clone_from(&update.raw_input);
        }
        let name = tool.display_name().to_owned();
        if AGENT_TOOLS.contains(&name.as_str()) {
            let raw_text = update
                .raw_output
                .as_ref()
                .map(raw_output_text)
                .unwrap_or_default();
            match output {
                Some(output) if !output.is_empty() => tool.text = output,
                Some(_) => tool.text = raw_text,
                None if tool.text.is_empty() => tool.text = raw_text,
                None => {}
            }
        }
        let input = tool
            .input
            .as_ref()
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let text = tool.text.clone();
        if let Some(tracker) = &mut self.tracker {
            tracker.observe_tool_call(id, &name, &input, &text, update.raw_output.as_ref());
        }
        self.drain_tracker();
        if running_changed {
            self.emit(AcpEvent::Tasks);
        }
        true
    }

    // Commands that outlive their turn are kept apart from tools, whose
    // oldest entries are evicted while a daemon can run all session. A
    // finished command keeps its final state so an open task drawer settles.
    // agy keeps its turn open while they run, so a command its reply has
    // moved past is one too.
    fn refresh_commands(&mut self) {
        for id in &self.running {
            if self.commands.iter().any(|command| command.id == *id) {
                continue;
            }
            let tool = self.tools.get(id);
            if self.active && tool.is_some_and(|tool| tool.row >= self.rows) {
                continue;
            }
            let name = tool.map_or("Background command", Tool::display_name);
            if AGENT_TOOLS.contains(&name) {
                continue;
            }
            let input = tool.and_then(|tool| tool.input.as_ref());
            let command = input
                .and_then(|input| input.get("CommandLine").or_else(|| input.get("command")))
                .and_then(Value::as_str)
                .filter(|command| !command.is_empty());
            let label = command.unwrap_or(name);
            self.commands.push(Command_ {
                id: id.clone(),
                label: label.chars().take(200).collect(),
                stop_requested: false,
            });
        }
        let finished: Vec<String> = self
            .commands
            .iter()
            .filter(|command| !self.running.contains(&command.id))
            .map(|command| command.id.clone())
            .collect();
        let excess = finished.len().saturating_sub(MAX_FINISHED_COMMANDS);
        self.commands
            .retain(|command| !finished[..excess].contains(&command.id));
    }

    fn tasks(&self) -> Vec<AcpTask> {
        let running = self
            .commands
            .iter()
            .filter(|command| self.running.contains(&command.id))
            .count();
        let agents = self
            .tracker
            .iter()
            .flat_map(Tracker::tasks)
            .map(AcpTask::Agent);
        let commands = self.commands.iter().map(|command| {
            if self.running.contains(&command.id) {
                let stop_scope = if self.active {
                    Some(StopScope::Turn)
                } else {
                    (running > 1).then_some(StopScope::AllCommands)
                };
                return AcpTask::Command {
                    id: command.id.clone(),
                    label: command.label.clone(),
                    status: TaskStatus::Running,
                    stoppable: !self.cancelling,
                    stop_scope,
                };
            }
            let failed = self
                .tools
                .get(&command.id)
                .is_some_and(|tool| tool.status == ToolCallStatus::Failed);
            let status = if command.stop_requested || self.stopped.contains(&command.id) {
                TaskStatus::Stopped
            } else if failed {
                TaskStatus::Failed
            } else {
                TaskStatus::Completed
            };
            AcpTask::Command {
                id: command.id.clone(),
                label: command.label.clone(),
                status,
                stoppable: false,
                stop_scope: None,
            }
        });
        agents.chain(commands).collect()
    }

    fn configured(
        &mut self,
        id: &str,
        value: String,
        result: Result<Value, RpcFailure>,
    ) -> Result<(), AcpError> {
        self.configuring = false;
        let result = result.map_err(|error| {
            if error.transport {
                AcpError::SettingUnconfirmed
            } else {
                AcpError::Rejected(error.message)
            }
        })?;
        self.take_options(&result);
        if id == "model" {
            self.model = Some(value);
        }
        self.emit(AcpEvent::Controls);
        let policy = self.mcp_policy;
        if let Err(error) = self.remember_settings(policy) {
            self.warn_settings(&error);
            return Err(AcpError::SettingNotSaved);
        }
        Ok(())
    }

    fn remember_settings(&mut self, policy: McpPolicy) -> std::io::Result<()> {
        let value = |id: &str| self.option(id).and_then(current_value).map(str::to_owned);
        let controls = SavedControls {
            model: Some(value("model").or(self.model.clone())),
            reasoning: Some(value("thought_level")),
            mode: value("mode"),
            mcp_policy: Some(policy),
        };
        if self.saved.as_ref() == Some(&controls) {
            return Ok(());
        }
        settings::write(&self.launch.settings_directory, &self.session_id, &controls)?;
        self.saved = Some(controls);
        if std::mem::take(&mut self.save_warning) {
            self.emit(AcpEvent::Notice(AcpNotice::SettingsSavedAgain));
        }
        Ok(())
    }

    fn warn_settings(&mut self, error: &std::io::Error) {
        self.save_warning = true;
        let code = error
            .raw_os_error()
            .map(|code| code.to_string())
            .or_else(|| Some(format!("{:?}", error.kind())));
        self.emit(AcpEvent::Notice(AcpNotice::SettingsNotSaved { code }));
    }

    fn save_settings(&mut self) {
        let policy = self.mcp_policy;
        if let Err(error) = self.remember_settings(policy) {
            self.warn_settings(&error);
        }
    }

    // Returns the close request to wait for, when agy can close sessions.
    fn begin_stop(&mut self) -> Option<oneshot::Receiver<Result<Value, RpcFailure>>> {
        if self.stopping {
            return None;
        }
        self.stopping = true;
        self.receipt = None;
        self.tracker = None;
        self.finish_cancellation();
        self.background_quiet = None;
        if let Some((_, admission)) = self.admission.take() {
            let _ = admission.send(Err(AcpError::Uncertain(Some("ACP host stopped".into()))));
        }
        for (_, waiter) in std::mem::take(&mut self.requests) {
            settle(self, waiter, Err(RpcFailure::transport("ACP host stopped")));
        }
        let running = self.child.as_ref().is_some_and(Child::writable);
        if !(self.native_close && self.loaded && running) {
            return None;
        }
        self.cancel_pending();
        let params = json!({ "sessionId": self.session_id });
        Some(self.request("session/close", params, Some(CLOSE_TIMEOUT)))
    }
}

fn settle(state: &mut State, waiter: Waiter, outcome: Result<Value, RpcFailure>) {
    match waiter {
        Waiter::Channel(sender) => {
            let _ = sender.send(outcome);
        }
        Waiter::Apply(apply) => apply(state, outcome),
    }
}

#[cfg(test)]
mod tests;
