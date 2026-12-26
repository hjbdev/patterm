//! Codex sessions: the app-server driver and its projection, with the
//! prompt, control and reply handling CodexAppServerService did.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use patterm_harness::codex::{
    self, CodexDriver, CodexError, CodexProjection, CodexPrompt, CodexSetting, CodexSettings,
    CollaborationMode, PLAN_REQUEST, ReviewTarget,
};
use patterm_harness::projection::{Change, DeliveryStatus, OlderPage, Snapshot};
use patterm_harness::{Delivery, FormAction, PermissionReply};
use patterm_protocol::harness_host::{self, Command, GoalAction, PromptOutcome};
use serde_json::{Map, Value, json};

use super::StartRefusal;
use super::common::{
    Held, contains_plain_path, is_video, quoted_path, replace_reference_token,
    validate_remote_prompt, video_note,
};
use super::sessions::{Boxed, Context, Live, Pumped, Sink, lock, pump};

/// An HTTP MCP server's `http_headers_helper` override. Codex runs it
/// through `sh -c` with only `HOME` and `PATH`, so the identity file's path
/// goes in the command; it is a path, not the identity.
fn headers_helper(helper: &harness_host::CodexHeadersHelper, identity_file: &str) -> String {
    let command = helper
        .command
        .iter()
        .map(String::as_str)
        .chain(["--identity-file", identity_file])
        .map(shell_quote)
        .collect::<Vec<_>>()
        .join(" ");
    // TOML basic strings take JSON's escapes.
    format!(
        "{}.http_headers_helper={}",
        helper.key,
        Value::String(command)
    )
}

fn shell_quote(value: &str) -> String {
    let plain = !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if plain {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', r"'\''"))
    }
}

struct Codex {
    driver: Held<CodexDriver>,
    /// Async, since seeding and refreshing read app-server while holding it.
    projection: tokio::sync::Mutex<CodexProjection>,
    images: Option<PathBuf>,
    thread_id: String,
    instructions: Option<String>,
    /// The plan whose approval was answered, so it isn't asked again.
    answered_plan: Mutex<Option<String>>,
    /// Remote workspace directory when running inside a Sprites sandbox.
    remote_cwd: Option<String>,
    sink: Sink,
}

