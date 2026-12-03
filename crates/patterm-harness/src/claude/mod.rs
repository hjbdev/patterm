//! Drives `claude -p` in stream-json mode, as `ClaudeIntegratedHost.ts` does.

mod protocol;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime};

use serde_json::{Map, Value, json};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

pub use protocol::*;

use crate::ndjson::{Child, Output};
use crate::{
    BoundedSet, Capture, Delivery, Event, FormAction, PermissionReply, lock, write_private,
};

const INITIALIZE_REQUEST_ID: &str = "patterm_initialize";
const SETTINGS_REQUEST_ID: &str = "patterm_settings";
const TITLE_TIMEOUT: Duration = Duration::from_secs(8);
const TASK_LIMIT: usize = 20;
// Claude never sends a line this long; one would be a runaway tool result.
const MAX_LINE: usize = 64 * 1024 * 1024;

/// Everything the caller decides about a Claude launch. The caller writes the
/// MCP config and any settings file; the driver writes only the context file
/// and the memory hook file, and removes both when stopped.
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
    /// Where the context goes when it must stay out of argv.
    pub context_file: PathBuf,
    /// `--settings`, such as the memory prompt hook for the assistant and bots.
    pub settings: Option<PathBuf>,
    /// The file that hook takes; see [`ClaudeDriver::leave_memory`].
    pub memory_hook: Option<PathBuf>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub capture: Option<Capture>,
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
pub struct LimitReading {
    pub used_percent: f64,
    pub resets_at: Option<SystemTime>,
    /// Dates the reading, so an idle session's old quota cannot pass for new.
    pub observed_at: SystemTime,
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
    pub usage: ClaudeUsage,
    /// Native frame types Patterm does not handle, counted so protocol drift
    /// shows up instead of being silently dropped.
    pub unhandled: BTreeMap<String, u64>,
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
    #[error("Could not leave memory for Claude's prompt hook")]
    Memory(#[source] std::io::Error),
}

/// Where a prompt Patterm wrote stands, until Claude reports its fate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PromptFate {
    Written,
    Queued,
    Started,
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
    usage: ClaudeUsage,
    unhandled: BTreeMap<String, u64>,
    // The whole memory as of the last update, left for the hook again after
    // compaction, which may summarise earlier updates away.
    memory_snapshot: String,
    memory_refresh: bool,
}

