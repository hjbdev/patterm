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
                for task in tasks {
                    self.enrich_native_task(task);
                }
                self.update_status();
                self.emit(ClaudeEvent::Tasks);
            }
            SystemKind::CompactBoundary { compact_metadata } => {
                // The next request reports the real figure; until then the
                // old context is stale.
                self.usage.context_tokens =
                    compact_metadata.as_ref().and_then(|meta| meta.post_tokens);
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
                    native_agent: None,
                    foreground: false,
                    ambient: false,
                });
                self.tasks.len() - 1
            }
        };
        let mut task = self.tasks.remove(index);
        let task_type = frame
            .task_type
            .as_deref()
            .map(str::trim)
            .filter(|kind| !kind.is_empty());
        if task.native_agent.is_none()
            && is_native_agent_type(task_type, frame.subagent_type.as_deref())
        {
            task.native_agent = Some(ClaudeNativeAgent::default());
        }
        if let Some(native) = &mut task.native_agent {
            if let Some(kind) = task_type {
                native.task_type = Some(kind.to_owned());
            }
            native.readable = native_readable(&frame.task_id, native.task_type.as_deref());
            native.synthetic = false;
            if let Some(depth) = frame.spawn_depth {
                native.spawn_depth = Some(depth);
            }
        }
        let mut label_update: Option<String> = None;
        match kind {
            SystemKind::TaskStarted(_) => {
                if task.native_agent.is_none()
                    && let Some(label) = frame.workflow_name.as_ref().or(frame.description.as_ref())
                {
                    task.label.clone_from(label);
                }
                if let Some(kind) = frame.task_type.as_ref().or(frame.subagent_type.as_ref()) {
                    task.kind = Some(kind.clone());
                }
                task.status = "running".into();
                if let Some(backgrounded) = frame.is_backgrounded {
                    task.foreground = !backgrounded;
                }
                task.ambient |= frame.ambient == Some(true);
                if task.native_agent.is_some() {
                    if let Some(label) =
                        native_label(frame.description.as_deref(), frame.subagent_type.as_deref())
                    {
                        label_update = Some(label);
                    } else if task.label.is_empty() || task.label == "Background task" {
                        task.label = "Agent".into();
                    }
                }
            }
            SystemKind::TaskProgress(_) => {
                // A workflow's progress detail comes from its phases and
                // agents, which the transcript projection follows.
                if task.native_agent.is_some()
                    && matches!(task.label.as_str(), "" | "Background task" | "Agent")
                    && let Some(label) =
                        native_label(frame.description.as_deref(), frame.subagent_type.as_deref())
                {
                    task.label = label;
                }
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
                    if task.native_agent.is_some() {
                        if let Some(label) = native_label(Some(&description), None) {
                            task.label = label;
                        }
                    } else {
                        task.label = description;
                    }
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
        if let Some(label) = label_update {
            task.label = label;
        }
        if task.native_agent.is_some() && matches!(task.label.as_str(), "" | "Background task") {
            task.label = native_label(frame.description.as_deref(), frame.subagent_type.as_deref())
                .unwrap_or_else(|| "Agent".into());
        }
        task.stoppable = matches!(task.status.as_str(), "running" | "pending" | "paused");
        let parent = frame
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|parent| valid_id(parent) && *parent != task.id)
            .map(str::to_owned);
        let tool = frame
            .tool_use_id
            .as_deref()
            .map(str::trim)
            .filter(|tool| valid_id(tool))
            .map(str::to_owned);
        let task_id = task.id.clone();
        let native = task.native_agent.is_some();
        self.tasks.push(task);
        if native {
            if let Some(parent) = parent {
                self.set_native_parent(&task_id, &parent);
            }
            if let Some(tool) = tool {
                self.claim_native_tool(&tool, &task_id);
            }
        } else {
            for child in &mut self.tasks {
                if let Some(agent) = &mut child.native_agent
                    && agent.parent_id.as_deref() == Some(task_id.as_str())
                {
                    agent.parent_id = None;
                }
            }
        }
        self.prune_tasks();
        self.update_status();
        self.emit(ClaudeEvent::Tasks);
    }

    // Bound ordinary and native tasks separately, dropping the oldest
    // finished task in the over-limit kind. Active children always stay.
    pub(super) fn prune_tasks(&mut self) -> bool {
        let mut removed = Vec::new();
        let mut ordinary = self
            .tasks
            .iter()
            .filter(|task| task.native_agent.is_none())
            .count();
        while ordinary > TASK_LIMIT {
            let Some(index) = self
                .tasks
                .iter()
                .position(|task| task.native_agent.is_none() && !task_active(task))
            else {
                break;
            };
            let task = self.tasks.remove(index);
            removed.push(task);
            ordinary -= 1;
        }
        let mut native = self.tasks.len() - ordinary;
        while native > NATIVE_TASK_LIMIT {
            let Some(index) = self
                .tasks
                .iter()
                .position(|task| task.native_agent.is_some() && !task_active(task))
            else {
                break;
            };
            let task = self.tasks.remove(index);
            removed.push(task);
            native -= 1;
        }
        for task in &removed {
            self.drop_ownership_for(task);
        }
        !removed.is_empty()
    }

    fn drop_ownership_for(&mut self, task: &ClaudeTask) {
        let tool_ids = task
            .native_agent
            .as_ref()
            .map(|native| native.tool_ids.as_slice())
            .unwrap_or_default();
        let id = task.id.as_str();
        self.spawn_tool_agent
            .retain(|key, value| value != id && !tool_ids.iter().any(|tool| tool == key));
        // A tool owned by a retained parent stays resolvable for a late
        // child event; entries owned by the evicted task go with it.
        self.tool_owner.retain(|_, value| value != id);
    }

    fn enrich_native_task(&mut self, frame: &BackgroundTask) {
        let Some(id) = frame
            .task_id
            .as_deref()
            .map(str::trim)
            .filter(|id| valid_id(id))
        else {
            return;
        };
        let task_type = frame
            .task_type
            .as_deref()
            .map(str::trim)
            .filter(|kind| !kind.is_empty());
        let Some(index) = self.tasks.iter().position(|task| task.id == id) else {
            return;
        };
        let mut task = self.tasks.remove(index);
        if task.native_agent.is_none()
            && is_native_agent_type(task_type, frame.subagent_type.as_deref())
        {
            task.native_agent = Some(ClaudeNativeAgent::default());
        }
        if let Some(native) = &mut task.native_agent {
            if let Some(kind) = task_type {
                native.task_type = Some(kind.to_owned());
            }
            native.readable = native_readable(id, native.task_type.as_deref());
            native.synthetic = false;
            if matches!(task.label.as_str(), "" | "Background task" | "Agent")
                && let Some(label) =
                    native_label(frame.description.as_deref(), frame.subagent_type.as_deref())
            {
                task.label = label;
            }
        }
        let parent = frame
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|parent| valid_id(parent) && *parent != id)
            .map(str::to_owned);
        let native = task.native_agent.is_some();
        self.tasks.push(task);
        if native && let Some(parent) = parent {
            self.set_native_parent(id, &parent);
        }
    }

    // A message or permission frame proves a native agent exists. Keep a
    // provisional entry until its task events arrive, so foreground agents
    // without a background task still have an identity.
    pub(super) fn ensure_native_task(
        &mut self,
        id: &str,
        description: Option<&str>,
        subagent_type: Option<&str>,
        task_type: Option<&str>,
    ) -> bool {
        if !valid_id(id) {
            return false;
        }
        let Some(index) = self.tasks.iter().position(|task| task.id == id) else {
            self.tasks.push(ClaudeTask {
                id: id.to_owned(),
                label: native_label(description, subagent_type).unwrap_or_else(|| "Agent".into()),
                kind: Some(
                    task_type
                        .map(str::to_owned)
                        .unwrap_or_else(|| "local_agent".into()),
                ),
                status: "running".into(),
                detail: None,
                stoppable: false,
                native_agent: Some(ClaudeNativeAgent {
                    parent_id: None,
                    tool_ids: Vec::new(),
                    readable: native_readable(id, task_type),
                    spawn_depth: None,
                    task_type: task_type.map(str::to_owned),
                    synthetic: true,
                }),
                foreground: false,
                ambient: false,
            });
            self.prune_tasks();
            return true;
        };
        let mut changed = false;
        let task = &mut self.tasks[index];
        if task.native_agent.is_none() {
            task.native_agent = Some(ClaudeNativeAgent {
                readable: native_readable(id, task_type),
                task_type: task_type.map(str::to_owned),
                synthetic: true,
                ..ClaudeNativeAgent::default()
            });
            changed = true;
        }
        if let Some(native) = &mut task.native_agent
            && let Some(kind) = task_type
            && native.task_type.as_deref() != Some(kind)
        {
            native.task_type = Some(kind.to_owned());
            native.readable = native_readable(id, Some(kind));
            changed = true;
        }
        if matches!(task.label.as_str(), "" | "Background task" | "Agent")
            && let Some(label) = native_label(description, subagent_type)
            && task.label != label
        {
            task.label = label;
            changed = true;
        }
        if task.kind.is_none()
            && let Some(kind) = subagent_type.filter(|kind| !kind.is_empty())
        {
            task.kind = Some(kind.to_owned());
            changed = true;
        }
        changed
    }

    pub(super) fn claim_native_tool(&mut self, tool: &str, id: &str) -> bool {
        if !valid_id(tool) || !valid_id(id) {
            return false;
        }
        match self.spawn_tool_agent.get(tool) {
            Some(owner) if owner != id => return false,
            Some(_) => {}
            None => {
                self.spawn_tool_agent.insert(tool, id);
            }
        }
        let mut changed = false;
        if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id)
            && let Some(native) = &mut task.native_agent
            && native.tool_ids.len() < MAX_TOOL_IDS
            && !native.tool_ids.iter().any(|existing| existing == tool)
        {
            native.tool_ids.push(tool.to_owned());
            changed = true;
        }
        changed | self.resolve_native_parent(id)
    }

    pub(super) fn note_tool_owner(&mut self, tool: &str, owner: &str) -> bool {
        if !valid_id(tool) || !valid_id(owner) {
            return false;
        }
        if self.tool_owner.get(tool).is_some() {
            return false;
        }
        self.tool_owner.insert(tool, owner);
        let waiting: Vec<String> = self
            .tasks
            .iter()
            .filter(|task| {
                task.native_agent.as_ref().is_some_and(|native| {
                    native.parent_id.is_none()
                        && native.spawn_depth != Some(1)
                        && native.tool_ids.iter().any(|id| id == tool)
                })
            })
            .map(|task| task.id.clone())
            .collect();
        let mut changed = false;
        for id in waiting {
            changed |= self.resolve_native_parent(&id);
        }
        changed
    }

    fn resolve_native_parent(&mut self, id: &str) -> bool {
        let Some(index) = self.tasks.iter().position(|task| task.id == id) else {
            return false;
        };
        let Some(native) = &self.tasks[index].native_agent else {
            return false;
        };
        if native.parent_id.is_some() || native.spawn_depth == Some(1) {
            return false;
        }
        let parent = native.tool_ids.iter().find_map(|tool| {
            self.tool_owner
                .get(tool)
                .filter(|parent| parent.as_str() != id)
                .cloned()
        });
        let Some(parent) = parent else {
            return false;
        };
        if self.known_non_native(&parent) || self.creates_cycle(id, &parent) {
            return false;
        }
        if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id)
            && let Some(native) = &mut task.native_agent
        {
            native.parent_id = Some(parent);
            return true;
        }
        false
    }

    pub(super) fn set_native_parent(&mut self, id: &str, parent: &str) -> bool {
        if id == parent || !valid_id(parent) || self.known_non_native(parent) {
            return false;
        }
        if self.creates_cycle(id, parent) {
            return false;
        }
        let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) else {
            return false;
        };
        let Some(native) = &mut task.native_agent else {
            return false;
        };
        if native.parent_id.as_deref() == Some(parent) {
            return false;
        }
        native.parent_id = Some(parent.to_owned());
        true
    }

    fn known_non_native(&self, id: &str) -> bool {
        self.tasks
            .iter()
            .any(|task| task.id == id && task.native_agent.is_none())
    }

    fn creates_cycle(&self, id: &str, parent: &str) -> bool {
        let mut cursor = Some(parent.to_owned());
        let mut seen = HashSet::new();
        while let Some(current) = cursor {
            if current == id {
                return true;
            }
            if !seen.insert(current.clone()) {
                return true;
            }
            cursor = self
                .tasks
                .iter()
                .find(|task| task.id == current)
                .and_then(|task| task.native_agent.as_ref())
                .and_then(|native| native.parent_id.clone());
        }
        false
    }

    pub(super) fn observe_assistant_native(&mut self, frame: &AssistantFrame) {
        let agent = frame
            .agent_id
            .as_deref()
            .map(str::trim)
            .filter(|id| valid_id(id));
        let parent_tool = frame
            .parent_tool_use_id
            .as_deref()
            .map(str::trim)
            .filter(|tool| valid_id(tool));
        let mut changed = false;
        if let Some(agent) = agent {
            changed |= self.ensure_native_task(
                agent,
                frame.task_description.as_deref(),
                frame.subagent_type.as_deref(),
                None,
            );
            if let Some(tool) = parent_tool {
                changed |= self.claim_native_tool(tool, agent);
            }
        }
        let owner = agent
            .map(str::to_owned)
            .or_else(|| parent_tool.and_then(|tool| self.spawn_tool_agent.get(tool).cloned()));
        if let Some(owner) = owner {
            for block in &frame.message.content {
                if let ContentBlock::Known(Block::ToolUse { id, name, .. }) = block
                    && matches!(name.as_str(), "Agent" | "Task")
                {
                    changed |= self.note_tool_owner(id, &owner);
                }
            }
        }
        if changed {
            self.emit(ClaudeEvent::Tasks);
        }
    }

    pub(super) fn observe_user_native(&mut self, frame: &UserFrame) {
        let Some(agent) = frame
            .agent_id
            .as_deref()
            .map(str::trim)
            .filter(|id| valid_id(id))
        else {
            return;
        };
        let parent_tool = frame
            .parent_tool_use_id
            .as_deref()
            .map(str::trim)
            .filter(|tool| valid_id(tool));
        let mut changed = self.ensure_native_task(
            agent,
            frame.task_description.as_deref(),
            frame.subagent_type.as_deref(),
            None,
        );
        if let Some(tool) = parent_tool {
            changed |= self.claim_native_tool(tool, agent);
        }
        if changed {
            self.emit(ClaudeEvent::Tasks);
        }
    }

    // Tasks shown as background work: neither a foreground tool nor ambient.
    pub(super) fn background_tasks(&self) -> impl Iterator<Item = &ClaudeTask> {
        self.tasks
            .iter()
            .filter(|task| !task.foreground && !task.ambient)
    }

    // The task list a snapshot carries: background work plus every native
    // agent, including a foreground one, but never ambient housekeeping.
    pub(super) fn snapshot_tasks(&self) -> impl Iterator<Item = &ClaudeTask> {
        self.tasks
            .iter()
            .filter(|task| !task.ambient && (!task.foreground || task.native_agent.is_some()))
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
fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && !value
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
}

