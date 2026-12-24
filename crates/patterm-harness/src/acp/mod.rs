//! Drives Antigravity's `agy acp` over ACP, as `AcpIntegratedHost.ts` does.
//!
//! ACP is a native CLI transport, not a model API. Patterm advertises no
//! filesystem or terminal capabilities: the agent owns its tools and sandbox.

pub mod projection;
mod protocol;
mod receipt;
mod rpc;
mod settings;
mod start;
mod subagents;
mod turn;
mod updates;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

pub use agent_client_protocol_schema::v1::ContentBlock;
use agent_client_protocol_schema::v1::{
    PermissionOptionKind, RequestPermissionRequest, SessionNotification, SessionUpdate,
    ToolCallContent, ToolCallStatus, ToolKind,
};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

pub use protocol::{AcpUpdate, Elicitation};
pub use settings::{McpPolicy, SavedControls};
pub use subagents::{AgentTask, SubagentDetail, SubagentEvent, SubagentStep, TaskStatus};

use crate::ndjson::{Child, Output};
use crate::{BoundedSet, Capture, Delivery, Event, FormAction, PermissionReply, lock};
use protocol::{Frame, Message};
use receipt::Receipt;
use rpc::{id_string, settle};
use start::{current_value, open_session, option_values};
use subagents::Tracker;
#[cfg(test)]
use updates::{configured_mcp_server, raw_output_text};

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
    /// Where per-native-session controls are saved, `harness/acp/settings/`,
    /// stable across Patterm sessions.
    pub settings_directory: PathBuf,
    /// agy's private session store, `~/.gemini/antigravity-cli/brain`.
    pub brain: PathBuf,
    pub auto_approval_managed: bool,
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
    pub auto_approval_managed: bool,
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
    /// The agent process ended; no event follows. Its failure, if any, came
    /// as a status first.
    Exited,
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
    auto_approval_managed: bool,
    pending_auto_managed: Option<bool>,
    inflight_auto_managed: Option<bool>,
    auto_mode_syncing: bool,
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
        let mut command = patterm_platform::command::command(
            &launch.executable,
            launch.env.iter().map(|(key, value)| (key, value)),
        );
        command.arg("acp").current_dir(&launch.cwd);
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
                auto_approval_managed: launch.auto_approval_managed,
                pending_auto_managed: None,
                inflight_auto_managed: None,
                auto_mode_syncing: false,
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
                    if state.auto_approval_managed {
                        return Err(AcpError::UnknownSetting);
                    }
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
                AcpSetting::Option { id, value } => {
                    if state.auto_approval_managed
                        && id == "mode"
                        && matches!(value.as_str(), "auto" | "accept-edits")
                    {
                        return Err(AcpError::UnknownValue);
                    }
                    (id, value)
                }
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

    /// Toggles Patterm Auto mode on a live ACP session. Immediately disables
    /// `allows_mcp()` short-circuiting when enabled; awaits native `mode`
    /// confirmation if idle (`Ok(true)` on confirmation, `Err` if rejected or
    /// timed out), or queues it until idle if busy/configuring (`Ok(false)`).
    /// Reversing a queued toggle while busy back to the already-confirmed state
    /// cancels the pending change and returns `Ok(true)` immediately. Never
    /// mutates `auto_approval_managed` or overwrites saved `mode`/`mcp_policy`
    /// until native confirmation succeeds.
    pub async fn set_auto_approval_managed(&self, enabled: bool) -> Result<bool, AcpError> {
        let receiver = {
            let mut state = lock(&self.state);
            if state.failed || state.stopping {
                state.ready()?;
            }
            if !state.loaded {
                state.pending_auto_managed = Some(enabled);
                return Ok(false);
            }
            if state.configuring {
                state.pending_auto_managed = Some(enabled);
                state.update_status();
                return Ok(false);
            }
            if state.busy() {
                if state.auto_approval_managed == enabled {
                    state.pending_auto_managed = None;
                    return Ok(true);
                }
                state.pending_auto_managed = Some(enabled);
                return Ok(false);
            }
            state.pending_auto_managed = None;
            if !enabled && !state.auto_approval_managed {
                return Ok(true);
            }
            let (sender, receiver) = oneshot::channel();
            state.sync_auto_mode_to(enabled, Some(sender));
            receiver
        };
        receiver.await.unwrap_or(Err(AcpError::SettingUnconfirmed))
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
                auto_approval_managed: self.auto_approval_managed,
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

pub(crate) fn tool_kind_str(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Read => "read",
        ToolKind::Edit => "edit",
        ToolKind::Delete => "delete",
        ToolKind::Move => "move",
        ToolKind::Search => "search",
        ToolKind::Execute => "execute",
        ToolKind::Think => "think",
        ToolKind::Fetch => "fetch",
        ToolKind::SwitchMode => "switch_mode",
        ToolKind::Other => "other",
        _ => "other",
    }
}

pub(crate) fn tool_status_str(status: ToolCallStatus) -> &'static str {
    match status {
        ToolCallStatus::Pending => "pending",
        ToolCallStatus::InProgress => "in_progress",
        ToolCallStatus::Completed => "completed",
        ToolCallStatus::Failed => "failed",
        _ => "pending",
    }
}

#[cfg(test)]
mod tests;