pub(super) async fn start(
    launch: harness_host::CodexLaunch,
    context: Context,
) -> Result<Arc<dyn Live>, StartRefusal> {
    let remote_cwd = launch
        .remote
        .as_ref()
        .map(|remote| remote.remote_cwd.clone());
    let mut env = launch.env;
    let mut config = launch.config;
    if launch.remote.is_some() {
        if !launch.headers_helpers.is_empty() {
            return Err(StartRefusal::reasoned(
                "Local MCP header helpers are forbidden in Sprites sandboxes",
                harness_host::REFUSED_SANDBOX_POLICY,
            ));
        }
        if launch.identity.is_some() {
            return Err(StartRefusal::reasoned(
                "Local Patterm MCP identity is forbidden in Sprites sandboxes",
                harness_host::REFUSED_SANDBOX_POLICY,
            ));
        }
        env.retain(|(key, _)| {
            !patterm_harness::is_stripped_sandbox_env(key) && key != "PATTERM_MCP_IDENTITY_FILE"
        });
    } else {
        let identity_file = codex::identity_file(&context.dir)
            .to_string_lossy()
            .into_owned();
        env.retain(|(key, _)| key != "PATTERM_MCP_IDENTITY_FILE");
        env.push(("PATTERM_MCP_IDENTITY_FILE".into(), identity_file.clone()));
        config.extend(
            launch
                .headers_helpers
                .iter()
                .map(|helper| headers_helper(helper, &identity_file)),
        );
    }
    let update = launch
        .instructions
        .as_ref()
        .filter(|instructions| instructions.refresh && launch.resume_id.is_some())
        .map(|_| format!(
            "[Patterm updated your instructions. Where they differ from your earlier Patterm instructions, these replace them.]\n\n{}",
            launch.context.trim(),
        ));
    let (driver, events) = CodexDriver::start(codex::CodexLaunch {
        executable: launch.executable,
        cwd: launch.cwd,
        env,
        runtime_dir: context.dir.clone(),
        config,
        identity: launch.identity,
        resume_id: launch.resume_id,
        context: launch.context,
        settings: CodexSettings {
            model: launch.model,
            effort: launch.effort,
            service_tier: launch.service_tier,
            service_tier_explicit: launch.service_tier_explicit,
            mode: if launch.plan_mode {
                CollaborationMode::Plan
            } else {
                CollaborationMode::Default
            },
            auto_approval_managed: launch.auto_approval_managed,
        },
        capture: None,
        remote: launch.remote,
    })
    .await
    .map_err(|error| match error {
        CodexError::Unmaterialised => StartRefusal::reasoned(
            "Codex has not saved this conversation yet",
            harness_host::REFUSED_UNMATERIALISED_CODEX_THREAD,
        ),
        CodexError::SandboxPolicy(message) => {
            StartRefusal::reasoned(message, harness_host::REFUSED_SANDBOX_POLICY)
        }
        CodexError::SandboxDisconnected(message) => {
            StartRefusal::reasoned(message, harness_host::REFUSED_SANDBOX_DISCONNECTED)
        }
        error => StartRefusal::message(error.to_string()),
    })?;
    if let Some(update) = update
        && let Err(error) = driver.inject(&update).await
    {
        driver.stop().await;
        return Err(StartRefusal::message(format!(
            "Codex could not update the bot's instructions: {error}"
        )));
    }
    let thread_id = driver.thread_id();
    let mut projection = CodexProjection::new(thread_id.clone(), context.images.clone());
    projection.set_answered_plan(launch.answered_plan.clone());
    // Events that arrive meanwhile wait in the channel; the pump applies
    // them after the read, which reconciles them with it.
    if let Err(error) = projection.seed(&driver).await {
        driver.stop().await;
        return Err(StartRefusal::message(error.to_string()));
    }
    projection.transcript().take_events();
    let live = Arc::new(Codex {
        driver: Held::new(driver),
        projection: tokio::sync::Mutex::new(projection),
        images: context.images,
        thread_id,
        instructions: launch.instructions.map(|instructions| instructions.digest),
        answered_plan: Mutex::new(launch.answered_plan),
        remote_cwd,
        sink: context.sink.clone(),
    });
    context.sink.spawn(pump(Arc::downgrade(&live), events));
    Ok(live)
}

impl Codex {
    async fn prompt(&self, prompt: harness_host::Prompt) -> Result<Value, String> {
        if let Some(remote_cwd) = &self.remote_cwd {
            validate_remote_prompt(&prompt, remote_cwd)?;
        }
        let images = prompt
            .attachments
            .iter()
            .filter(|attachment| attachment.mime.starts_with("image/"))
            .map(|attachment| attachment.path.clone())
            .collect();
        self.send(CodexPrompt {
            text: prompt_text(&prompt),
            images,
            client_message_id: Some(prompt.client_message_id),
            guard: None,
        })
        .await
    }

    async fn send(&self, prompt: CodexPrompt) -> Result<Value, String> {
        let driver = self.driver.get()?;
        if prompt.text.is_empty() && prompt.images.is_empty() {
            return Err("Message is empty".into());
        }
        match driver.prompt(prompt).await {
            Ok(turn) => outcome(PromptOutcome::Accepted {
                message_id: None,
                turn_id: Some(turn),
                queued: false,
            }),
            Err(error) => refused(error),
        }
    }

    /// A native request that may start a turn, such as a compaction.
    fn started(result: Result<Value, CodexError>) -> Result<Value, String> {
        match result {
            Ok(reply) => outcome(PromptOutcome::Accepted {
                message_id: None,
                turn_id: reply["turn"]["id"].as_str().map(str::to_owned),
                queued: false,
            }),
            Err(error) => refused(error),
        }
    }

    /// Fresh controls: a selector is checked against what's offered now.
    async fn controls(&self, driver: &CodexDriver) -> patterm_harness::projection::Controls {
        let mut projection = self.projection.lock().await;
        projection.refresh(driver).await;
        let controls = projection.controls().clone();
        self.sink.send(projection.transcript().take_events());
        controls
    }

