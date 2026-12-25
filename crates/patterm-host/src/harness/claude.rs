//! Claude Code sessions: the stream-json driver and its projection, with
//! the prompt, control and form handling ClaudeStreamService and the
//! TypeScript Claude host did.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use patterm_harness::claude::projection::{
    ClaudeProjection, ClaudeSession, ClaudeTaskLocation, read_task_output, task_root,
};
use patterm_harness::claude::{
    self, ClaudeDriver, ClaudeError, ClaudeSetting, ClaudeSnapshot, UserContent,
};
use patterm_harness::projection::{DeliveryStatus, ImageStore, OlderPage, Snapshot};
use patterm_harness::{Delivery, FormAction, PermissionReply};
use patterm_protocol::harness_host::{self, Command, GoalAction, PromptOutcome};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::StartRefusal;
use super::common::{
    Held, VIDEO_DETAIL, attachment_data, is_video, text_with_references, validate_remote_prompt,
    video_note,
};
use super::sessions::{Boxed, Context, Live, Pumped, Sink, lock, pump};

struct Claude {
    driver: Held<ClaudeDriver>,
    projection: Mutex<ClaudeProjection>,
    /// Stores prompt images so the user's row shows them by hash.
    images: Option<Mutex<ImageStore>>,
    native_id: String,
    tasks: ClaudeTaskLocation,
    /// Remote workspace directory when running inside a Sprites sandbox.
    remote_cwd: Option<String>,
    sink: Sink,
}

pub(super) async fn start(
    launch: harness_host::ClaudeLaunch,
    context: Context,
) -> Result<Arc<dyn Live>, StartRefusal> {
    let session_id = Uuid::parse_str(&launch.native_id)
        .map_err(|_| StartRefusal::message("Claude's session ID must be a UUID"))?;
    let remote_cwd = launch
        .remote
        .as_ref()
        .map(|remote| remote.remote_cwd.clone());
    let mut env = launch.env;
    let (mcp_config, settings, memory_hook) = if launch.remote.is_some() {
        if launch.memory_hook {
            return Err(StartRefusal::reasoned(
                "Host memory hooks are forbidden in Sprites sandboxes",
                harness_host::REFUSED_SANDBOX_POLICY,
            ));
        }
        if launch.settings.is_some() {
            return Err(StartRefusal::reasoned(
                "Host Claude settings files are forbidden in Sprites sandboxes",
                harness_host::REFUSED_SANDBOX_POLICY,
            ));
        }
        if !launch.mcp_config.as_os_str().is_empty() {
            return Err(StartRefusal::reasoned(
                "Local mcp_config is forbidden in Sprites sandboxes",
                harness_host::REFUSED_SANDBOX_POLICY,
            ));
        }
        env.retain(|(key, _)| {
            !patterm_harness::is_stripped_sandbox_env(key) && key != "PATTERM_MCP_IDENTITY_FILE"
        });
        (context.dir.join("remote-mcp.json"), None, None)
    } else {
        // The memory hook rides in a settings file of the host's own, merged
        // with any the server sent: Claude takes one --settings file.
        let memory_hook = launch.memory_hook.then(|| context.dir.join("memory.md"));
        let settings = match &memory_hook {
            Some(hook) => {
                let path = context.dir.join("settings.json");
                claude::write_memory_settings(&path, launch.settings.as_deref(), hook).map_err(
                    |error| {
                        StartRefusal::message(format!("could not write Claude's settings: {error}"))
                    },
                )?;
                Some(path)
            }
            None => launch.settings,
        };
        (launch.mcp_config, settings, memory_hook)
    };
    let session = ClaudeSession {
        config_dir: config_dir(&env),
        cwd: launch.cwd.clone(),
        session_id: session_id.to_string(),
    };
    let tasks = ClaudeTaskLocation {
        session: session.clone(),
        task_root: task_root(env_var(&env, "CLAUDE_CODE_TMPDIR").as_deref()),
    };
    let (driver, events) = ClaudeDriver::start(claude::ClaudeLaunch {
        executable: launch.executable,
        cwd: launch.cwd,
        env,
        session_id,
        resume: launch.resume,
        mcp_config,
        context: launch.context,
        context_file: context.dir.join("context.md"),
        settings,
        memory_hook,
        model: launch.model,
        effort: launch.effort,
        capture: None,
        remote: launch.remote,
    })
    .map_err(|error| match error {
        ClaudeError::SandboxPolicy(message) => {
            StartRefusal::reasoned(message, harness_host::REFUSED_SANDBOX_POLICY)
        }
        ClaudeError::SandboxDisconnected(message) => {
            StartRefusal::reasoned(message, harness_host::REFUSED_SANDBOX_DISCONNECTED)
        }
        error => StartRefusal::message(error.to_string()),
    })?;
    let live = Arc::new(Claude {
        driver: Held::new(driver),
        projection: Mutex::new(ClaudeProjection::new(context.images.clone(), Some(session))),
        images: context.images.map(|dir| Mutex::new(ImageStore::new(dir))),
        native_id: session_id.to_string(),
        tasks,
        remote_cwd,
        sink: context.sink.clone(),
    });
    context.sink.spawn(pump(Arc::downgrade(&live), events));
    Ok(live)
}

