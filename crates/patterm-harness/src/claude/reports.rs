//! What Claude reports beside its turns: background tasks, usage, limits and model changes.

use super::*;

impl State {
    pub(super) fn receive_system(&mut self, system: &SystemFrame) {
        if let Some(mode) = &system.permission_mode {
            if self.launch.remote.is_some()
                && matches!(mode.as_str(), "bypassPermissions" | "auto" | "dontAsk")
            {
                self.fail_sandbox_policy(format!(
                    "Claude entered disallowed permissionMode '{mode}' in Sprites sandbox"
                ));
                return;
            }
            self.controls.mode = native_mode(mode);
            self.emit(ClaudeEvent::Controls);
        }
        let SystemEvent::Known(kind) = &system.event else {
            if let SystemEvent::Other(value) = &system.event
                && value.get("subtype").and_then(Value::as_str) == Some("init")
                && let Some(remote) = self.launch.remote.clone()
            {
                if let Err(reason) =
                    validate_remote_system_init(value, system.permission_mode.as_deref(), &remote)
                {
                    self.fail_sandbox_policy(reason);
                }
                return;
            }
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

    pub(super) fn receive_task(&mut self, kind: &SystemKind, frame: &TaskFrame) {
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
    pub(super) fn background_tasks(&self) -> impl Iterator<Item = &ClaudeTask> {
        self.tasks
            .iter()
            .filter(|task| !task.foreground && !task.ambient)
    }

    // Background agents keep the agent working after its turn. Background
    // shells and monitors do not: a dev server can run all session.
    pub(super) fn background_agent_count(&self) -> usize {
        self.background_agent_level.unwrap_or_else(|| {
            self.background_tasks()
                .filter(|task| task.kind.as_deref() == Some("local_agent") && task.stoppable)
                .count()
        })
    }

    pub(super) fn count_unhandled(&mut self, kind: String) {
        if self.unhandled.len() < 100 || self.unhandled.contains_key(&kind) {
            *self.unhandled.entry(kind).or_default() += 1;
        }
    }

    pub(super) fn record_context(&mut self, usage: &Usage) {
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

    pub(super) fn record_result_usage(&mut self, result: &ResultFrame) {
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

    pub(super) fn record_rate_limit(&mut self, info: &RateLimitInfo) {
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

    pub(super) fn record_limit_window(&mut self, kind: String, window: &RateLimitWindow) {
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
    pub(super) fn follow_model_command(&mut self, content: &str) {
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

    pub(super) fn fail_sandbox_policy(&mut self, reason: String) {
        self.sandbox_violation = Some(reason.clone());
        if let Some(child) = &self.child {
            child.terminate();
        }
        self.status_detail = Some(reason.clone());
        self.end_process(true, Some(reason));
    }
}

/// Validates Claude's `system` `init` frame for a remote Sprites sandbox:
/// zero forbidden/unexpected host tools, no bypass permission mode, and the
/// sole expected remote MCP server connected.
pub(super) fn validate_remote_system_init(
    init: &Value,
    permission_mode: Option<&str>,
    remote: &ClaudeRemote,
) -> Result<(), String> {
    let mode = permission_mode.or_else(|| init.get("permissionMode").and_then(Value::as_str));
    if let Some(mode) = mode
        && matches!(mode, "bypassPermissions" | "auto" | "dontAsk")
    {
        return Err(format!(
            "FAIL-CLOSED: Claude reported disallowed permissionMode '{mode}' in Sprites sandbox"
        ));
    }
    let tools = init.get("tools").and_then(Value::as_array).ok_or_else(|| {
        "FAIL-CLOSED: Claude system init omitted tools array; refusing unverified sandbox"
            .to_owned()
    })?;
    for entry in tools {
        let Some(tool) = entry.as_str() else {
            return Err("FAIL-CLOSED: non-string tool entry in Claude system init".to_owned());
        };
        if is_forbidden_host_builtin(tool) {
            return Err(format!(
                "FAIL-CLOSED: forbidden host built-in tool '{tool}' appeared in Claude system init"
            ));
        }
        if !is_remote_mcp_tool(tool, &remote.server_name) {
            return Err(format!(
                "FAIL-CLOSED: unexpected tool '{tool}' outside remote MCP server '{}' in Claude system init",
                remote.server_name
            ));
        }
        if remote.read_only && is_mutating_remote_tool(tool, &remote.server_name) {
            return Err(format!(
                "FAIL-CLOSED: mutating remote tool '{tool}' appeared in read-only Sprites sandbox"
            ));
        }
    }
    let mcp_servers = init
        .get("mcp_servers")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            "FAIL-CLOSED: Claude system init omitted mcp_servers; refusing unverified sandbox"
                .to_owned()
        })?;
    let mut remote_connected = false;
    for server in mcp_servers {
        let name = server
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let status = server
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if name != remote.server_name {
            return Err(format!(
                "FAIL-CLOSED: unexpected MCP server '{name}' loaded in Sprites sandbox (only '{}' allowed)",
                remote.server_name
            ));
        }
        if status == "connected" {
            remote_connected = true;
        } else {
            return Err(format!(
                "FAIL-CLOSED: remote MCP server '{}' is '{status}' instead of connected",
                remote.server_name
            ));
        }
    }
    if !remote_connected {
        return Err(format!(
            "FAIL-CLOSED: remote MCP server '{}' missing from Claude system init",
            remote.server_name
        ));
    }
    Ok(())
}

// Claude reports manual mode under its older name.
pub(super) fn native_mode(mode: &str) -> String {
    if mode == "default" {
        "manual".into()
    } else {
        mode.to_owned()
    }
}

// The listed model a reported name means: the default, an exact value or
// display name, or else the longest one the name starts with, as in
// "sonnet 5 (claude-sonnet-5)".
pub(super) fn match_model<'a>(models: &'a [Value], name: &str) -> Option<&'a Value> {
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
pub(super) fn strip_ansi(text: &str) -> String {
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