    async fn configure(&self, selector: &str, value: &str) -> Result<(), String> {
        let driver = self.driver.get()?;
        let setting = if selector == "mode" {
            match value {
                "default" => CodexSetting::Mode(CollaborationMode::Default),
                "plan" => CodexSetting::Mode(CollaborationMode::Plan),
                _ => return Err("Unknown Codex mode".into()),
            }
        } else {
            if !matches!(selector, "model" | "effort" | "speed") {
                return Err("Unknown Codex setting".into());
            }
            let offered = self
                .controls(&driver)
                .await
                .selectors
                .iter()
                .find(|control| control.id == selector)
                .is_some_and(|control| control.options.iter().any(|option| option.value == value));
            if !offered {
                return Err(format!("Unknown Codex {selector}"));
            }
            match selector {
                "model" => CodexSetting::Model(value.to_owned()),
                "effort" => CodexSetting::Effort(value.to_owned()),
                _ => CodexSetting::ServiceTier(value.to_owned()),
            }
        };
        driver.configure(setting);
        self.changed().await;
        Ok(())
    }

    /// The settings changed: clients read a snapshot, and the server saves
    /// them for the next launch.
    async fn changed(&self) {
        {
            let mut projection = self.projection.lock().await;
            let transcript = projection.transcript();
            transcript.publish(Change::Pending);
            self.sink.send(transcript.take_events());
        }
        self.sink.announce();
    }

    /// `/fast`, `/fast on` or `/fast off`: a model's faster tier.
    async fn fast(&self, argument: &str) -> Result<Value, String> {
        let driver = self.driver.get()?;
        let controls = self.controls(&driver).await;
        let speed = controls
            .selectors
            .iter()
            .find(|control| control.id == "speed");
        let Some((speed, fast)) = speed.and_then(|speed| {
            let fast = speed
                .options
                .iter()
                .find(|option| option.value != "default")?;
            Some((speed, fast))
        }) else {
            return Err("This model has no Fast mode".into());
        };
        let enable = match argument.to_lowercase().as_str() {
            "" => speed.value == "default",
            "on" => true,
            "off" => false,
            _ => return Err("Use /fast, /fast on, or /fast off".into()),
        };
        let tier = if enable {
            fast.value.as_str()
        } else {
            "default"
        };
        driver.configure(CodexSetting::ServiceTier(tier.to_owned()));
        self.changed().await;
        outcome(PromptOutcome::Accepted {
            message_id: None,
            turn_id: None,
            queued: false,
        })
    }

    async fn slash(&self, name: &str, text: &str) -> Result<Value, String> {
        let driver = self.driver.get()?;
        let argument = text.trim();
        match name {
            "compact" => Self::started(driver.compact().await),
            "fast" => self.fast(argument).await,
            "review" => Self::started(driver.review(review_target(argument)).await),
            "rename" if argument.is_empty() => Err("Give the new name after /rename".into()),
            "rename" => Self::started(driver.rename(argument).await),
            "goal" => {
                let word = argument.to_lowercase();
                let action = match word.as_str() {
                    "clear" => GoalAction::Clear,
                    "pause" => GoalAction::Pause,
                    "resume" => GoalAction::Resume,
                    _ => GoalAction::Set,
                };
                self.goal(action, Some(argument.to_owned())).await
            }
            "shell" if self.remote_cwd.is_some() => {
                Err("Host /shell is disabled in Sprites sandboxes".into())
            }
            "shell" if argument.is_empty() => Err("Give a shell command after /shell".into()),
            "shell" => Self::started(driver.shell(argument).await),
            "undo" => {
                driver.undo().await.map_err(|error| error.to_string())?;
                self.reseed(&driver).await?;
                outcome(PromptOutcome::Accepted {
                    message_id: None,
                    turn_id: None,
                    queued: false,
                })
            }
            _ => Err("Unknown Codex slash command".into()),
        }
    }

    async fn goal(&self, action: GoalAction, objective: Option<String>) -> Result<Value, String> {
        let driver = self.driver.get()?;
        let result = match action {
            GoalAction::Set => match objective.as_deref().map(str::trim) {
                Some(objective) if !objective.is_empty() => driver.set_goal(objective).await,
                _ => return Err("Describe the goal after /goal".into()),
            },
            GoalAction::Pause => driver.goal_action(codex::GoalAction::Pause).await,
            GoalAction::Resume => driver.goal_action(codex::GoalAction::Resume).await,
            GoalAction::Clear => driver.goal_action(codex::GoalAction::Clear).await,
        };
        Self::started(result)
    }