/// Where Claude keeps its own files: `CLAUDE_CONFIG_DIR`, or `~/.claude`.
fn config_dir(env: &[(String, String)]) -> PathBuf {
    env_var(env, "CLAUDE_CONFIG_DIR")
        .or_else(|| env_var(env, "HOME").map(|home| home.join(".claude")))
        .unwrap_or_else(|| PathBuf::from(".claude"))
}

fn env_var(env: &[(String, String)], name: &str) -> Option<PathBuf> {
    env.iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| PathBuf::from(value))
}

impl Claude {
    fn driver_snapshot(&self) -> Option<ClaudeSnapshot> {
        self.driver.get().ok().map(|driver| driver.snapshot())
    }

    /// Sends what the projection published, while it's still locked, so
    /// events leave in revision order.
    fn publish(&self, projection: &mut ClaudeProjection) {
        self.sink.send(projection.transcript().take_events());
    }

    async fn prompt(&self, prompt: harness_host::Prompt) -> Result<Value, String> {
        if let Some(remote_cwd) = &self.remote_cwd {
            validate_remote_prompt(&prompt, remote_cwd)?;
        }
        let client_message_id = Uuid::parse_str(&prompt.client_message_id)
            .map_err(|_| "A Claude prompt's ID must be a UUID".to_owned())?;
        let text = text_with_references(&prompt.text, &prompt.references);
        let mut uploads = Vec::with_capacity(prompt.attachments.len());
        let mut videos = Vec::new();
        for attachment in &prompt.attachments {
            if is_video(attachment) {
                videos.push(attachment);
            } else {
                uploads.push((attachment, attachment_data(attachment).await?));
            }
        }
        if text.is_empty() && uploads.is_empty() && videos.is_empty() {
            return Err("Message is empty".into());
        }
        // Images become image blocks; PDFs and text become documents.
        // Claude takes no video, so a video goes as its path.
        let mut content = Vec::new();
        if !text.is_empty() {
            content.push(UserContent::Text { text: text.clone() });
        }
        for video in &videos {
            content.push(UserContent::Text {
                text: video_note(video, false),
            });
        }
        let (mut images, mut documents) = (0, videos.len());
        for (attachment, data) in uploads.iter().filter(|(a, _)| a.mime.starts_with("image/")) {
            images += 1;
            content.push(UserContent::image(attachment.mime.clone(), data.clone()));
        }
        for (attachment, data) in uploads
            .iter()
            .filter(|(a, _)| !a.mime.starts_with("image/"))
        {
            documents += 1;
            let title = Some(attachment.name.clone());
            content.push(if attachment.mime == "application/pdf" {
                UserContent::pdf(data.clone(), title)
            } else {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|_| format!("{} is not valid base64", attachment.name))?;
                UserContent::text_file(String::from_utf8_lossy(&bytes), title)
            });
        }
        // Descriptors for Patterm's own row: never paths or bytes.
        let mut attachments: Vec<Map<String, Value>> = prompt
            .references
            .iter()
            .map(|reference| {
                descriptor(json!({
                    "type": "reference",
                    "name": reference.name,
                    "detail": format!("@{}", reference.relative_path),
                }))
            })
            .collect();
        for (attachment, data) in &uploads {
            attachments.push(if attachment.mime.starts_with("image/") {
                let stored = self
                    .images
                    .as_ref()
                    .and_then(|images| lock(images).from_base64(data, Some(&attachment.name)));
                let mut image = descriptor(json!({
                    "type": "image",
                    "name": attachment.name,
                    "mime": attachment.mime,
                }));
                if let Some(stored) = stored {
                    image.insert("sha256".into(), stored.sha256.into());
                }
                image
            } else {
                descriptor(json!({
                    "type": "file",
                    "name": attachment.name,
                    "mime": attachment.mime,
                }))
            });
        }
        for video in &videos {
            attachments.push(descriptor(json!({
                "type": "file",
                "name": video.name,
                "mime": video.mime,
                "detail": VIDEO_DETAIL,
            })));
        }
        let driver = self.driver.get()?;
        // Hold the projection while the driver admits the prompt: a refusal
        // must not publish a correlated row, and response events must not
        // overtake the prompt's own row.
        let mut projection = lock(&self.projection);
        // Claude takes the line once it's queued to its stdin; a refusal
        // means it never was.
        driver
            .prompt(client_message_id, content)
            .map_err(|error| error.to_string())?;
        projection.prompt(client_message_id, &text, (images, documents), &attachments);
        self.publish(&mut projection);
        outcome(PromptOutcome::Accepted {
            message_id: Some(format!("user_{client_message_id}")),
            turn_id: None,
            queued: false,
        })
    }

    /// A native slash command, sent as a prompt of its own.
    async fn slash(&self, name: &str, text: &str) -> Result<Value, String> {
        let text = if text.is_empty() {
            format!("/{name}")
        } else {
            format!("/{name} {text}")
        };
        self.prompt(harness_host::Prompt {
            client_message_id: Uuid::new_v4().to_string(),
            text,
            references: Vec::new(),
            attachments: Vec::new(),
        })
        .await
    }

    fn configure(&self, selector: &str, value: &str) -> Result<(), String> {
        let driver = self.driver.get()?;
        let controls = lock(&self.projection).controls(&driver.snapshot());
        let offered = controls
            .selectors
            .iter()
            .find(|control| control.id == selector)
            .is_some_and(|control| control.options.iter().any(|option| option.value == value));
        if !offered {
            return Err("Unknown Claude setting".into());
        }
        let setting = match selector {
            "model" => ClaudeSetting::Model(value.to_owned()),
            // Default returns to the model's own level.
            "effort" => ClaudeSetting::Effort((value != "default").then(|| value.to_owned())),
            "mode" => ClaudeSetting::Mode(value.to_owned()),
            _ => return Err("Unknown Claude setting".into()),
        };
        driver.configure(setting).map_err(|error| error.to_string())
    }

    async fn task_output(
        &self,
        task_id: &str,
        since: Option<&str>,
        cursor: Option<&str>,
    ) -> Result<Value, String> {
        if self.remote_cwd.is_some() {
            return serde_json::to_value(patterm_harness::task_output::missing())
                .map_err(|error| error.to_string());
        }
        // A workflow agent's ID names its run: `wf-agent:<run>:<agent>`.
        let run_id = task_id
            .strip_prefix("wf-agent:")
            .and_then(|rest| rest.split_once(':'))
            .map(|(run, _)| run)
            .filter(|run| {
                (1..=128).contains(&run.len())
                    && run
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
            });
        let live = lock(&self.projection).workflow(task_id, run_id).cloned();
        let output = read_task_output(&self.tasks, task_id, since, cursor, live)
            .await
            .map_err(|error| error.to_string())?;
        serde_json::to_value(output).map_err(|error| error.to_string())
    }

    fn answer_form(
        &self,
        request_id: &str,
        action: harness_host::FormAction,
        answer: &Map<String, Value>,
    ) -> Result<(), String> {
        let driver = self.driver.get()?;
        let action = FormAction::from(action);
        let content = if action == FormAction::Accept {
            let form = ClaudeProjection::form(&driver.snapshot(), request_id)
                .ok_or_else(|| "Claude input request is no longer pending".to_owned())?;
            form.content(answer)
                .map_err(|error| error.to_string())?
                .unwrap_or_default()
        } else {
            Map::new()
        };
        driver
            .answer_form(request_id, action, content)
            .map_err(|error| error.to_string())
    }
}