impl ClaudeDriver {
    /// Starts the CLI. Events arrive on the returned channel until the driver
    /// is stopped; its only reader is the host that owns the driver, which
    /// must keep draining it.
    pub fn start(
        launch: ClaudeLaunch,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Event<ClaudeEvent>>), ClaudeError> {
        let (events, receiver) = mpsc::unbounded_channel();
        let state = Arc::new_cyclic(|weak| {
            Mutex::new(State {
                controls: ClaudeControls {
                    model: launch.model.clone().unwrap_or_else(|| "default".into()),
                    // Integrated sessions start in auto mode. Claude falls back
                    // to manual when the model or account lacks auto, so the
                    // mode shown is the one it reports.
                    mode: "auto".into(),
                    effort: launch.effort.clone(),
                    applied_effort: None,
                    models: Vec::new(),
                    commands: Vec::new(),
                    title: None,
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
                usage: ClaudeUsage::default(),
                unhandled: BTreeMap::new(),
                memory_snapshot: String::new(),
                memory_refresh: false,
            })
        });
        lock(&state).start_process(false)?;
        Ok((Self { state }, receiver))
    }

    pub fn snapshot(&self) -> ClaudeSnapshot {
        lock(&self.state).snapshot()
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
                state.control(ControlRequest::SetPermissionMode { mode: mode.clone() })?;
                state.controls.mode = mode;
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
        // Plan approval mirrors the TUI: approve with manual or auto-accepted
        // edits (a session mode change), or keep planning with feedback.
        let plan_mode = request
            .is_plan()
            .then_some(if reply == PermissionReply::Always {
                "acceptEdits"
            } else {
                "default"
            });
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

    /// Leaves memory for the next prompt's hook. `snapshot` is the whole
    /// memory, kept to leave again after compaction; `changes` are what to
    /// add now. A refresh that is due goes out whole instead.
    pub fn leave_memory(&self, snapshot: Option<String>, changes: &str) -> Result<(), ClaudeError> {
        let mut state = lock(&self.state);
        if let Some(snapshot) = snapshot {
            state.memory_snapshot = snapshot;
        }
        if state.memory_refresh {
            state.refresh_memory().map_err(ClaudeError::Memory)
        } else {
            state
                .leave_memory(changes, false)
                .map_err(ClaudeError::Memory)
        }
    }

    /// Ends the CLI and removes the files the driver wrote.
    pub fn stop(self) {
        lock(&self.state).stop();
    }
}

impl Drop for ClaudeDriver {
    fn drop(&mut self) {
        lock(&self.state).stop();
    }
}

impl State {
    fn start_process(&mut self, force_resume: bool) -> Result<(), ClaudeError> {
        let command = self.command(force_resume)?;
        // A new process starts with nothing of its predecessor's, even one
        // whose input closed but has not exited yet.
        self.forget_process();
        self.generation += 1;
        let generation = self.generation;
        let weak = self.weak.clone();
        let child = Child::spawn(
            command,
            false,
            MAX_LINE,
            self.launch.capture.as_ref(),
            move |output| {
                if let Some(state) = weak.upgrade() {
                    lock(&state).output(generation, output);
                }
            },
        );
        match child {
            Ok(child) => {
                self.child = Some(child);
                self.control_with_id(INITIALIZE_REQUEST_ID.into(), ControlRequest::Initialize)
            }
            Err(error) => {
                self.end_process(true, Some(format!("Claude Code could not start: {error}")));
                Err(ClaudeError::Spawn(error))
            }
        }
    }

    fn command(&self, force_resume: bool) -> Result<Command, ClaudeError> {
        let launch = &self.launch;
        let mut command = Command::new(&launch.executable);
        command
            .args([
                "-p",
                "--verbose",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--include-partial-messages",
                // User and project MCP servers load alongside Patterm's, as
                // in terminal mode.
                "--replay-user-messages",
                "--permission-prompts",
                "host",
                "--mcp-config",
            ])
            .arg(&launch.mcp_config)
            // Headless Claude registers AskUserQuestion, EnterPlanMode and
            // ExitPlanMode only when a permission prompt tool is named.
            .args(["--permission-prompt-tool", "stdio"]);
        // Context carrying a conversation handoff goes through an owner-only
        // file so private history never appears in process arguments; so
        // does any context on Windows, whose command line is capped.
        if cfg!(windows) || launch.context.contains("[Conversation handoff") {
            write_private(&launch.context_file, launch.context.as_bytes())
                .map_err(ClaudeError::Spawn)?;
            command
                .arg("--append-system-prompt-file")
                .arg(&launch.context_file);
        } else {
            command.args(["--append-system-prompt", &launch.context]);
        }
        if let Some(settings) = &launch.settings {
            command.arg("--settings").arg(settings);
        }
        command.args(["--permission-mode", &self.controls.mode]);
        if self.controls.model != "default" {
            command.args(["--model", &self.controls.model]);
        }
        if let Some(effort) = &self.controls.effort {
            command.args(["--effort", effort]);
        }
        let session = launch.session_id.to_string();
        command.args([
            if launch.resume || force_resume {
                "--resume"
            } else {
                "--session-id"
            },
            &session,
        ]);
        command
            .current_dir(&launch.cwd)
            .env_clear()
            .envs(launch.env.iter().map(|(key, value)| (key, value)));
        // Headless Claude leaves the Artifact tool out unless asked, though
        // terminal sessions have it; publishing must not open a browser on
        // the host. Session state events are the one signal for turns Claude
        // starts on its own.
        for (key, default) in [
            ("CLAUDE_CODE_ARTIFACT", "1"),
            ("CLAUDE_CODE_ARTIFACT_AUTO_OPEN", "0"),
            ("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "1"),
        ] {
            if !launch.env.iter().any(|(name, _)| name == key) {
                command.env(key, default);
            }
        }
        Ok(command)
    }

    fn output(&mut self, generation: u64, output: Output) {
        // Output can still drain after the exit; only a successor makes it stale.
        let current = generation == self.generation;
        match output {
            Output::Line(line) if current || self.child.is_none() => self.receive(&line),
            Output::Line(_) => {}
            Output::Oversized => tracing::warn!("skipped an oversized line from Claude"),
            Output::Stderr(text) => self.emit(ClaudeEvent::Stderr(text)),
            // A replaced process's late exit must not end its successor's turn.
            Output::Exited(code) if current && self.child.is_some() => {
                self.end_process(code != Some(0), None);
            }
            Output::Exited(_) => {}
        }
    }

    fn end_process(&mut self, failure: bool, detail: Option<String>) {
        self.child = None;
        self.failed = failure;
        self.forget_process();
        if !self.stopping {
            self.emit(ClaudeEvent::Exited { failure, detail });
        }
        self.update_status();
    }

    // Nothing outlives a CLI process: its turn, its prompts, what it
    // reported, its background tasks, and requests it can no longer receive
    // an answer for. A restart resumes the session afresh.
    fn forget_process(&mut self) {
        self.turn_active = false;
        self.interrupted = false;
        self.prompts.clear();
        self.lifecycle_reported = false;
        self.session_state = None;
        self.background_agent_level = None;
        for pending in std::mem::take(&mut self.pending) {
            self.emit(ClaudeEvent::Closed {
                request_id: pending.request_id().to_owned(),
            });
        }
        let mut changed = false;
        for task in self.tasks.iter_mut().filter(|task| task.stoppable) {
            task.status = "stopped".into();
            task.stoppable = false;
            changed = true;
        }
        if changed {
            self.emit(ClaudeEvent::Tasks);
        }
    }

    fn stop(&mut self) {
        if self.stopping {
            return;
        }
        self.stopping = true;
        self.title_requests.clear();
        if let Some(child) = &self.child {
            child.terminate();
        }
        for path in [
            Some(&self.launch.context_file),
            self.launch.memory_hook.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            let _ = std::fs::remove_file(path);
        }
    }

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

    fn write(&mut self, frame: &Outbound) -> Result<(), ClaudeError> {
        let line = serde_json::to_string(frame).map_err(|_| ClaudeError::NotRunning)?;
        match &self.child {
            Some(child) if child.writable() && child.send(line) => Ok(()),
            _ => Err(ClaudeError::NotRunning),
        }
    }

    fn control(&mut self, request: ControlRequest) -> Result<(), ClaudeError> {
        self.control_with_id(Uuid::new_v4().to_string(), request)
    }

    fn control_with_id(
        &mut self,
        request_id: String,
        request: ControlRequest,
    ) -> Result<(), ClaudeError> {
        self.write(&Outbound::ControlRequest {
            request_id,
            request,
        })
    }

    fn reply(&mut self, request_id: &str, response: ControlReply) -> Result<(), ClaudeError> {
        self.write(&Outbound::ControlResponse {
            response: ControlResponse::Success {
                request_id: request_id.to_owned(),
                response,
            },
        })
    }

    fn request_settings(&mut self) {
        let _ = self.control_with_id(SETTINGS_REQUEST_ID.into(), ControlRequest::GetSettings);
    }

    fn request_title(&mut self, description: &str) -> Option<oneshot::Receiver<Option<String>>> {
        let request_id = format!("patterm_title_{}", Uuid::new_v4());
        let request = ControlRequest::GenerateSessionTitle {
            description: description.to_owned(),
            persist: true,
        };
        self.control_with_id(request_id.clone(), request).ok()?;
        let (sender, receiver) = oneshot::channel();
        self.title_requests.insert(request_id.clone(), sender);
        let weak = self.weak.clone();
        tokio::spawn(async move {
            tokio::time::sleep(TITLE_TIMEOUT).await;
            if let Some(state) = weak.upgrade() {
                lock(&state).title_requests.remove(&request_id);
            }
        });
        Some(receiver)
    }

    fn find_pending(&self, request_id: &str) -> Option<&ClaudePending> {
        self.pending
            .iter()
            .find(|pending| pending.request_id() == request_id)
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
            tasks: self.background_tasks().cloned().collect(),
            usage: self.usage.clone(),
            unhandled: self.unhandled.clone(),
        }
    }

    fn receive(&mut self, line: &str) {
        let Ok(frame) = Inbound::parse(line) else {
            tracing::debug!("skipped a line from Claude that is not JSON");
            return;
        };
        self.deferred = Some(Vec::new());
        self.handle(&frame);
        let derived = self.deferred.take().unwrap_or_default();
        self.emit(ClaudeEvent::Native(Box::new(frame)));
        for event in derived {
            self.emit(event);
        }
    }

    fn handle(&mut self, frame: &Inbound) {
        let Inbound::Known(frame) = frame else {
            self.count_unhandled(frame.kind());
            return;
        };
        match frame {
            Frame::Assistant(assistant) => {
                self.acknowledge(assistant.user_message_uuid.as_deref());
                if assistant.parent_tool_use_id.is_none() {
                    let calls_tool =
                        assistant.message.content.iter().any(|block| {
                            matches!(block, ContentBlock::Known(Block::ToolUse { .. }))
                        });
                    if calls_tool {
                        self.mark_main_turn_running();
                    }
                    if let Some(usage) = &assistant.message.usage {
                        self.record_context(usage);
                    }
                }
            }
            Frame::User(user) => {
                // --replay-user-messages echoes an accepted client uuid. The
                // echo shows Claude read the prompt; a duplicate it drops gets
                // no lifecycle frame, only the echo and an idle report.
                self.acknowledge(user.uuid.as_deref());
                if let Some(fate) = user
                    .uuid
                    .as_ref()
                    .and_then(|uuid| self.prompts.get_mut(uuid))
                    && *fate == PromptFate::Written
                {
                    *fate = PromptFate::Queued;
                }
            }
            Frame::StreamEvent(stream) => {
                self.acknowledge(stream.user_message_uuid.as_deref());
                let starts = matches!(
                    stream.event,
                    StreamEvent::Known(StreamEventKind::MessageStart { .. })
                );
                if starts && stream.parent_tool_use_id.is_none() {
                    self.usage.last_model_activity_at = Some(SystemTime::now());
                    self.mark_main_turn_running();
                }
            }
            Frame::ControlResponse(response) => self.receive_response(&response.response),
            Frame::ControlRequest(request) => self.receive_control_request(request),
            Frame::ControlCancelRequest(cancel) => {
                if self.find_pending(&cancel.request_id).is_some() {
                    self.settle(&cancel.request_id);
                }
            }
            Frame::System(system) => self.receive_system(system),
            Frame::RateLimitEvent(event) => {
                self.record_rate_limit(&event.rate_limit_info);
                self.emit(ClaudeEvent::Usage);
            }
            Frame::CommandLifecycle(lifecycle) => self.receive_lifecycle(lifecycle),
            Frame::Result(result) => self.receive_result(result),
        }
    }

    fn receive_response(&mut self, response: &InboundResponse) {
        if let Some(waiter) = self.title_requests.remove(&response.request_id) {
            let title = response
                .success()
                .and_then(|body| body.get("title"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_owned);
            let _ = waiter.send(title);
        } else if response.request_id == INITIALIZE_REQUEST_ID {
            let Some(body) = response.success() else {
                return;
            };
            let init: InitializeResponse = serde_json::from_value(body.clone()).unwrap_or_default();
            self.controls.models = init.models;
            self.controls.commands = init.commands;
            if let Some(mode) = init.current_permission_mode {
                self.controls.mode = native_mode(&mode);
            }
            self.emit(ClaudeEvent::Controls);
            self.request_settings();
        } else if response.request_id == SETTINGS_REQUEST_ID
            && let Some(body) = response.success()
        {
            self.controls.applied_effort = body
                .pointer("/applied/effort")
                .and_then(Value::as_str)
                .map(str::to_owned);
            self.emit(ClaudeEvent::Controls);
        }
    }

    // Only requests a person can answer become pending. Every other subtype
    // gets the reply the protocol defines for a host that does not handle
    // it, so the turn never waits on a prompt nobody can see.
    fn receive_control_request(&mut self, frame: &ControlRequestFrame) {
        let request_id = frame.request_id.clone();
        let pending = match &frame.request {
            InboundRequest::Known(InboundRequestKind::CanUseTool(request))
                if request.questions().is_some() =>
            {
                ClaudePending::Question {
                    request_id,
                    request: request.clone(),
                }
            }
            InboundRequest::Known(InboundRequestKind::CanUseTool(request)) => {
                ClaudePending::Permission {
                    request_id,
                    request: request.clone(),
                }
            }
            InboundRequest::Known(InboundRequestKind::Elicitation(request)) => {
                ClaudePending::Form {
                    request_id,
                    request: request.clone(),
                }
            }
            InboundRequest::Known(InboundRequestKind::RequestUserDialog { .. }) => {
                let _ = self.reply(
                    &request_id,
                    ControlReply::Permission(PermissionDecision::Cancelled),
                );
                return;
            }
            InboundRequest::Other(_) => {
                // Hook callbacks and SDK MCP messages have no registered
                // handler here; Claude knows about a hundred subtypes.
                let subtype = frame.request.subtype();
                let error = format!(
                    "Patterm does not handle {}",
                    if subtype.is_empty() {
                        "this request"
                    } else {
                        subtype
                    }
                );
                let _ = self.write(&Outbound::ControlResponse {
                    response: ControlResponse::Error { request_id, error },
                });
                return;
            }
        };
        self.pending.push(pending.clone());
        self.emit(ClaudeEvent::Opened(Box::new(pending)));
        self.update_status();
    }

    // Answering or withdrawing the last prompt resumes whatever still runs.
    fn settle(&mut self, request_id: &str) {
        self.pending
            .retain(|pending| pending.request_id() != request_id);
        self.emit(ClaudeEvent::Closed {
            request_id: request_id.to_owned(),
        });
        self.update_status();
    }

    // The main agent's prompts end with its turn, each with the reply the
    // protocol expects; background subagents keep running and keep theirs.
    fn close_main_prompts(&mut self) {
        let (subagents, main): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(ClaudePending::belongs_to_subagent);
        self.pending = subagents;
        for pending in main {
            let reply = match pending {
                ClaudePending::Form { .. } => ControlReply::Form(FormResult {
                    action: "cancel",
                    content: None,
                }),
                _ => ControlReply::Permission(PermissionDecision::Deny {
                    message: "The turn ended before this was answered".into(),
                    interrupt: false,
                }),
            };
            // A dead process has nothing waiting.
            let _ = self.reply(pending.request_id(), reply);
            self.emit(ClaudeEvent::Closed {
                request_id: pending.request_id().to_owned(),
            });
        }
    }

    fn receive_lifecycle(&mut self, lifecycle: &LifecycleFrame) {
        if lifecycle.command_uuid.is_empty() {
            return;
        }
        self.lifecycle_reported = true;
        let started = lifecycle.state == "started";
        let starting = started && !self.turn_active;
        if started {
            self.turn_active = true;
        }
        if let Some(fate) = self.prompts.get_mut(&lifecycle.command_uuid) {
            match lifecycle.state.as_str() {
                "queued" => *fate = PromptFate::Queued,
                "started" => *fate = PromptFate::Started,
                _ => {
                    self.prompts.remove(&lifecycle.command_uuid);
                }
            }
        }
        let was_working = self.status == ClaudeStatus::Working;
        self.update_status();
        if starting && was_working {
            self.turn_boundary();
        }
    }

    // While a session runs only for a background agent, this marks the turn
    // that agent's finish wakes, so interrupting it is not a failure.
    fn mark_main_turn_running(&mut self) {
        if self.turn_active {
            return;
        }
        let was_working = self.status == ClaudeStatus::Working;
        self.turn_active = true;
        self.update_status();
        if was_working {
            self.turn_boundary();
        }
    }

    fn receive_result(&mut self, result: &ResultFrame) {
        self.acknowledge(result.user_message_uuid.as_deref());
        self.record_result_usage(result);
        let interrupted = self.interrupted && result.subtype == "error_during_execution";
        self.interrupted = false;
        self.turn_active = false;
        // The result settles only the prompt that started its turn: prompts
        // folded into the turn settled before it, queued ones are still to
        // run, and a uuid-less result (a resume or background wake) settles
        // none.
        if let Some(uuid) = &result.user_message_uuid {
            self.prompts.remove(uuid);
        }
        if !self.lifecycle_reported {
            self.prompts.clear();
        }
        self.close_main_prompts();
        self.failed = !interrupted && result.is_error;
        let error = self.failed.then(|| {
            result.result.clone().unwrap_or_else(|| {
                if result.subtype.is_empty() {
                    "Claude turn failed".into()
                } else {
                    result.subtype.clone()
                }
            })
        });
        if error.is_some() {
            self.status_detail = error.clone();
        }
        self.emit(ClaudeEvent::TurnEnded {
            prompt: result.user_message_uuid.clone(),
            interrupted,
            error,
        });
        // A background agent still running keeps the agent working; there is
        // no idle in between.
        self.update_status();
        if !matches!(self.status, ClaudeStatus::Idle | ClaudeStatus::Failed)
            && !self.prompts.is_empty()
        {
            self.turn_boundary();
        }
    }

    fn turn_boundary(&mut self) {
        self.last_turn_boundary_at = Some(SystemTime::now());
        self.emit(ClaudeEvent::TurnBoundary);
    }

    fn receive_system(&mut self, system: &SystemFrame) {
        if let Some(mode) = &system.permission_mode {
            self.controls.mode = native_mode(mode);
            self.emit(ClaudeEvent::Controls);
        }
        let SystemEvent::Known(kind) = &system.event else {
            self.count_unhandled(format!("system/{}", system.event.subtype()));
            return;
        };
        match kind {
            SystemKind::TaskStarted(task)
            | SystemKind::TaskProgress(task)
            | SystemKind::TaskUpdated(task)
            | SystemKind::TaskNotification(task) => self.receive_task(kind, task),
            SystemKind::SessionStateChanged { state } => self.receive_session_state(state),
            SystemKind::BackgroundTasksChanged { tasks } => {
                self.background_agent_level = Some(
                    tasks
                        .iter()
                        .filter(|task| {
                            task.task_type.as_deref() == Some("local_agent") && !task.ambient
                        })
                        .count(),
                );
                self.update_status();
                self.emit(ClaudeEvent::Tasks);
            }
            SystemKind::CompactBoundary { compact_metadata } => {
                // The next request reports the real figure; until then the
                // old context is stale.
                self.usage.context_tokens =
                    compact_metadata.as_ref().and_then(|meta| meta.post_tokens);
                // Errors wait for the next memory update to fail it.
                let _ = self.refresh_memory();
                self.emit(ClaudeEvent::Usage);
            }
            SystemKind::LocalCommandOutput { content, .. } => self.follow_model_command(content),
            SystemKind::ApiRetry { .. }
            | SystemKind::Status { .. }
            | SystemKind::Notification { .. } => {}
        }
    }

    // Claude's report of what runs: a turn it starts on its own shows as
    // working, and background agents keep it running after the main result.
    fn receive_session_state(&mut self, state: &str) {
        self.session_state = Some(state.to_owned());
        if state == "idle" {
            // Claude idles only with an empty queue, so a prompt it queued or
            // started has run; one it has not read yet is newer than this.
            self.prompts.retain(|_, fate| *fate == PromptFate::Written);
        }
        self.update_status();
    }

    fn receive_task(&mut self, kind: &SystemKind, frame: &TaskFrame) {
        if frame.task_id.is_empty() {
            return;
        }
        let index = match self.tasks.iter().position(|task| task.id == frame.task_id) {
            Some(index) => index,
            None => {
                self.tasks.push(ClaudeTask {
                    id: frame.task_id.clone(),
                    label: "Background task".into(),
                    kind: None,
                    status: "running".into(),
                    detail: None,
                    stoppable: true,
                    foreground: false,
                    ambient: false,
                });
                self.tasks.len() - 1
            }
        };
        let mut task = self.tasks.remove(index);
        match kind {
            SystemKind::TaskStarted(_) => {
                if let Some(label) = frame.workflow_name.as_ref().or(frame.description.as_ref()) {
                    task.label.clone_from(label);
                }
                if let Some(kind) = frame.task_type.as_ref().or(frame.subagent_type.as_ref()) {
                    task.kind = Some(kind.clone());
                }
                task.status = "running".into();
                task.foreground |= frame.is_backgrounded == Some(false);
                task.ambient |= frame.ambient == Some(true);
            }
            SystemKind::TaskProgress(_) => {
                // A workflow's progress detail comes from its phases and
                // agents, which the transcript projection follows.
                if let Some(summary) = &frame.summary {
                    task.detail = Some(TaskDetail::Summary(summary.clone()));
                } else if let Some(tool) = &frame.last_tool_name {
                    task.detail = Some(TaskDetail::UsingTool(tool.clone()));
                }
            }
            SystemKind::TaskUpdated(_) => {
                let patch = frame.patch.clone().unwrap_or_default();
                if let Some(status) = patch.status {
                    task.status = if status == "killed" {
                        "stopped".into()
                    } else {
                        status
                    };
                }
                if let Some(description) = patch.description {
                    task.label = description;
                }
                if let Some(error) = patch.error {
                    task.detail = Some(TaskDetail::Error(error));
                }
                if let Some(backgrounded) = patch.is_backgrounded {
                    task.foreground = !backgrounded;
                }
            }
            _ => {
                task.status = match frame.status.as_deref() {
                    Some(status @ ("failed" | "stopped")) => status.into(),
                    _ => "completed".into(),
                };
                if let Some(summary) = frame.summary.as_ref().filter(|summary| !summary.is_empty())
                {
                    task.detail = Some(TaskDetail::Summary(summary.clone()));
                }
            }
        }
        task.stoppable = matches!(task.status.as_str(), "running" | "pending" | "paused");
        self.tasks.push(task);
        // Drop the oldest finished tasks beyond the limit; running ones stay.
        while self.tasks.len() > TASK_LIMIT {
            let Some(oldest) = self.tasks.iter().position(|task| !task.stoppable) else {
                break;
            };
            self.tasks.remove(oldest);
        }
        self.update_status();
        self.emit(ClaudeEvent::Tasks);
    }

    // Tasks shown as background work: neither a foreground tool nor ambient.
    fn background_tasks(&self) -> impl Iterator<Item = &ClaudeTask> {
        self.tasks
            .iter()
            .filter(|task| !task.foreground && !task.ambient)
    }

    // Background agents keep the agent working after its turn. Background
    // shells and monitors do not: a dev server can run all session.
    fn background_agent_count(&self) -> usize {
        self.background_agent_level.unwrap_or_else(|| {
            self.background_tasks()
                .filter(|task| task.kind.as_deref() == Some("local_agent") && task.stoppable)
                .count()
        })
    }

    fn busy(&self) -> bool {
        if self.child.is_none() {
            return false;
        }
        if self.turn_active || !self.prompts.is_empty() {
            return true;
        }
        // Claude's session state already covers background agents.
        match &self.session_state {
            Some(state) => state != "idle",
            None => self.background_agent_count() > 0,
        }
    }

    // The one place status is decided.
    fn update_status(&mut self) {
        let next = if self
            .pending
            .iter()
            .any(|pending| matches!(pending, ClaudePending::Permission { .. }))
        {
            ClaudeStatus::Permission
        } else if !self.pending.is_empty() {
            ClaudeStatus::Question
        } else if self.busy() {
            ClaudeStatus::Working
        } else if self.failed {
            ClaudeStatus::Failed
        } else {
            ClaudeStatus::Idle
        };
        if next != self.status {
            self.status = next;
            self.emit(ClaudeEvent::Status(next));
        }
    }

    fn acknowledge(&mut self, uuid: Option<&str>) {
        if let Some(uuid) = uuid
            && self.unacknowledged.remove(uuid)
        {
            self.acknowledged.insert(uuid);
        }
    }

    fn count_unhandled(&mut self, kind: String) {
        if self.unhandled.len() < 100 || self.unhandled.contains_key(&kind) {
            *self.unhandled.entry(kind).or_default() += 1;
        }
    }

    fn record_context(&mut self, usage: &Usage) {
        let tokens = [
            usage.input_tokens,
            usage.cache_read_input_tokens,
            usage.cache_creation_input_tokens,
        ]
        .into_iter()
        .flatten()
        .sum::<u64>();
        if tokens > 0 {
            self.usage.context_tokens = Some(tokens);
        }
    }

    fn record_result_usage(&mut self, result: &ResultFrame) {
        if let Some(cost) = result.total_cost_usd {
            self.usage.cost_usd = Some(cost);
        }
        if result.model_usage.is_empty() {
            return;
        }
        let models = result.model_usage.values();
        self.usage.input_tokens = Some(
            models
                .clone()
                .map(|model| {
                    model.input_tokens
                        + model.cache_read_input_tokens
                        + model.cache_creation_input_tokens
                })
                .sum(),
        );
        self.usage.output_tokens = Some(models.clone().map(|model| model.output_tokens).sum());
        let window = models.map(|model| model.context_window).max().unwrap_or(0);
        if window > 0 {
            self.usage.context_window = Some(window);
        }
    }

    fn record_rate_limit(&mut self, info: &RateLimitInfo) {
        if info.unified_windows.is_empty() {
            let kind = info
                .rate_limit_type
                .clone()
                .unwrap_or_else(|| "limit".into());
            self.record_limit_window(kind, &info.window);
        }
        for (kind, window) in &info.unified_windows {
            self.record_limit_window(kind.clone(), window);
        }
    }

    fn record_limit_window(&mut self, kind: String, window: &RateLimitWindow) {
        let Some(utilization) = window.utilization else {
            return;
        };
        let used_percent = if utilization <= 1.0 {
            utilization * 100.0
        } else {
            utilization
        };
        let resets_at = window.resets_at.filter(|at| *at > 0.0).map(|at| {
            let millis = if at < 1e12 { at * 1000.0 } else { at };
            SystemTime::UNIX_EPOCH + Duration::from_millis(millis as u64)
        });
        self.usage.limits.insert(
            kind,
            LimitReading {
                used_percent,
                resets_at,
                observed_at: SystemTime::now(),
            },
        );
    }

    // Claude's own /model reports the change only as command output, such as
    // "Set model to Sonnet 5 (claude-sonnet-5) and saved as your default for
    // new sessions" or "Set model to Opus 5.5 (default)". Follow it, so the
    // controls show the model in use.
    fn follow_model_command(&mut self, content: &str) {
        let plain = strip_ansi(content).replace(['`', '*'], "");
        let line = plain.trim().lines().next().unwrap_or_default();
        let Some(rest) = line.strip_prefix("Set model to ") else {
            return;
        };
        let name = rest
            .split(" and saved as your default")
            .next()
            .and_then(|part| part.split(" for this session only").next())
            .unwrap_or_default()
            .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
            .trim()
            .to_lowercase();
        let Some(value) = match_model(&self.controls.models, &name)
            .and_then(|model| model.get("value"))
            .and_then(Value::as_str)
        else {
            return;
        };
        if value == self.controls.model {
            return;
        }
        self.controls.model = value.to_owned();
        // Effort levels depend on the model.
        self.request_settings();
        self.emit(ClaudeEvent::Controls);
    }

    // A hook that takes the file mid-update can see an update twice, which is
    // harmless; it never misses one.
    fn leave_memory(&self, text: &str, replace: bool) -> std::io::Result<()> {
        let Some(path) = &self.launch.memory_hook else {
            return Ok(());
        };
        if text.is_empty() {
            return Ok(());
        }
        let earlier = if replace {
            String::new()
        } else {
            std::fs::read(path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .and_then(|value| {
                    value
                        .pointer("/hookSpecificOutput/additionalContext")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_default()
        };
        let context = if earlier.is_empty() {
            text.to_owned()
        } else {
            format!("{earlier}\n\n{text}")
        };
        let body = json!({ "hookSpecificOutput": { "hookEventName": "UserPromptSubmit", "additionalContext": context } });
        let mut staging = path.as_os_str().to_owned();
        staging.push(format!(
            ".{}.{}",
            std::process::id(),
            &Uuid::new_v4().simple().to_string()[..8]
        ));
        let staging = PathBuf::from(staging);
        write_private(&staging, body.to_string().as_bytes())?;
        std::fs::rename(&staging, path)
    }

    // After compaction the whole memory goes out again. A failure leaves the
    // refresh due for the next update.
    fn refresh_memory(&mut self) -> std::io::Result<()> {
        self.memory_refresh = true;
        self.leave_memory(&self.memory_snapshot, true)?;
        self.memory_refresh = false;
        Ok(())
    }
}

// Claude reports manual mode under its older name.
fn native_mode(mode: &str) -> String {
    if mode == "default" {
        "manual".into()
    } else {
        mode.to_owned()
    }
}

// The listed model a reported name means: the default, an exact value or
// display name, or else the longest one the name starts with, as in
// "sonnet 5 (claude-sonnet-5)".
fn match_model<'a>(models: &'a [Value], name: &str) -> Option<&'a Value> {
    if name.starts_with("default") || name.ends_with("(default)") {
        return models
            .iter()
            .find(|model| model.get("value").and_then(Value::as_str) == Some("default"));
    }
    let names = |model: &Value| {
        ["value", "displayName"]
            .into_iter()
            .filter_map(|key| model.get(key).and_then(Value::as_str))
            .filter(|value| !value.is_empty())
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
    };
    if let Some(exact) = models
        .iter()
        .find(|model| names(model).iter().any(|value| value == name))
    {
        return Some(exact);
    }
    models
        .iter()
        .flat_map(|model| names(model).into_iter().map(move |value| (model, value)))
        .filter(|(_, value)| name.starts_with(&format!("{value} (")))
        .max_by_key(|(_, value)| value.len())
        .map(|(model, _)| model)
}

// Removes SGR colour codes, which `/model` output can carry.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("\x1b[") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after
            .find(|c: char| !(c.is_ascii_digit() || c == ';'))
            .unwrap_or(after.len());
        if after[end..].starts_with('m') {
            rest = &after[end + 1..];
        } else {
            out.push_str("\x1b[");
            rest = after;
        }
    }
    out.push_str(rest);
    out
}