    /// The history changed underneath the projection, as after `/undo`:
    /// reads it again in a new epoch, so the controller starts over.
    async fn reseed(&self, driver: &CodexDriver) -> Result<(), String> {
        let mut projection = self.projection.lock().await;
        let mut fresh = CodexProjection::new(self.thread_id.clone(), self.images.clone());
        fresh.set_answered_plan(lock(&self.answered_plan).clone());
        fresh
            .seed(driver)
            .await
            .map_err(|error| error.to_string())?;
        *projection = fresh;
        self.sink.renew();
        let transcript = projection.transcript();
        transcript.take_events();
        // An event in the new epoch tells a subscribed controller to resync.
        transcript.publish(Change::Pending);
        self.sink.send(transcript.take_events());
        Ok(())
    }

    /// Codex's TUI asks whether to implement a proposed plan. Approving
    /// leaves Plan mode and asks Codex to implement it; keeping planning
    /// sends the note, if any, as the next Plan mode prompt.
    async fn answer_plan(
        &self,
        plan_id: &str,
        approved: bool,
        note: &str,
    ) -> Result<Value, String> {
        let driver = self.driver.get()?;
        let before = {
            let mut answered = lock(&self.answered_plan);
            if answered.as_deref() == Some(plan_id) {
                return Err("This plan was already answered".into());
            }
            answered.replace(plan_id.to_owned())
        };
        let mode = driver.snapshot().settings.mode;
        self.show_answered_plan(Some(plan_id.to_owned())).await;
        if approved {
            driver.configure(CodexSetting::Mode(CollaborationMode::Default));
        }
        self.changed().await;
        let text = match (approved, note) {
            (true, "") => "Implement the plan.".to_owned(),
            (true, note) => format!("Implement the plan. {note}"),
            (false, "") => return Ok(json!({})),
            (false, note) => note.to_owned(),
        };
        let prompt = CodexPrompt {
            text,
            ..CodexPrompt::default()
        };
        match driver.prompt(prompt).await {
            Ok(_) => Ok(json!({})),
            // Asking again could send the answer twice.
            Err(CodexError::Uncertain(error)) => Err(format!(
                "Codex may not have received your answer to the plan. Check the conversation before sending it again. {error}"
            )),
            // It never arrived, so the plan still needs an answer.
            Err(error) => {
                lock(&self.answered_plan).clone_from(&before);
                if approved {
                    driver.configure(CodexSetting::Mode(mode));
                }
                self.show_answered_plan(before).await;
                self.changed().await;
                Err(match error {
                    CodexError::Busy { .. } => {
                        "Codex can't take your answer until its current turn ends. Answer the plan again then.".into()
                    }
                    error => error.to_string(),
                })
            }
        }
    }

    async fn show_answered_plan(&self, plan: Option<String>) {
        let mut projection = self.projection.lock().await;
        projection.set_answered_plan(plan);
        self.sink.send(projection.transcript().take_events());
    }

    async fn permission(
        &self,
        request_id: &str,
        reply: harness_host::PermissionReply,
    ) -> Result<Value, String> {
        if let Some(plan_id) = request_id.strip_prefix(PLAN_REQUEST) {
            let (approved, note) = match &reply {
                harness_host::PermissionReply::Reject { message } => {
                    (false, message.as_deref().unwrap_or_default().trim())
                }
                _ => (true, ""),
            };
            return self.answer_plan(plan_id, approved, note).await;
        }
        self.driver
            .get()?
            .answer_permission(request_id, &PermissionReply::from(reply))
            .map(|()| json!({}))
            .map_err(|error| error.to_string())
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
            let form = CodexProjection::form(&driver.snapshot(), request_id)
                .ok_or_else(|| "Codex input request is no longer pending".to_owned())?;
            form.content(answer)
                .map_err(|error| error.to_string())?
                .map(Value::Object)
        } else {
            None
        };
        driver
            .answer_form(request_id, action, content)
            .map_err(|error| error.to_string())
    }

    /// A subagent thread stops by interrupting its own turn; a background
    /// terminal by terminating its process.
    async fn stop_task(&self, task_id: &str) -> Result<(), String> {
        let driver = self.driver.get()?;
        let terminal = self
            .projection
            .lock()
            .await
            .terminal(task_id)
            .map(str::to_owned);
        match terminal {
            Some(process) => driver.terminate_terminal(&process).await,
            None if task_id == self.thread_id => {
                return Err("That subagent has no running turn".into());
            }
            None => driver.interrupt_subagent(task_id).await,
        }
        .map_err(|error| error.to_string())
    }
}