impl Pumped for Claude {
    type Event = patterm_harness::Event<claude::ClaudeEvent>;

    /// Never: the next prompt relaunches an exited CLI with `--resume`.
    fn ends(_: &Self::Event) -> bool {
        false
    }

    async fn apply(&self, event: Self::Event) -> bool {
        let driver = self.driver_snapshot();
        let mut projection = lock(&self.projection);
        if let Some(driver) = &driver {
            projection.apply(&event.event, driver);
        }
        let transcript = projection.transcript();
        self.sink.send(transcript.take_events());
        transcript.has_appends()
    }

    async fn flush(&self) {
        let mut projection = lock(&self.projection);
        let transcript = projection.transcript();
        transcript.flush_appends();
        self.sink.send(transcript.take_events());
    }
}

impl Live for Claude {
    fn native_id(&self) -> String {
        self.native_id.clone()
    }

    fn status(&self) -> DeliveryStatus {
        self.driver_snapshot()
            .map_or(DeliveryStatus::Error, |snapshot| {
                ClaudeProjection::status(&snapshot)
            })
    }

    fn snapshot(&self) -> Boxed<'_, Result<Snapshot, String>> {
        Box::pin(async move {
            let driver = self.driver.get()?.snapshot();
            let mut projection = lock(&self.projection);
            let snapshot = projection.snapshot(&driver);
            self.publish(&mut projection);
            Ok(snapshot)
        })
    }

    fn older<'a>(&'a self, _cursor: &'a str) -> Boxed<'a, Result<OlderPage, String>> {
        // Claude's window is its whole live transcript.
        Box::pin(async {
            Ok(OlderPage {
                messages: Vec::new(),
                cursor: None,
                archived_messages: Vec::new(),
            })
        })
    }

    fn command(&self, command: Command) -> Boxed<'_, Result<Value, String>> {
        Box::pin(async move {
            let done = |result: Result<(), claude::ClaudeError>| {
                result
                    .map(|()| json!({}))
                    .map_err(|error| error.to_string())
            };
            match command {
                Command::Prompt(prompt) => self.prompt(prompt).await,
                Command::FocusPrompt(_) => {
                    Err("Focus prompts are only supported on OpenCode".to_owned())
                }
                Command::Delivery { client_message_id } => {
                    let id = Uuid::parse_str(&client_message_id)
                        .map_err(|_| "A Claude prompt's ID must be a UUID".to_owned())?;
                    let state = match self.driver.get()?.delivery(id) {
                        Delivery::Accepted => "accepted",
                        Delivery::Unknown => "unknown",
                    };
                    Ok(json!({ "state": state }))
                }
                Command::Interrupt => done(self.driver.get()?.interrupt()),
                Command::Permission { request_id, reply } => done(
                    self.driver
                        .get()?
                        .answer_permission(&request_id, PermissionReply::from(reply)),
                ),
                Command::Question {
                    request_id,
                    answers,
                } => done(self.driver.get()?.answer_question(&request_id, &answers)),
                Command::Form {
                    request_id,
                    action,
                    content,
                } => self
                    .answer_form(&request_id, action, &content)
                    .map(|()| json!({})),
                Command::Configure { selector, value } => {
                    self.configure(&selector, &value).map(|()| json!({}))
                }
                Command::StopTask { task_id } => done(self.driver.get()?.stop_task(&task_id)),
                Command::TaskOutput {
                    task_id,
                    since,
                    cursor,
                } => {
                    self.task_output(&task_id, since.as_deref(), cursor.as_deref())
                        .await
                }
                Command::Title { prompt } => {
                    let title = self.driver.get()?.title(&prompt).await;
                    Ok(json!({ "title": title }))
                }
                Command::Memory {
                    changes,
                    snapshot,
                    full: _,
                } => {
                    // The whole memory, kept to leave again after Claude
                    // compacts. It may come alone, as after a reconnect.
                    let whole = (!snapshot.is_empty()).then_some(snapshot);
                    done(self.driver.get()?.leave_memory(whole, &changes))
                }
                // Claude's goal is a stop condition: replaced or cleared, never
                // paused.
                Command::Goal { action, objective } => match (action, objective) {
                    (GoalAction::Pause | GoalAction::Resume, _) => {
                        Err("Claude Code goals cannot be paused".into())
                    }
                    (GoalAction::Set, Some(objective)) if !objective.trim().is_empty() => {
                        self.slash("goal", objective.trim()).await
                    }
                    (GoalAction::Set, _) => Err("Describe the goal after /goal".into()),
                    (GoalAction::Clear, _) => self.slash("goal", "clear").await,
                },
                // Claude Code's built-in /compact wins over custom commands.
                Command::Compact => self.slash("compact", "").await,
                Command::Command { name, text } => self.slash(&name, text.trim()).await,
                Command::RealtimeStart(_)
                | Command::RealtimeStop
                | Command::RealtimeAppendAudio(_)
                | Command::RealtimeAppendText { .. } => {
                    Err("Voice is only supported on Codex".into())
                }
                Command::UpdateQueued { .. } => Err("Claude Code has no prompt queue".into()),
            }
        })
    }

    fn stop(&self) -> Boxed<'_, ()> {
        Box::pin(async move {
            if let Some(driver) = self.driver.take()
                && let Ok(driver) = Arc::try_unwrap(driver)
            {
                driver.stop();
            }
        })
    }
}

fn descriptor(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn outcome(outcome: PromptOutcome) -> Result<Value, String> {
    serde_json::to_value(outcome).map_err(|error| error.to_string())
}
