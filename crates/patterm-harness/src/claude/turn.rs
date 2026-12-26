//! Frames that start, end and interrupt turns, and the requests a person answers.

use super::*;

impl State {
    pub(super) fn find_pending(&self, request_id: &str) -> Option<&ClaudePending> {
        self.pending
            .iter()
            .find(|pending| pending.request_id() == request_id)
    }

    pub(super) fn receive(&mut self, line: &str) {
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

    pub(super) fn handle(&mut self, frame: &Inbound) {
        let Inbound::Known(frame) = frame else {
            self.count_unhandled(frame.kind());
            return;
        };
        match frame {
            Frame::Assistant(assistant) => {
                self.acknowledge(assistant.user_message_uuid.as_deref());
                self.observe_assistant_native(assistant);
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
                self.observe_user_native(user);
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
                self.checking_remote_requests.remove(&cancel.request_id);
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

    pub(super) fn receive_response(&mut self, response: &InboundResponse) {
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
                if self.launch.remote.is_some()
                    && matches!(mode.as_str(), "bypassPermissions" | "auto" | "dontAsk")
                {
                    self.fail_sandbox_policy(format!(
                        "Claude initialized with disallowed permission mode '{mode}' in Sprites sandbox"
                    ));
                    return;
                }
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
    pub(super) fn receive_control_request(&mut self, frame: &ControlRequestFrame) {
        let request_id = frame.request_id.clone();
        let pending = match &frame.request {
            InboundRequest::Known(InboundRequestKind::CanUseTool(request)) => {
                if let Some(remote) = &self.launch.remote {
                    if let Err(reason) = self.check_remote_tool_policy(request, remote) {
                        let _ = self.reply(
                            &request_id,
                            ControlReply::Permission(PermissionDecision::Deny {
                                message: reason,
                                interrupt: false,
                            }),
                        );
                        return;
                    }
                    if let Some(socket) = remote.socket.clone() {
                        let pending = if request.questions().is_some() {
                            ClaudePending::Question {
                                request_id: request_id.clone(),
                                request: request.clone(),
                            }
                        } else {
                            ClaudePending::Permission {
                                request_id: request_id.clone(),
                                request: request.clone(),
                            }
                        };
                        let weak = self.weak.clone();
                        let generation = self.generation;
                        self.checking_remote_requests.insert(request_id.clone());
                        tokio::spawn(async move {
                            let status =
                                process::check_remote_socket_connected_async(&socket).await;
                            let Some(state) = weak.upgrade() else {
                                return;
                            };
                            let mut state = lock(&state);
                            if state.generation != generation
                                || state.stopping
                                || !state.checking_remote_requests.remove(&request_id)
                            {
                                return;
                            }
                            match status {
                                Ok(()) if state.sandbox_violation.is_none() => {
                                    state.pending.push(pending.clone());
                                    state.emit(ClaudeEvent::Opened(Box::new(pending)));
                                    state.update_status();
                                }
                                Ok(()) => {
                                    let reason = state
                                        .sandbox_violation
                                        .clone()
                                        .unwrap_or_else(|| "Sandbox policy violation".into());
                                    let _ = state.reply(
                                        &request_id,
                                        ControlReply::Permission(PermissionDecision::Deny {
                                            message: reason,
                                            interrupt: false,
                                        }),
                                    );
                                }
                                Err(error) => {
                                    let _ = state.reply(
                                        &request_id,
                                        ControlReply::Permission(PermissionDecision::Deny {
                                            message: error.to_string(),
                                            interrupt: false,
                                        }),
                                    );
                                }
                            }
                        });
                        return;
                    }
                }
                if request.questions().is_some() {
                    ClaudePending::Question {
                        request_id,
                        request: request.clone(),
                    }
                } else {
                    ClaudePending::Permission {
                        request_id,
                        request: request.clone(),
                    }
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
        if let ClaudePending::Permission { request, .. } | ClaudePending::Question { request, .. } =
            &pending
            && let Some(agent) = request.agent_id.as_deref()
            && self.ensure_native_task(agent, None, None, None)
        {
            self.emit(ClaudeEvent::Tasks);
        }
        self.emit(ClaudeEvent::Opened(Box::new(pending)));
        self.update_status();
    }

    // Answering or withdrawing the last prompt resumes whatever still runs.
    pub(super) fn settle(&mut self, request_id: &str) {
        self.pending
            .retain(|pending| pending.request_id() != request_id);
        self.emit(ClaudeEvent::Closed {
            request_id: request_id.to_owned(),
        });
        self.update_status();
    }

    // The main agent's prompts end with its turn, each with the reply the
    // protocol expects; background subagents keep running and keep theirs.
    pub(super) fn close_main_prompts(&mut self) {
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

    pub(super) fn receive_lifecycle(&mut self, lifecycle: &LifecycleFrame) {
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
    pub(super) fn mark_main_turn_running(&mut self) {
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

    pub(super) fn receive_result(&mut self, result: &ResultFrame) {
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
        let mut tasks_changed = false;
        for task in &mut self.tasks {
            if task
                .native_agent
                .as_ref()
                .is_some_and(|native| native.synthetic)
                && matches!(task.status.as_str(), "running" | "pending" | "paused")
            {
                task.status = if interrupted { "stopped" } else { "completed" }.into();
                task.stoppable = false;
                tasks_changed = true;
            }
        }
        if self.prune_tasks() {
            tasks_changed = true;
        }
        if tasks_changed {
            self.emit(ClaudeEvent::Tasks);
        }
        // A background agent still running keeps the agent working; there is
        // no idle in between.
        self.update_status();
        if !matches!(self.status, ClaudeStatus::Idle | ClaudeStatus::Failed)
            && !self.prompts.is_empty()
        {
            self.turn_boundary();
        }
    }

    pub(super) fn turn_boundary(&mut self) {
        self.last_turn_boundary_at = Some(SystemTime::now());
        self.emit(ClaudeEvent::TurnBoundary);
    }

    // Claude's report of what runs: a turn it starts on its own shows as
    // working, and background agents keep it running after the main result.
    pub(super) fn receive_session_state(&mut self, state: &str) {
        self.session_state = Some(state.to_owned());
        if state == "idle" {
            // Claude idles only with an empty queue, so a prompt it queued or
            // started has run; one it has not read yet is newer than this.
            self.prompts.retain(|_, fate| *fate == PromptFate::Written);
        }
        self.update_status();
    }

    pub(super) fn busy(&self) -> bool {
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
    pub(super) fn update_status(&mut self) {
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

    pub(super) fn acknowledge(&mut self, uuid: Option<&str>) {
        if let Some(uuid) = uuid
            && self.unacknowledged.remove(uuid)
        {
            self.acknowledged.insert(uuid);
        }
    }

    /// Pure fail-closed policy gate for every `can_use_tool` request on a remote
    /// Sprites sandbox. Denies any host built-in, non-remote tool, or disallowed
    /// mutating tool before checking socket liveness asynchronously.
    fn check_remote_tool_policy(
        &self,
        request: &CanUseTool,
        remote: &ClaudeRemote,
    ) -> Result<(), String> {
        if let Some(violation) = &self.sandbox_violation {
            return Err(violation.clone());
        }
        if is_forbidden_host_builtin(&request.tool_name) {
            return Err(format!(
                "Forbidden host built-in tool '{}' is denied in Sprites sandboxes",
                request.tool_name
            ));
        }
        if !is_remote_mcp_tool(&request.tool_name, &remote.server_name) {
            return Err(format!(
                "Tool '{}' is outside remote MCP server '{}' and is denied in Sprites sandboxes",
                request.tool_name, remote.server_name
            ));
        }
        if is_mutating_remote_tool(&request.tool_name, &remote.server_name) {
            if remote.read_only {
                return Err(format!(
                    "Mutating remote tool '{}' is denied in read-only Sprites sandboxes",
                    request.tool_name
                ));
            }
            if request.from_subagent() {
                return Err(format!(
                    "Subagents are denied mutating remote tool '{}' in Sprites sandboxes",
                    request.tool_name
                ));
            }
        }
        Ok(())
    }
}