impl Pumped for Codex {
    type Event = patterm_harness::Event<codex::CodexEvent>;

    fn ends(event: &Self::Event) -> bool {
        matches!(event.event, codex::CodexEvent::Exited { .. })
    }

    async fn apply(&self, event: Self::Event) -> bool {
        if let codex::CodexEvent::Notification { method, params } = &event.event
            && method.starts_with("thread/realtime/")
            && let Value::Object(params) = params
        {
            self.sink.realtime(method, params);
        }
        let driver = self.driver.get().ok().map(|driver| driver.snapshot());
        let mut projection = self.projection.lock().await;
        if let Some(driver) = &driver {
            projection.apply(&event, driver);
        }
        let transcript = projection.transcript();
        self.sink.send(transcript.take_events());
        transcript.has_appends()
    }

    async fn flush(&self) {
        let mut projection = self.projection.lock().await;
        let transcript = projection.transcript();
        transcript.flush_appends();
        self.sink.send(transcript.take_events());
    }
}

impl Live for Codex {
    fn native_id(&self) -> String {
        self.thread_id.clone()
    }

    fn status(&self) -> DeliveryStatus {
        self.driver.get().map_or(DeliveryStatus::Error, |driver| {
            CodexProjection::status(&driver.snapshot())
        })
    }

    fn snapshot(&self) -> Boxed<'_, Result<Snapshot, String>> {
        Box::pin(async move {
            let driver = self.driver.get()?;
            let mut projection = self.projection.lock().await;
            projection.refresh(&driver).await;
            let snapshot = projection.snapshot(&driver.snapshot());
            self.sink.send(projection.transcript().take_events());
            Ok(snapshot)
        })
    }

    fn older<'a>(&'a self, cursor: &'a str) -> Boxed<'a, Result<OlderPage, String>> {
        Box::pin(async move {
            let driver = self.driver.get()?;
            let projection = self.projection.lock().await;
            projection
                .older(&driver, cursor)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn command(&self, command: Command) -> Boxed<'_, Result<Value, String>> {
        Box::pin(async move {
            let done = |result: Result<(), CodexError>| {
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
                    let state = match self.driver.get()?.delivery(&client_message_id).await {
                        Ok(Delivery::Accepted) => "accepted",
                        Ok(Delivery::Unknown) => "unknown",
                        Err(error) => return Err(error.to_string()),
                    };
                    Ok(json!({ "state": state }))
                }
                Command::Interrupt => done(self.driver.get()?.interrupt().await),
                Command::Permission { request_id, reply } => {
                    self.permission(&request_id, reply).await
                }
                Command::Question {
                    request_id,
                    answers,
                } => done(self.driver.get()?.answer_question(&request_id, answers)),
                Command::Form {
                    request_id,
                    action,
                    content,
                } => self
                    .answer_form(&request_id, action, &content)
                    .map(|()| json!({})),
                Command::Configure { selector, value } => {
                    self.configure(&selector, &value).await.map(|()| json!({}))
                }
                Command::StopTask { task_id } => self.stop_task(&task_id).await.map(|()| json!({})),
                Command::TaskOutput {
                    task_id,
                    since,
                    cursor,
                } => {
                    let driver = self.driver.get()?;
                    let output = self
                        .projection
                        .lock()
                        .await
                        .task_output(&driver, &task_id, since.as_deref(), cursor.as_deref())
                        .await
                        .map_err(|error| error.to_string())?;
                    serde_json::to_value(output).map_err(|error| error.to_string())
                }
                // Codex never names threads itself; this reports a native
                // rename from any client.
                Command::Title { .. } => {
                    let title = self
                        .driver
                        .get()?
                        .title()
                        .await
                        .map_err(|error| error.to_string())?;
                    Ok(json!({ "title": title }))
                }
                Command::Goal { action, objective } => self.goal(action, objective).await,
                Command::Compact => self.slash("compact", "").await,
                Command::Command { name, text } => self.slash(&name, &text).await,
                Command::RealtimeStart(start) => self
                    .driver
                    .get()?
                    .realtime_start(start)
                    .await
                    .map_err(|error| error.to_string()),
                Command::RealtimeStop => done(self.driver.get()?.realtime_stop().await),
                Command::RealtimeAppendAudio(chunk) => {
                    done(self.driver.get()?.realtime_append_audio(chunk).await)
                }
                Command::RealtimeAppendText { text } => {
                    match self.driver.get()?.realtime_append_text(&text).await {
                        Ok(()) => outcome(PromptOutcome::Accepted {
                            message_id: None,
                            turn_id: None,
                            queued: false,
                        }),
                        Err(error) => refused(error),
                    }
                }
                Command::UpdateQueued { .. } => Err("Codex has no prompt queue".into()),
                Command::SetAutoApprovalManaged { enabled } => {
                    self.driver
                        .get()?
                        .configure(CodexSetting::AutoApprovalManaged(enabled));
                    self.changed().await;
                    Ok(json!({}))
                }
            }
        })
    }

    fn stop(&self) -> Boxed<'_, ()> {
        Box::pin(async move {
            if let Some(driver) = self.driver.take() {
                driver.stop().await;
            }
        })
    }

    fn codex_instructions(&self) -> Option<String> {
        self.instructions.clone()
    }

    fn saved(&self) -> Option<Value> {
        let settings = self.driver.get().ok()?.snapshot().settings;
        Some(json!({
            "model": settings.model,
            "effort": settings.effort,
            "service_tier": settings.service_tier,
            "service_tier_explicit": settings.service_tier_explicit,
            "plan_mode": settings.mode == CollaborationMode::Plan,
            "answered_plan": *lock(&self.answered_plan),
        }))
    }
}

