//! The CLI process and the control channel to it.

use super::*;

impl State {
    pub(super) fn start_process(&mut self, force_resume: bool) -> Result<(), ClaudeError> {
        let command = self.command(force_resume)?;
        // A new process starts with nothing of its predecessor's, even one
        // whose input closed but has not exited yet.
        self.forget_process();
        self.generation += 1;
        let generation = self.generation;
        let weak = self.weak.clone();
        let child = Child::spawn(
            command,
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

    pub(super) fn command(&self, force_resume: bool) -> Result<Command, ClaudeError> {
        let launch = &self.launch;
        let mut command = patterm_platform::command::command(
            &launch.executable,
            launch.env.iter().map(|(key, value)| (key, value)),
        );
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
        // The context always goes through an owner-only file: it carries
        // shared memory, private bot instructions and handoffs, which must
        // never appear in process arguments. Each launch rewrites it, so a
        // restart that resumes reads it afresh.
        write_context(&launch.context_file, &launch.context).map_err(ClaudeError::Spawn)?;
        command
            .arg("--append-system-prompt-file")
            .arg(&launch.context_file);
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
        command.current_dir(&launch.cwd);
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

    pub(super) fn output(&mut self, generation: u64, output: Output) {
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

    pub(super) fn end_process(&mut self, failure: bool, detail: Option<String>) {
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
    pub(super) fn forget_process(&mut self) {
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
        for task in &mut self.tasks {
            if task.stoppable
                || (task.native_agent.is_some()
                    && matches!(task.status.as_str(), "running" | "pending" | "paused"))
            {
                if task.status != "stopped" {
                    task.status = "stopped".into();
                    changed = true;
                }
                task.stoppable = false;
            }
        }
        if self.prune_tasks() {
            changed = true;
        }
        if changed {
            self.emit(ClaudeEvent::Tasks);
        }
    }

    pub(super) fn stop(&mut self) {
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

    pub(super) fn write(&mut self, frame: &Outbound) -> Result<(), ClaudeError> {
        let line = serde_json::to_string(frame).map_err(|_| ClaudeError::NotRunning)?;
        match &self.child {
            Some(child) if child.writable() && child.send(line) => Ok(()),
            _ => Err(ClaudeError::NotRunning),
        }
    }

    pub(super) fn control(&mut self, request: ControlRequest) -> Result<(), ClaudeError> {
        self.control_with_id(Uuid::new_v4().to_string(), request)
    }

    pub(super) fn control_with_id(
        &mut self,
        request_id: String,
        request: ControlRequest,
    ) -> Result<(), ClaudeError> {
        self.write(&Outbound::ControlRequest {
            request_id,
            request,
        })
    }

    pub(super) fn reply(
        &mut self,
        request_id: &str,
        response: ControlReply,
    ) -> Result<(), ClaudeError> {
        self.write(&Outbound::ControlResponse {
            response: ControlResponse::Success {
                request_id: request_id.to_owned(),
                response,
            },
        })
    }

    pub(super) fn request_settings(&mut self) {
        let _ = self.control_with_id(SETTINGS_REQUEST_ID.into(), ControlRequest::GetSettings);
    }

    pub(super) fn request_title(
        &mut self,
        description: &str,
    ) -> Option<oneshot::Receiver<Option<String>>> {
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
}

/// Replaces the context file with an owner-only one in a single rename, so
/// a file left from an earlier launch with wider permissions is not reused.
fn write_context(path: &std::path::Path, context: &str) -> std::io::Result<()> {
    let (Some(directory), Some(name)) = (
        path.parent(),
        path.file_name().and_then(|name| name.to_str()),
    ) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "context file has no name",
        ));
    };
    crate::replace_private(directory, name, context.as_bytes()).map(|_| ())
}
