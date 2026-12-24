//! Launching app-server, connecting to it, and starting or resuming the
//! agent's thread.

use std::path::Path;

use super::*;

/// Where [`CodexLaunch::identity`] is written. MCP launch settings name this
/// path in `PATTERM_MCP_IDENTITY_FILE`; the file stays until the driver
/// stops, for helpers Codex runs late.
pub fn identity_file(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join(IDENTITY)
}

const IDENTITY: &str = "identity";

impl CodexDriver {
    /// Launches app-server and starts or resumes the thread. Events arrive
    /// on the returned channel until the driver is stopped; its only reader
    /// is the host that owns the driver, which must keep draining it.
    pub async fn start(
        launch: CodexLaunch,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Event<CodexEvent>>), CodexError> {
        let (events, receiver) = mpsc::unbounded_channel();
        let state = Arc::new_cyclic(|weak| {
            Mutex::new(State {
                weak: weak.clone(),
                events,
                revision: 0,
                child: None,
                socket: None,
                files: Vec::new(),
                stderr: String::new(),
                exited: false,
                exit_waiters: Vec::new(),
                next_id: 0,
                requests: HashMap::new(),
                pending: Vec::new(),
                thread_id: String::new(),
                settings: launch.settings.clone(),
                own: (CodexStatus::Idle, None),
                emitted: None,
                threads: threads::Threads::default(),
                usage: CodexUsage::default(),
                goal: None,
                mcp_failures: Vec::new(),
                early_mcp: Vec::new(),
                reported_mcp: BoundedSet::default(),
                models: None,
                realtime_wait: None,
                realtime_stop_wait: None,
            })
        });
        // Dropping the driver on any failure below ends app-server.
        let driver = Self { state };
        let started = driver.launch(&launch).await;
        let started = match started {
            Ok(()) => driver.open_thread(&launch).await,
            Err(error) => Err(error),
        };
        if let Err(error) = started {
            let detail = lock(&driver.state).stderr.trim().to_owned();
            // A launch failure shows app-server's own words and stderr:
            // nothing else says why it wouldn't start.
            return Err(match error {
                CodexError::Start(message)
                | CodexError::Rejected(message)
                | CodexError::Uncertain(message) => CodexError::Start(if detail.is_empty() {
                    message
                } else {
                    format!("{message}: {detail}")
                }),
                error => error,
            });
        }
        driver.read_goal();
        Ok((driver, receiver))
    }

    async fn launch(&self, launch: &CodexLaunch) -> Result<(), CodexError> {
        if let Some(identity) = &launch.identity
            && (identity.is_empty()
                || launch
                    .config
                    .iter()
                    .any(|value| value.contains(identity.as_str())))
        {
            return Err(CodexError::IdentityInArgv);
        }
        if let Some(key) = launch
            .config
            .iter()
            .find_map(|entry| inline_mcp_secret(entry))
        {
            return Err(CodexError::InlineMcpSecret(key));
        }
        let mut files = Vec::new();
        if let Some(identity) = &launch.identity {
            let written =
                crate::replace_private(&launch.runtime_dir, IDENTITY, identity.as_bytes());
            files.push(written.map_err(CodexError::Spawn)?);
        }
        let socket = cfg!(unix).then(|| launch.runtime_dir.join("sock"));
        if let Some(socket) = &socket {
            std::fs::create_dir_all(&launch.runtime_dir).map_err(CodexError::Spawn)?;
            let _ = std::fs::remove_file(socket);
            files.push(socket.clone());
        }
        lock(&self.state).files = files;

        let mut command = patterm_platform::command::command(
            &launch.executable,
            launch.env.iter().map(|(key, value)| (key, value)),
        );
        let reviewer_config = if launch.settings.auto_approval_managed {
            "approvals_reviewer=\"user\""
        } else {
            "approvals_reviewer=\"auto_review\""
        };
        command.current_dir(&launch.cwd).args([
            "-c",
            "approval_policy=\"on-request\"",
            "-c",
            reviewer_config,
        ]);
        for value in &launch.config {
            command.args(["-c", value]);
        }
        let settings = &launch.settings;
        for (key, value) in [
            ("model", &settings.model),
            ("model_reasoning_effort", &settings.effort),
            ("service_tier", &settings.service_tier),
        ] {
            if let Some(value) = value {
                command.args(["-c", &format!("{key}={}", json!(value))]);
            }
        }
        let listen = socket.as_ref().map_or_else(
            || "stdio://".to_owned(),
            |socket| format!("unix://{}", socket.display()),
        );
        command.args(["app-server", "--listen", &listen]);

        let weak = Arc::downgrade(&self.state);
        let child = Child::spawn(command, MAX_FRAME, launch.capture.as_ref(), move |output| {
            if let Some(state) = weak.upgrade() {
                lock(&state).output(output);
            }
        })
        .map_err(CodexError::Spawn)?;
        lock(&self.state).child = Some(child);
        #[cfg(unix)]
        if let Some(socket) = &socket {
            self.connect(socket).await?;
        }
        self.call(
            "initialize",
            json!({
                "clientInfo": { "name": "patterm-desktop", "title": "Patterm", "version": "1" },
                "capabilities": { "experimentalApi": true, "requestAttestation": false },
            }),
        )
        .await
        .map(drop)
        .map_err(|failure| CodexError::Start(failure.message))
    }