/// Codex's TUI inserts file paths as plain text, quoted when they hold
/// whitespace, so references and non-image attachments ride in the text
/// while images go as `localImage` items. A video's path goes with a note
/// saying what it is.
fn prompt_text(prompt: &harness_host::Prompt) -> String {
    let mut text = prompt.text.clone();
    let mut append = Vec::new();
    for reference in &prompt.references {
        let path = &reference.relative_path;
        text = replace_reference_token(&text, path, &quoted_path(path));
        if !contains_plain_path(&text, path) {
            append.push(quoted_path(path));
        }
    }
    for attachment in &prompt.attachments {
        if attachment.mime.starts_with("image/") {
            continue;
        }
        // Codex takes no video, so it's told where the file is.
        if is_video(attachment) {
            append.push(video_note(attachment, false));
            continue;
        }
        let path = attachment.path.to_string_lossy();
        if !contains_plain_path(&text, &path) {
            append.push(quoted_path(&path));
        }
    }
    std::iter::once(text.trim().to_owned())
        .chain(append)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn review_target(argument: &str) -> ReviewTarget {
    let words: Vec<&str> = argument.split_whitespace().collect();
    match words.as_slice() {
        [] => ReviewTarget::UncommittedChanges,
        [kind, branch] if kind.eq_ignore_ascii_case("base") => {
            ReviewTarget::BaseBranch((*branch).to_owned())
        }
        [kind, sha]
            if kind.eq_ignore_ascii_case("commit")
                && (7..=40).contains(&sha.len())
                && sha.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
        {
            ReviewTarget::Commit((*sha).to_owned())
        }
        _ => ReviewTarget::Custom(argument.to_owned()),
    }
}

/// A failed `turn/start` or native request: maybe sent, refused while a
/// turn that takes no input runs, or refused outright.
fn refused(error: CodexError) -> Result<Value, String> {
    match error {
        CodexError::Uncertain(error) => outcome(PromptOutcome::Uncertain { error }),
        CodexError::Busy { kind, message } => outcome(PromptOutcome::Busy {
            turn_kind: kind,
            error: message,
        }),
        error => Err(error.to_string()),
    }
}

fn outcome(outcome: PromptOutcome) -> Result<Value, String> {
    serde_json::to_value(outcome).map_err(|error| error.to_string())
}
