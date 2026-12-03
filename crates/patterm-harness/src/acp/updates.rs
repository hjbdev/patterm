//! What agy reports: session updates, tools, permissions and forms.

use super::*;

impl State {
    pub(super) fn receive_permission(&mut self, id: Value, params: &Value) {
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

    pub(super) fn receive_elicitation(&mut self, id: Value, params: &Value) {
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
    pub(super) fn allows_mcp(&self, request: &RequestPermissionRequest) -> bool {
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
    pub(super) fn receive_update(&mut self, params: &Value) -> Option<AcpUpdate> {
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

    pub(super) fn note_model_activity(&mut self) {
        if self.loaded && !self.failed && !self.stopping {
            self.usage.last_model_activity_at = Some(SystemTime::now());
        }
    }

    pub(super) fn assistant_chunk(&mut self, reasoning: bool, content: &ContentBlock, raw: &Value) {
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
    pub(super) fn user_chunk(&mut self, content: &ContentBlock, raw: &Value) -> bool {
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
    pub(super) fn new_assistant_row(&mut self) {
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
    pub(super) fn tool_update(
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
            // Recorded before its row counts, so a tool that starts running
            // is never taken for a command the reply has moved past.
            self.tool_order.push(id.to_owned());
            self.tools.insert(
                id.to_owned(),
                Tool {
                    name: None,
                    kind: None,
                    input: update.raw_input.clone(),
                    status,
                    text: String::new(),
                    row: self.rows + 1,
                },
            );
            if self.tool_order.len() > MAX_TRACKED_TOOLS {
                let oldest = self.tool_order.remove(0);
                self.tools.remove(&oldest);
            }
            self.new_assistant_row();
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
    pub(super) fn refresh_commands(&mut self) {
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

    pub(super) fn tasks(&self) -> Vec<AcpTask> {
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
}

// The text of a tool's raw output, looking inside common wrappers.
pub(super) fn raw_output_text(value: &Value) -> String {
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
pub(super) fn configured_mcp_server<'a>(servers: &'a [Value], name: &str) -> Option<&'a str> {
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
