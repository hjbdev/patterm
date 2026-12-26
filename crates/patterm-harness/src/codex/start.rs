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
                child_exited: None,
                generation: 0,
                socket: None,
                files: Vec::new(),
                stderr: String::new(),
                exited: false,
                sandbox_violation: None,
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
                remote: None,
            })
        });
        // Dropping the driver on any failure below ends app-server.
        let driver = Self { state };
        let started = driver.launch(&launch, &[]).await;
        let disabled_mcps = match started {
            Ok(()) if launch.remote.is_some() => driver.ensure_no_host_mcp_servers(&launch).await,
            Ok(()) => Ok(Vec::new()),
            Err(error) => Err(error),
        };
        let started = match disabled_mcps {
            Ok(disabled_mcps) => match &launch.remote {
                Some(remote) => driver.register_remote(remote).await.map(|()| disabled_mcps),
                None => Ok(disabled_mcps),
            },
            Err(error) => Err(error),
        };
        let started = match started {
            Ok(disabled_mcps) => driver.open_thread(&launch, &disabled_mcps).await,
            Err(error) => Err(error),
        };
        if let Err(error) = started {
            // Give stderr a brief moment to drain when the child exited early
            // before init so safe launch diagnostics are preserved.
            if lock(&driver.state).exited && lock(&driver.state).stderr.trim().is_empty() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let identity = launch.identity.as_deref();
            let bearer = launch
                .remote
                .as_ref()
                .map(|remote| remote.auth_bearer_token.as_str());
            let detail =
                sanitize_launch_detail(lock(&driver.state).stderr.trim(), identity, bearer);
            let append_detail = |message: String| {
                let message = sanitize_launch_detail(&message, identity, bearer);
                if detail.is_empty() || message.contains(&detail) {
                    message
                } else {
                    format!("{message}: {detail}")
                }
            };
            // A launch failure shows app-server's own words and stderr:
            // nothing else says why it wouldn't start.
            return Err(match error {
                CodexError::Start(message)
                | CodexError::Rejected(message)
                | CodexError::Uncertain(message) => CodexError::Start(append_detail(message)),
                CodexError::SandboxDisconnected(message) => {
                    CodexError::SandboxDisconnected(append_detail(message))
                }
                CodexError::SandboxPolicy(message) => {
                    CodexError::SandboxPolicy(append_detail(message))
                }
                error => error,
            });
        }
        driver.read_goal();
        Ok((driver, receiver))
    }

    async fn launch(
        &self,
        launch: &CodexLaunch,
        extra_disable_config: &[String],
    ) -> Result<(), CodexError> {
        if let Some(remote) = &launch.remote {
            validate_remote_launch(launch, remote)?;
        }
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
        let generation = {
            let mut state = lock(&self.state);
            state.generation += 1;
            state.generation
        };
        let mut files = Vec::new();
        if let Some(identity) = &launch.identity {
            let written =
                crate::replace_private(&launch.runtime_dir, IDENTITY, identity.as_bytes());
            files.push(written.map_err(CodexError::Spawn)?);
        }
        // Use a distinct short socket filename per generation (`sock`, `sock2`,
        // ...) so a retiring app-server's shutdown unlink can never race the
        // replacement process or let `connect()` attach to a dying socket.
        let socket_name = if generation <= 1 {
            "sock".to_owned()
        } else {
            format!("sock{generation}")
        };
        let socket = cfg!(unix).then(|| launch.runtime_dir.join(&socket_name));
        if let Some(socket) = &socket {
            std::fs::create_dir_all(&launch.runtime_dir).map_err(CodexError::Spawn)?;
            let _ = std::fs::remove_file(socket);
            files.push(socket.clone());
        }
        lock(&self.state).files = files;

        let reviewer_config = if launch.settings.auto_approval_managed {
            "approvals_reviewer=\"user\""
        } else {
            "approvals_reviewer=\"auto_review\""
        };
        let mut command = if launch.remote.is_some() {
            let mut command = patterm_platform::command::command(
                &launch.executable,
                launch
                    .env
                    .iter()
                    .filter(|(key, _)| {
                        !crate::is_stripped_sandbox_env(key) && key != "PATTERM_MCP_IDENTITY_FILE"
                    })
                    .map(|(key, value)| (key, value)),
            );
            command.current_dir(&launch.cwd).args([
                "--disable",
                "plugins",
                "--disable",
                "remote_plugin",
                "--disable",
                "apps",
                "--disable",
                "hooks",
                "-c",
                "approval_policy=\"on-request\"",
                "-c",
                "sandbox_mode=\"workspace-write\"",
                "-c",
                reviewer_config,
            ]);
            for entry in extra_disable_config {
                command.args(["-c", entry]);
            }
            command
        } else {
            let mut command = patterm_platform::command::command(
                &launch.executable,
                launch.env.iter().map(|(key, value)| (key, value)),
            );
            command.current_dir(&launch.cwd).args([
                "-c",
                "approval_policy=\"on-request\"",
                "-c",
                reviewer_config,
            ]);
            command
        };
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

        let (exit_tx, exit_rx) = oneshot::channel::<()>();
        let exit_tx = Mutex::new(Some(exit_tx));
        let weak = Arc::downgrade(&self.state);
        let child = Child::spawn(command, MAX_FRAME, launch.capture.as_ref(), move |output| {
            if matches!(output, crate::ndjson::Output::Exited(_))
                && let Some(tx) = lock(&exit_tx).take()
            {
                let _ = tx.send(());
            }
            if let Some(state) = weak.upgrade() {
                let mut state = lock(&state);
                if state.generation == generation {
                    state.output(output);
                }
            }
        })
        .map_err(CodexError::Spawn)?;
        {
            let mut state = lock(&self.state);
            state.child = Some(child);
            state.child_exited = Some(exit_rx);
        }
        #[cfg(unix)]
        if let Some(socket) = &socket {
            self.connect(socket, generation).await?;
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
    async fn connect(&self, socket: &Path, generation: u64) -> Result<(), CodexError> {
        use futures_util::{SinkExt as _, StreamExt as _};
        use tokio_tungstenite::tungstenite::Message;

        for _ in 0..100 {
            if socket.exists() || lock(&self.state).exited {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if lock(&self.state).exited {
            let reason = lock(&self.state)
                .own
                .1
                .clone()
                .unwrap_or_else(|| "Codex app-server exited during startup".into());
            return Err(CodexError::Start(reason));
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
                if state.generation != generation {
                    return;
                }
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
                if state.generation != generation {
                    return;
                }
                let reason = "Codex app-server disconnected";
                state.exit(reason, reason);
                state.terminate();
            }
        });
        Ok(())
    }

    /// Inspects `config/read` before any thread starts (which never launches
    /// MCP servers) and ensures zero user-configured host MCP servers are
    /// enabled. If enabled servers are found, restarts `app-server` once with
    /// explicit `-c mcp_servers.<name>.enabled=false` overrides and re-verifies
    /// via `config/read`, failing closed if any server cannot be disabled.
    async fn ensure_no_host_mcp_servers(
        &self,
        launch: &CodexLaunch,
    ) -> Result<Vec<String>, CodexError> {
        let initial = self
            .call("config/read", json!({ "cwd": launch.cwd }))
            .await
            .map_err(|failure| {
                CodexError::SandboxPolicy(format!(
                    "could not verify host MCP isolation via config/read: {}",
                    failure.message
                ))
            })?;
        let enabled = enabled_mcp_servers(&initial);
        if enabled.is_empty() {
            return Ok(all_mcp_servers(&initial));
        }
        let mut disable_overrides = Vec::with_capacity(enabled.len());
        for name in &enabled {
            if !is_valid_cli_mcp_name(name) {
                return Err(CodexError::SandboxPolicy(format!(
                    "host MCP server '{name}' in Codex config cannot be disabled via CLI override; disable it before launching a Sprites sandbox"
                )));
            }
            disable_overrides.push(format!("mcp_servers.{name}.enabled=false"));
        }
        self.restart_app_server(launch, &disable_overrides).await?;
        let verified = self
            .call("config/read", json!({ "cwd": launch.cwd }))
            .await
            .map_err(|failure| {
                CodexError::SandboxPolicy(format!(
                    "could not re-verify host MCP isolation after override: {}",
                    failure.message
                ))
            })?;
        let remaining = enabled_mcp_servers(&verified);
        if !remaining.is_empty() {
            return Err(CodexError::SandboxPolicy(format!(
                "host MCP server(s) remained enabled in Codex config ({}); refusing Sprites sandbox",
                remaining.join(", ")
            )));
        }
        Ok(all_mcp_servers(&verified))
    }

    async fn restart_app_server(
        &self,
        launch: &CodexLaunch,
        extra_disable_config: &[String],
    ) -> Result<(), CodexError> {
        let (retiring_child, retiring_exit) = {
            let mut state = lock(&self.state);
            // Bump generation first so the retiring app-server's exit or
            // socket close never emits a stray CodexEvent::Exited.
            state.generation += 1;
            state.terminate();
            state.socket = None;
            (state.child.take(), state.child_exited.take())
        };
        // Wait for the retiring app-server to exit cleanly before spawning
        // the replacement so no file locks or sockets overlap.
        if let Some(exited) = retiring_exit {
            let _ = tokio::time::timeout(STOP_GRACE, exited).await;
        }
        drop(retiring_child);
        {
            let mut state = lock(&self.state);
            state.exited = false;
            state.sandbox_violation = None;
            state.requests.clear();
            state.pending.clear();
            state.early_mcp.clear();
            state.own = (CodexStatus::Idle, None);
            state.emitted = None;
            state.stderr.clear();
            state.remove_files();
        }
        self.launch(launch, extra_disable_config).await
    }

    /// Registers the remote `exec-server` over the private app-server socket
    /// and verifies it reaches `ready` before any thread opens.
    async fn register_remote(&self, remote: &CodexRemote) -> Result<(), CodexError> {
        let mut params = json!({
            "environmentId": remote.environment_id,
            "execServerUrl": remote.exec_server_url,
            "authBearerToken": remote.auth_bearer_token,
        });
        if let Some(ms) = remote.connect_timeout_ms {
            params["connectTimeoutMs"] = json!(ms);
        }
        self.call("environment/add", params)
            .await
            .map_err(|failure| {
                if failure.definitive && unsupported(&failure.message) {
                    CodexError::Unsupported
                } else {
                    CodexError::SandboxDisconnected(format!(
                        "environment/add failed: {}",
                        failure.message
                    ))
                }
            })?;
        // Trigger and wait for the exec-server connection via environment/info.
        let mut info_ok = false;
        let mut last_error = String::new();
        for attempt in 0..10 {
            if lock(&self.state).exited {
                return Err(CodexError::SandboxDisconnected(
                    "Codex app-server exited while connecting to remote exec-server".into(),
                ));
            }
            match self
                .call(
                    "environment/info",
                    json!({ "environmentId": remote.environment_id }),
                )
                .await
            {
                Ok(_) => {
                    info_ok = true;
                    break;
                }
                Err(failure) if failure.definitive && unsupported(&failure.message) => {
                    return Err(CodexError::Unsupported);
                }
                Err(failure) => {
                    last_error = failure.message;
                    if attempt < 9 {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
            }
        }
        if !info_ok {
            return Err(CodexError::SandboxDisconnected(format!(
                "remote exec-server '{}' did not become reachable: {last_error}",
                remote.environment_id
            )));
        }
        self.assert_remote_ready(&remote.environment_id).await
    }

    /// Fails closed unless Codex reports the remote environment as `ready`.
    pub(super) async fn assert_remote_ready(&self, environment_id: &str) -> Result<(), CodexError> {
        let reply = self
            .call(
                "environment/status",
                json!({ "environmentId": environment_id }),
            )
            .await
            .map_err(|failure| {
                if failure.definitive && unsupported(&failure.message) {
                    CodexError::Unsupported
                } else {
                    CodexError::SandboxDisconnected(format!(
                        "environment/status failed for '{environment_id}': {}",
                        failure.message
                    ))
                }
            })?;
        let status = reply
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        if status != "ready" {
            let detail = reply
                .get("error")
                .and_then(Value::as_str)
                .filter(|error| !error.is_empty())
                .map(|error| format!(" ({error})"))
                .unwrap_or_default();
            return Err(CodexError::SandboxDisconnected(format!(
                "remote environment '{environment_id}' is '{status}'{detail}; refusing local fallback"
            )));
        }
        Ok(())
    }

    /// Verifies via `thread/read` that the thread's sticky environments remain
    /// exclusively bound to the expected remote `(environment_id, remote_cwd)`.
    pub(super) async fn assert_thread_remote_environment(
        &self,
        thread_id: &str,
        remote: &BoundRemote,
    ) -> Result<(), CodexError> {
        let thread = self.read_thread(thread_id).await.map_err(|error| {
            CodexError::SandboxPolicy(format!(
                "could not verify remote thread environment via thread/read: {error}"
            ))
        })?;
        validate_thread_environments(
            &json!({ "thread": thread }),
            &remote.environment_id,
            &remote.remote_cwd,
        )
    }

    async fn open_thread(
        &self,
        launch: &CodexLaunch,
        disabled_mcps: &[String],
    ) -> Result<(), CodexError> {
        let tier = launch.settings.service_tier.as_ref();
        let model = launch.settings.model.as_ref();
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
        if let Some(model) = model {
            params["model"] = json!(model);
        }
        if let Some(remote) = &launch.remote {
            params["approvalPolicy"] = json!("on-request");
            params["approvalsReviewer"] = json!(reviewer);
            params["sandbox"] = json!("workspace-write");
            if !disabled_mcps.is_empty() {
                let mut disabled = Map::new();
                for name in disabled_mcps {
                    disabled.insert(name.clone(), json!({ "enabled": false }));
                }
                params["config"] = json!({ "mcp_servers": disabled });
            }
            if launch.resume_id.is_none() {
                params["environments"] = json!([{
                    "environmentId": remote.environment_id,
                    "cwd": remote.remote_cwd,
                }]);
            }
        }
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
        if let Some(remote) = &launch.remote {
            if launch.resume_id.is_some() {
                // `thread/resume` does not accept `environments` and restores
                // the default local + remote list. Immediately replace sticky
                // environments via `thread/settings/update` and verify via
                // `thread/read` before accepting any turn.
                if response.pointer("/sandbox/type").and_then(Value::as_str)
                    == Some("dangerFullAccess")
                    || response
                        .pointer("/thread/sandbox/type")
                        .and_then(Value::as_str)
                        == Some("dangerFullAccess")
                {
                    return Err(CodexError::SandboxPolicy(
                        "Codex resumed with dangerFullAccess sandbox policy; refusing session"
                            .into(),
                    ));
                }
                let mut update = json!({
                    "threadId": thread,
                    "approvalPolicy": "on-request",
                    "approvalsReviewer": reviewer,
                    "sandboxPolicy": workspace_write_policy(&remote.remote_cwd),
                    "environments": [{
                        "environmentId": remote.environment_id,
                        "cwd": remote.remote_cwd,
                    }],
                });
                if let Some(model) = model {
                    update["model"] = json!(model);
                }
                if let Some(effort) = &launch.settings.effort {
                    update["effort"] = json!(effort);
                }
                if let Some(tier) = tier {
                    update["serviceTier"] = json!(tier);
                }
                self.call("thread/settings/update", update)
                    .await
                    .map_err(|failure| {
                        CodexError::SandboxPolicy(format!(
                            "could not bind resumed thread to sole remote environment: {}",
                            failure.message
                        ))
                    })?;
                let bound = BoundRemote {
                    environment_id: remote.environment_id.clone(),
                    remote_cwd: remote.remote_cwd.clone(),
                };
                self.assert_thread_remote_environment(thread, &bound)
                    .await?;
            } else {
                validate_thread_environments(
                    &response,
                    &remote.environment_id,
                    &remote.remote_cwd,
                )?;
            }
        }
        {
            let mut state = lock(&self.state);
            state.thread_id = thread.to_owned();
            state.remote = launch.remote.as_ref().map(|remote| BoundRemote {
                environment_id: remote.environment_id.clone(),
                remote_cwd: remote.remote_cwd.clone(),
            });
            for params in std::mem::take(&mut state.early_mcp) {
                state.receive_notification("mcpServer/startupStatus/updated".to_owned(), params);
            }
            if let Some(violation) = state.sandbox_violation.clone() {
                return Err(CodexError::SandboxPolicy(violation));
            }
            if state.exited {
                let reason = state
                    .own
                    .1
                    .clone()
                    .unwrap_or_else(|| "Codex app-server exited while opening thread".into());
                return Err(CodexError::Start(reason));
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

/// Strips any launch secrets (bearer token / identity) from stderr text
/// before surfacing safe launch diagnostics.
fn sanitize_launch_detail(
    detail: &str,
    identity: Option<&str>,
    bearer_token: Option<&str>,
) -> String {
    let mut safe = detail.to_owned();
    for secret in [identity, bearer_token].into_iter().flatten() {
        if !secret.is_empty() {
            safe = safe.replace(secret, "<redacted>");
        }
    }
    safe
}

/// Returns the `SandboxPolicy` JSON for remote `workspaceWrite` scoped to
/// `remote_cwd` plus `<remote_cwd>/.git` so Git-backed Sprites can run
/// `git add`, `git commit`, and `git branch` without escalating to
/// `dangerFullAccess` or requiring unsandboxed retries. Codex's Linux
/// `exec-server` accepts a non-existent `.git` entry cleanly for empty-folder
/// sandboxes while keeping `networkAccess: false` and the rest of the Sprite
/// filesystem read-only.
pub(super) fn workspace_write_policy(remote_cwd: &str) -> Value {
    let git_dir = if remote_cwd == "/" {
        "/.git".to_owned()
    } else {
        format!("{}/.git", remote_cwd.trim_end_matches('/'))
    };
    json!({
        "type": "workspaceWrite",
        "writableRoots": [remote_cwd, git_dir],
        "networkAccess": false,
    })
}

/// Server names in `config/read` that are not explicitly disabled (`enabled: false`).
pub(super) fn enabled_mcp_servers(config_read: &Value) -> Vec<String> {
    let Some(servers) = config_read
        .pointer("/config/mcp_servers")
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    let mut enabled: Vec<String> = servers
        .iter()
        .filter(|(_, entry)| entry.get("enabled").and_then(Value::as_bool) != Some(false))
        .map(|(name, _)| name.clone())
        .collect();
    enabled.sort();
    enabled
}

fn all_mcp_servers(config_read: &Value) -> Vec<String> {
    let Some(servers) = config_read
        .pointer("/config/mcp_servers")
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    let mut names: Vec<String> = servers.keys().cloned().collect();
    names.sort();
    names
}

/// Codex's `-c` parser splits dotted paths even inside quotes, so only bare
/// TOML key names can be safely overridden via `-c mcp_servers.<name>.enabled=false`.
pub(super) fn is_valid_cli_mcp_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Validates a remote Sprites Codex launch before spawning `app-server`.
/// Fails closed if any local MCP server, identity, sandbox override, or token
/// leak is present.
pub(super) fn validate_remote_launch(
    launch: &CodexLaunch,
    remote: &CodexRemote,
) -> Result<(), CodexError> {
    if remote.environment_id.is_empty()
        || remote.environment_id.len() > 128
        || remote
            .environment_id
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(CodexError::SandboxPolicy(
            "remote environment_id must be a non-empty identifier without whitespace".into(),
        ));
    }
    if remote.exec_server_url.is_empty()
        || remote
            .exec_server_url
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
        || !(remote.exec_server_url.starts_with("ws://127.0.0.1:")
            || remote.exec_server_url.starts_with("ws://[::1]:")
            || remote.exec_server_url.starts_with("ws://localhost:"))
    {
        return Err(CodexError::SandboxPolicy(
            "remote exec_server_url must be a loopback ws:// endpoint".into(),
        ));
    }
    if remote.auth_bearer_token.is_empty() || remote.auth_bearer_token.chars().any(char::is_control)
    {
        return Err(CodexError::SandboxPolicy(
            "remote auth_bearer_token must be non-empty".into(),
        ));
    }
    if remote.remote_cwd.is_empty()
        || !remote.remote_cwd.starts_with('/')
        || remote.remote_cwd.chars().any(char::is_control)
    {
        return Err(CodexError::SandboxPolicy(
            "remote_cwd must be an absolute path inside the Sprite".into(),
        ));
    }
    if launch.identity.is_some() {
        return Err(CodexError::SandboxPolicy(
            "local Patterm MCP identity is forbidden in sandboxed Codex launches".into(),
        ));
    }
    for entry in &launch.config {
        if entry.contains(remote.auth_bearer_token.as_str()) {
            return Err(CodexError::SandboxPolicy(
                "remote exec-server bearer token must not appear in Codex CLI config".into(),
            ));
        }
        if let Some(key) = toml_key(entry) {
            let segments = key_segments(key);
            if let Some(first) = segments.first().map(String::as_str)
                && matches!(
                    first,
                    "mcp_servers" | "sandbox_mode" | "approval_policy" | "approvals_reviewer"
                )
            {
                return Err(CodexError::SandboxPolicy(format!(
                    "disallowed Codex override '{key}' in sandboxed launch"
                )));
            }
        }
    }
    for (key, value) in &launch.env {
        if value.contains(remote.auth_bearer_token.as_str()) {
            return Err(CodexError::SandboxPolicy(format!(
                "remote exec-server bearer token must not appear in Codex env '{key}'"
            )));
        }
    }
    Ok(())
}

/// Asserts that `thread/start` or `thread/resume` confirmed the exact sole
/// remote environment and did not escalate to `dangerFullAccess`.
pub(super) fn validate_thread_environments(
    response: &Value,
    environment_id: &str,
    remote_cwd: &str,
) -> Result<(), CodexError> {
    let envs = response
        .pointer("/thread/environments")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            CodexError::SandboxPolicy(
                "Codex did not confirm thread.environments; refusing local fallback".into(),
            )
        })?;
    if envs.len() != 1 {
        return Err(CodexError::SandboxPolicy(format!(
            "Codex must bind exactly one remote environment, got {}",
            envs.len()
        )));
    }
    let actual_env_id = envs[0]
        .get("environmentId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let actual_cwd = envs[0].get("cwd").and_then(Value::as_str).unwrap_or("");
    if actual_env_id != environment_id || actual_cwd != remote_cwd {
        return Err(CodexError::SandboxPolicy(format!(
            "Codex confirmed unexpected environment (expected id='{environment_id}' cwd='{remote_cwd}', got id='{actual_env_id}' cwd='{actual_cwd}')"
        )));
    }
    if response.pointer("/sandbox/type").and_then(Value::as_str) == Some("dangerFullAccess")
        || response
            .pointer("/thread/sandbox/type")
            .and_then(Value::as_str)
            == Some("dangerFullAccess")
    {
        return Err(CodexError::SandboxPolicy(
            "Codex returned dangerFullAccess sandbox policy; refusing session".into(),
        ));
    }
    Ok(())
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