    #[cfg(unix)]
    async fn connect(&self, socket: &Path) -> Result<(), CodexError> {
        use futures_util::{SinkExt as _, StreamExt as _};
        use tokio_tungstenite::tungstenite::Message;

        for _ in 0..100 {
            if socket.exists() || lock(&self.state).exited {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if lock(&self.state).exited {
            return Err(CodexError::Start(
                "Codex app-server exited during startup".into(),
            ));
        }
        let stream = tokio::net::UnixStream::connect(socket)
            .await
            .map_err(|_| CodexError::Start("Codex app-server did not create its socket".into()))?;
        let (socket, _) = tokio_tungstenite::client_async("ws://localhost/", stream)
            .await
            .map_err(|error| CodexError::Start(error.to_string()))?;
        let (mut sink, mut stream) = socket.split();
        let (writer, mut lines) = mpsc::unbounded_channel::<String>();
        lock(&self.state).socket = Some(writer);
        tokio::spawn(async move {
            while let Some(line) = lines.recv().await {
                if sink.send(Message::Text(line.into())).await.is_err() {
                    break;
                }
            }
        });
        let weak = Arc::downgrade(&self.state);
        tokio::spawn(async move {
            while let Some(Ok(message)) = stream.next().await {
                let Some(state) = weak.upgrade() else {
                    return;
                };
                let mut state = lock(&state);
                match message {
                    Message::Text(text) => {
                        if let Some(child) = &state.child {
                            child.record('<', &text);
                        }
                        state.receive(&text);
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            if let Some(state) = weak.upgrade() {
                let mut state = lock(&state);
                let reason = "Codex app-server disconnected";
                state.exit(reason, reason);
                state.terminate();
            }
        });
        Ok(())
    }

    async fn open_thread(&self, launch: &CodexLaunch) -> Result<(), CodexError> {
        let tier = launch.settings.service_tier.as_ref();
        let reviewer = if launch.settings.auto_approval_managed {
            "user"
        } else {
            "auto_review"
        };
        let (method, mut params) = match &launch.resume_id {
            Some(thread) => (
                "thread/resume",
                json!({
                    "threadId": thread, "cwd": launch.cwd, "developerInstructions": launch.context,
                    "approvalPolicy": "on-request", "approvalsReviewer": reviewer, "excludeTurns": true,
                }),
            ),
            None => (
                "thread/start",
                json!({
                    "cwd": launch.cwd, "developerInstructions": launch.context, "ephemeral": false,
                    "approvalPolicy": "on-request", "approvalsReviewer": reviewer,
                }),
            ),
        };
        if let Some(tier) = tier {
            params["serviceTier"] = json!(tier);
        }
        let response =
            self.call(method, params)
                .await
                .map_err(|failure| match &launch.resume_id {
                    Some(thread) if failure.is_unmaterialised(thread) => CodexError::Unmaterialised,
                    _ => failure.into_error(),
                })?;
        let Some(thread) = response["thread"]["id"].as_str() else {
            return Err(CodexError::Start(
                "Codex app-server did not return a thread ID".into(),
            ));
        };
        {
            let mut state = lock(&self.state);
            state.thread_id = thread.to_owned();
            for params in std::mem::take(&mut state.early_mcp) {
                state.receive_notification("mcpServer/startupStatus/updated".to_owned(), params);
            }
        }
        if launch.resume_id.is_some() && launch.settings.model.is_none() {
            self.adopt_thread_settings(thread).await;
        }
        Ok(())
    }

    // A thread resumed without a saved model keeps the model and effort its
    // last turn ran with, rather than app-server's defaults.
    async fn adopt_thread_settings(&self, thread_id: &str) {
        let Ok(thread) = self.read_thread(thread_id).await else {
            return;
        };
        let mut state = lock(&self.state);
        if let Some(model) = thread["model"].as_str().filter(|model| !model.is_empty()) {
            state.settings.model = Some(model.to_owned());
            if state.settings.effort.is_none() {
                state.settings.effort = thread["reasoningEffort"]
                    .as_str()
                    .filter(|effort| !effort.is_empty())
                    .map(str::to_owned);
            }
        }
    }

    // Notifications tell the driver of later goal changes; this reads the
    // current one in the background. Without goal support the thread has
    // none.
    fn read_goal(&self) {
        let weak = Arc::downgrade(&self.state);
        let reply = {
            let mut state = lock(&self.state);
            let params = json!({ "threadId": state.thread_id });
            state.request("thread/goal/get", &params)
        };
        tokio::spawn(async move {
            let goal = match reply.await {
                Ok(Ok(response)) => threads::goal(&response["goal"]),
                _ => None,
            };
            if let Some(state) = weak.upgrade() {
                let mut state = lock(&state);
                if state.goal.is_none() {
                    state.goal = Some(goal.clone());
                    if goal.is_some() {
                        state.emit(CodexEvent::Goal(goal));
                    }
                }
            }
        });
    }
}

/// The key of a `-c` override that would put MCP credentials on the command
/// line: an inline `env` table or entry, inline `http_headers`, a
/// `bearer_token`, or a whole server or server table, which could hold any
/// of them. See [`CodexLaunch::config`] for where such values go instead.
pub(super) fn inline_mcp_secret(entry: &str) -> Option<String> {
    let key = toml_key(entry)?;
    let segments = key_segments(key);
    let carries = |segment: &str| matches!(segment, "env" | "http_headers" | "bearer_token");
    (segments.first().map(String::as_str) == Some("mcp_servers")
        && (segments.len() <= 2 || segments[2..].iter().any(|segment| carries(segment))))
    .then(|| key.trim().to_owned())
}

// The key of `key=value`: up to the first `=` outside quotes.
fn toml_key(entry: &str) -> Option<&str> {
    let mut quote = None;
    for (index, character) in entry.char_indices() {
        match (quote, character) {
            (None, '"' | '\'') => quote = Some(character),
            (Some(open), _) if character == open => quote = None,
            (None, '=') => return Some(&entry[..index]),
            _ => {}
        }
    }
    None
}

// A dotted TOML key's segments, unquoted.
fn key_segments(key: &str) -> Vec<String> {
    let mut segments = vec![String::new()];
    let mut quote = None;
    for character in key.chars() {
        match (quote, character) {
            (None, '"' | '\'') => quote = Some(character),
            (Some(open), _) if character == open => quote = None,
            (None, '.') => segments.push(String::new()),
            (None, ' ' | '\t') => {}
            (_, character) => segments
                .last_mut()
                .map_or((), |segment| segment.push(character)),
        }
    }
    segments
}