const MAX_TOOL_IDS: usize = 64;

fn task_active(task: &ClaudeTask) -> bool {
    matches!(task.status.as_str(), "running" | "pending" | "paused")
}

fn is_native_agent_type(task_type: Option<&str>, subagent_type: Option<&str>) -> bool {
    let subagent_type = subagent_type.map(str::trim).filter(|kind| !kind.is_empty());
    if subagent_type == Some("main-session") {
        return false;
    }
    match task_type.map(str::trim).filter(|kind| !kind.is_empty()) {
        Some("local_agent" | "subagent" | "agent" | "remote_agent" | "in_process_teammate") => true,
        Some(_) => false,
        None => subagent_type.is_some(),
    }
}

fn native_readable(id: &str, task_type: Option<&str>) -> bool {
    crate::claude::projection::is_task_id(id)
        && !matches!(task_type, Some("remote_agent" | "in_process_teammate"))
}

// A sidebar label is its role or short task description, never a prompt or
// result. Keep it on one bounded line even before the server sanitises it.
fn native_label(description: Option<&str>, subagent_type: Option<&str>) -> Option<String> {
    let clean = |text: &str| {
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            return None;
        }
        if line.chars().count() <= 120 {
            return Some(line);
        }
        let mut label: String = line.chars().take(119).collect();
        label.push('…');
        Some(label)
    };
    description
        .and_then(clean)
        .or_else(|| subagent_type.and_then(clean))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state() -> State {
        let (events, _receiver) = mpsc::unbounded_channel();
        State {
            launch: ClaudeLaunch {
                executable: PathBuf::new(),
                cwd: PathBuf::new(),
                env: Vec::new(),
                session_id: Uuid::new_v4(),
                resume: false,
                mcp_config: PathBuf::new(),
                context: String::new(),
                context_file: PathBuf::new(),
                settings: None,
                model: None,
                effort: None,
                auto_approval_managed: false,
                capture: None,
                remote: None,
            },
            weak: Weak::new(),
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
            controls: ClaudeControls {
                model: "default".into(),
                mode: "auto".into(),
                effort: None,
                applied_effort: None,
                models: Vec::new(),
                commands: Vec::new(),
                title: None,
                auto_approval_managed: false,
            },
            title_requests: HashMap::new(),
            tasks: Vec::new(),
            tool_owner: ToolOwners::default(),
            spawn_tool_agent: ToolOwners::default(),
            usage: ClaudeUsage::default(),
            unhandled: BTreeMap::new(),
            sandbox_violation: None,
            checking_remote_requests: HashSet::new(),
        }
    }

    fn native(tool_ids: &[&str]) -> Option<ClaudeNativeAgent> {
        Some(ClaudeNativeAgent {
            parent_id: None,
            tool_ids: tool_ids.iter().map(|id| (*id).to_owned()).collect(),
            readable: true,
            spawn_depth: None,
            task_type: Some("local_agent".into()),
            synthetic: false,
        })
    }

    fn task(id: &str, native_agent: Option<ClaudeNativeAgent>, status: &str) -> ClaudeTask {
        ClaudeTask {
            id: id.into(),
            label: id.into(),
            kind: None,
            status: status.into(),
            detail: None,
            stoppable: matches!(status, "running" | "pending" | "paused"),
            native_agent,
            foreground: false,
            ambient: false,
        }
    }

    #[test]
    fn native_and_ordinary_tasks_keep_separate_bounds_and_active_children() {
        let mut state = test_state();
        for index in 0..(TASK_LIMIT + 5) {
            state
                .tasks
                .push(task(&format!("shell-{index}"), None, "completed"));
            state
                .tasks
                .push(task(&format!("agent-{index}"), native(&[]), "completed"));
        }
        state
            .tasks
            .push(task("agent-active", native(&[]), "running"));
        assert!(state.prune_tasks());
        let ordinary = state
            .tasks
            .iter()
            .filter(|task| task.native_agent.is_none())
            .count();
        let natives = state
            .tasks
            .iter()
            .filter(|task| task.native_agent.is_some())
            .count();
        assert_eq!(ordinary, TASK_LIMIT);
        assert_eq!(natives, TASK_LIMIT + 6);
        assert!(
            state
                .tasks
                .iter()
                .any(|task| task.id == "agent-active" && task.status == "running")
        );
        // A finished native child beyond the native cap is dropped, while an
        // active native child stays and keeps its ownership entries.
        for index in 0..NATIVE_TASK_LIMIT {
            state.tasks.push(task(
                &format!("old-agent-{index}"),
                native(&[]),
                "completed",
            ));
        }
        state
            .tasks
            .push(task("active-first", native(&[]), "running"));
        state
            .spawn_tool_agent
            .insert("spawn-active", "active-first");
        assert!(state.prune_tasks());
        assert!(
            state
                .tasks
                .iter()
                .any(|task| task.id == "active-first" && task.status == "running")
        );
        assert_eq!(
            state
                .tasks
                .iter()
                .filter(|task| task.native_agent.is_some())
                .count(),
            NATIVE_TASK_LIMIT
        );
    }

    #[test]
    fn pruning_tasks_prunes_their_ownership_entries() {
        let mut state = test_state();
        state.tasks.push(task("parent", native(&[]), "running"));
        state
            .tasks
            .push(task("child", native(&["tool-child"]), "completed"));
        state.spawn_tool_agent.insert("tool-child", "child");
        state.tool_owner.insert("tool-child", "parent");
        state.tool_owner.insert("tool-parent", "parent");
        state.tool_owner.insert("tool-orphan", "child");
        for index in 1..NATIVE_TASK_LIMIT {
            state
                .tasks
                .push(task(&format!("filler-{index}"), native(&[]), "completed"));
        }
        assert!(state.prune_tasks());
        assert!(state.tasks.iter().all(|task| task.id != "child"));
        assert!(state.tasks.iter().any(|task| task.id == "parent"));
        assert!(state.spawn_tool_agent.get("tool-child").is_none());
        assert!(state.tool_owner.get("tool-orphan").is_none());
        assert_eq!(
            state.tool_owner.get("tool-child").map(String::as_str),
            Some("parent")
        );
        assert_eq!(
            state.tool_owner.get("tool-parent").map(String::as_str),
            Some("parent")
        );
    }

    #[test]
    fn ensuring_a_native_task_prunes_finished_ones() {
        let mut state = test_state();
        for index in 0..NATIVE_TASK_LIMIT {
            state
                .tasks
                .push(task(&format!("done-{index}"), native(&[]), "completed"));
        }
        assert!(state.ensure_native_task("new-agent", Some("Worker"), None, None));
        assert_eq!(
            state
                .tasks
                .iter()
                .filter(|task| task.native_agent.is_some())
                .count(),
            NATIVE_TASK_LIMIT
        );
        assert!(state.tasks.iter().any(|task| task.id == "new-agent"));
        assert!(state.tasks.iter().all(|task| task.id != "done-0"));
    }

    #[test]
    fn ownership_maps_are_bounded() {
        let mut owners = ToolOwners::default();
        for index in 0..(ToolOwners::CAP + 100) {
            owners.insert(&format!("tool-{index}"), "owner");
        }
        assert_eq!(owners.entries.len(), ToolOwners::CAP);
        assert!(owners.get("tool-0").is_none());
        let newest = format!("tool-{}", ToolOwners::CAP + 99);
        assert_eq!(owners.get(&newest).map(String::as_str), Some("owner"));
    }
}
