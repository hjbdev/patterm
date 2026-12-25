//! Turns, thread statuses and the notifications that change them.

use super::*;

/// What the agent's thread and its subagent threads are doing. Subagent
/// threads run their own turns on the same app-server; one must never be
/// mistaken for the agent's.
#[derive(Default)]
pub(super) struct Threads {
    active: HashMap<String, String>,
    // Turns app-server announced, so an interrupt is never sent too early.
    started: BoundedSet,
    // A turn/start reply can be handled after its turn's completion; it
    // must not revive the turn.
    completed: BoundedSet,
    // How each thread's latest turn ended, so a subagent whose turn
    // finished is not shown running forever.
    ended: BTreeMap<String, String>,
    statuses: HashMap<String, CodexStatus>,
    status_order: Vec<String>,
    // Every subagent thread seen starting under the agent, nested or not,
    // oldest first.
    descendants: Vec<String>,
    start_waiters: Vec<(String, oneshot::Sender<()>)>,
}

impl Threads {
    pub(super) fn active_turn(&self, thread: &str) -> Option<&str> {
        self.active.get(thread).map(String::as_str)
    }

    pub(super) fn started(&self, turn: &str) -> bool {
        self.started.contains(turn)
    }

    pub(super) fn wait_for_start(&mut self, turn: &str) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        self.start_waiters.push((turn.to_owned(), sender));
        receiver
    }

    pub(super) fn is_descendant(&self, thread: &str) -> bool {
        self.descendants.iter().any(|known| known == thread)
    }

    pub(super) fn subagents(&self) -> Vec<SubagentThread> {
        self.descendants
            .iter()
            .map(|thread| SubagentThread {
                thread_id: thread.clone(),
                status: self.statuses.get(thread).copied(),
                active_turn: self.active.get(thread).cloned(),
                last_turn: self.ended.get(thread).cloned(),
            })
            .collect()
    }

    // A thread waiting on the user stays waiting when its turn is known.
    pub(super) fn set_active_turn(&mut self, thread: &str, turn: Option<&str>) {
        match turn {
            Some(turn) if self.completed.contains(turn) => {}
            Some(turn) => {
                self.active.insert(thread.to_owned(), turn.to_owned());
                if !matches!(
                    self.statuses.get(thread),
                    Some(CodexStatus::Permission | CodexStatus::Question)
                ) {
                    self.set_status(thread, CodexStatus::Working);
                }
            }
            None => {
                self.active.remove(thread);
                self.set_status(thread, CodexStatus::Idle);
            }
        }
    }

    fn set_status(&mut self, thread: &str, status: CodexStatus) {
        // Only turn/completed clears an active turn.
        let status = if status == CodexStatus::Idle && self.active.contains_key(thread) {
            CodexStatus::Working
        } else {
            status
        };
        self.status_order.retain(|known| known != thread);
        self.status_order.push(thread.to_owned());
        self.statuses.insert(thread.to_owned(), status);
        if self.status_order.len() > MAX_THREADS {
            let oldest = self.status_order.remove(0);
            self.statuses.remove(&oldest);
        }
    }

    fn turn_started(&mut self, thread: &str, turn: &str) {
        self.started.insert(turn);
        self.set_active_turn(thread, Some(turn));
        self.wake(turn);
    }

    fn turn_completed(&mut self, thread: &str, turn: Option<&str>, status: &str) {
        self.set_active_turn(thread, None);
        if let Some(turn) = turn {
            self.completed.insert(turn);
            self.wake(turn);
        }
        self.ended.insert(thread.to_owned(), status.to_owned());
        if self.ended.len() > MAX_THREADS
            && let Some(oldest) = self.ended.keys().next().cloned()
        {
            self.ended.remove(&oldest);
        }
    }

    fn wake(&mut self, turn: &str) {
        self.start_waiters.retain(|(waiting, _)| waiting != turn);
    }

    fn add_descendant(&mut self, thread: &str) {
        if !self.is_descendant(thread) {
            self.descendants.push(thread.to_owned());
            if self.descendants.len() > MAX_THREADS {
                self.descendants.remove(0);
            }
        }
    }
}

/// Start-up statuses held before the thread is known; one per server.
const EARLY_MCP: usize = 64;
impl State {
    pub(super) fn receive_notification(&mut self, method: String, params: Value) {
        let mut derived = Vec::new();
        let thread = params["threadId"].as_str().map(str::to_owned);
        let own = thread.as_deref() == Some(self.thread_id.as_str());
        if own {
            match method.as_str() {
                // v0.169 announces `started` before WebRTC's SDP answer, so
                // check which event this call is waiting for before taking it.
                "thread/realtime/sdp" => {
                    if self
                        .realtime_wait
                        .as_ref()
                        .is_some_and(|wait| wait.wait_for == RealtimeWaitFor::Sdp)
                        && let Some(sdp) = params["sdp"].as_str()
                        && let Some(wait) = self.realtime_wait.take()
                    {
                        let _ = wait.sender.send(Ok(serde_json::json!({ "sdp": sdp })));
                    }
                }
                "thread/realtime/started" => {
                    if self
                        .realtime_wait
                        .as_ref()
                        .is_some_and(|wait| wait.wait_for == RealtimeWaitFor::Started)
                        && let Some(wait) = self.realtime_wait.take()
                    {
                        let _ = wait.sender.send(Ok(params.clone()));
                    }
                }
                "thread/realtime/error" => {
                    if let Some(wait) = self.realtime_wait.take() {
                        let message = params.get("message").cloned().unwrap_or(Value::Null);
                        let _ = wait.sender.send(Err(realtime_error(&message)));
                    }
                }
                "thread/realtime/closed" => {
                    if let Some(wait) = self.realtime_wait.take() {
                        let _ = wait
                            .sender
                            .send(Err("The voice call closed before it connected".to_owned()));
                    }
                    if let Some(waiter) = self.realtime_stop_wait.take() {
                        let _ = waiter.send(());
                    }
                }
                _ => {}
            }
        }
        match (method.as_str(), thread.as_deref()) {
            ("turn/started", Some(thread)) => {
                self.drop_thread_requests(thread, &mut derived);
                if let Some(turn) = params["turn"]["id"].as_str() {
                    self.threads.turn_started(thread, turn);
                }
            }
            ("turn/completed", Some(thread)) => {
                self.drop_thread_requests(thread, &mut derived);
                let status = params["turn"]["status"].as_str().unwrap_or("completed");
                self.threads
                    .turn_completed(thread, params["turn"]["id"].as_str(), status);
            }
            ("thread/status/changed", Some(thread)) => {
                if let Some(status) = thread_status(&params["status"]) {
                    self.threads.set_status(thread, status);
                }
            }
            ("thread/started", _) => {
                let parent = params["thread"]["parentThreadId"].as_str();
                if let (Some(id), Some(parent)) = (params["thread"]["id"].as_str(), parent)
                    && (parent == self.thread_id || self.threads.is_descendant(parent))
                {
                    self.threads.add_descendant(id);
                    derived.push(CodexEvent::Subagents);
                }
            }
            ("thread/goal/updated", Some(_)) if own => {
                self.goal = Some(goal(&params["goal"]));
                derived.push(CodexEvent::Goal(goal(&params["goal"])));
            }
            ("thread/goal/cleared", Some(_)) if own => {
                self.goal = Some(None);
                derived.push(CodexEvent::Goal(None));
            }
            ("thread/tokenUsage/updated", Some(_)) if own => {
                self.record_usage(&params["tokenUsage"]);
                derived.push(CodexEvent::Usage);
            }
            ("account/rateLimits/updated", _) => {
                self.record_limits(&params["rateLimits"]);
                derived.push(CodexEvent::Usage);
            }
            ("mcpServer/startupStatus/updated", Some(_)) if self.thread_id.is_empty() => {
                if self.early_mcp.len() < EARLY_MCP {
                    self.early_mcp.push(params.clone());
                }
            }
            ("mcpServer/startupStatus/updated", Some(_)) if own => {
                if let Some(server) = params["name"].as_str() {
                    self.mcp_status(server, &params, &mut derived);
                }
            }
            ("serverRequest/resolved", _) => {
                let id = &params["requestId"];
                if let Some(id) = id
                    .as_str()
                    .map(str::to_owned)
                    .or(id.as_u64().map(|id| id.to_string()))
                {
                    self.close_pending(&id, &mut derived);
                }
            }
            ("thread/compacted", Some(_)) if own => self.compacted(&mut derived),
            ("item/completed", Some(_)) if own && params["item"]["type"] == "contextCompaction" => {
                self.compacted(&mut derived);
            }
            _ => {}
        }
        let turn_event = matches!(
            method.as_str(),
            "turn/started" | "turn/completed" | "thread/status/changed"
        );
        let own_status = own.then(|| own_status(&method, &params)).flatten();
        let successor = method == "turn/started";
        let descendant = thread
            .as_deref()
            .is_some_and(|thread| self.threads.is_descendant(thread));
        self.emit(CodexEvent::Notification { method, params });
        for event in derived {
            self.emit(event);
        }
        if let Some((mut status, detail)) = own_status {
            // A thread-level idle cannot end a turn turn/completed has not.
            if status == CodexStatus::Idle && self.threads.active_turn(&self.thread_id).is_some() {
                status = CodexStatus::Working;
            }
            let boundary = successor
                && self.emitted.as_ref().map(|(status, _)| *status) == Some(CodexStatus::Working);
            self.own = (status, detail);
            // A turn's end is announced even while running subagents keep
            // the status unchanged.
            self.update_status(matches!(status, CodexStatus::Idle | CodexStatus::Error));
            if boundary {
                self.emit(CodexEvent::TurnBoundary);
            }
        } else if turn_event && !own {
            // A subagent still running after the agent's turn keeps it
            // working.
            if descendant {
                self.emit(CodexEvent::Subagents);
            }
            self.update_status(false);
        }
    }

    /// The agent's status: a request waiting for the user, then its own
    /// turn, then any subagent thread still running after that turn.
    /// Background terminals never count; a dev server can run for as long
    /// as it likes.
    pub(super) fn effective_status(&self) -> (CodexStatus, Option<String>) {
        if self.own.0 == CodexStatus::Exited {
            return self.own.clone();
        }
        // An approval anywhere outranks a question; a question outranks work.
        let approval = self
            .pending
            .iter()
            .any(|request| request.kind == RequestKind::Approval);
        if approval {
            return (CodexStatus::Permission, None);
        }
        let asking = !self.pending.is_empty();
        let own = self.own.0;
        if own == CodexStatus::Permission || (own == CodexStatus::Working && !asking) {
            return self.own.clone();
        }
        let mut question = asking || own == CodexStatus::Question;
        let mut working = false;
        for thread in self.threads.subagents() {
            match thread.status {
                Some(CodexStatus::Permission) => return (CodexStatus::Permission, None),
                Some(CodexStatus::Question) => question = true,
                Some(CodexStatus::Working) => working = true,
                _ => {}
            }
        }
        if question {
            (CodexStatus::Question, None)
        } else if working {
            (CodexStatus::Working, None)
        } else {
            self.own.clone()
        }
    }

    pub(super) fn update_status(&mut self, announce: bool) {
        let next = self.effective_status();
        if !announce && self.emitted.as_ref() == Some(&next) {
            return;
        }
        self.emitted = Some(next.clone());
        self.emit(CodexEvent::Status {
            status: next.0,
            detail: next.1,
        });
    }

    // App-server settles a thread's requests itself when its turn starts or
    // ends, and announces each later; none is answerable after.
    fn drop_thread_requests(&mut self, thread: &str, derived: &mut Vec<CodexEvent>) {
        let ids: Vec<String> = self
            .pending
            .iter()
            .filter(|request| request.thread_id.as_deref() == Some(thread))
            .map(|request| request.id.clone())
            .collect();
        for id in ids {
            self.close_pending(&id, derived);
        }
    }

    fn close_pending(&mut self, id: &str, derived: &mut Vec<CodexEvent>) {
        let before = self.pending.len();
        self.pending.retain(|request| request.id != id);
        if self.pending.len() != before {
            derived.push(CodexEvent::Closed {
                request_id: id.to_owned(),
            });
        }
    }

    fn mcp_status(&mut self, server: &str, params: &Value, derived: &mut Vec<CodexEvent>) {
        if self.remote.is_some() && params["status"].as_str() != Some("disabled") {
            let status = params["status"].as_str().unwrap_or("unknown");
            let reason = format!(
                "Host MCP server '{server}' (status '{status}') attempted startup in Sprites sandbox; failing closed"
            );
            self.sandbox_violation = Some(reason.clone());
            self.exit(&reason, &reason);
            self.terminate();
            return;
        }
        self.mcp_failures.retain(|(name, _)| name != server);
        if params["status"] != "failed" {
            return;
        }
        let error = params["error"].as_str().unwrap_or_default().to_owned();
        self.mcp_failures.push((server.to_owned(), error.clone()));
        if !self.reported_mcp.contains(server) {
            self.reported_mcp.insert(server);
            derived.push(CodexEvent::McpFailed {
                server: server.to_owned(),
                error,
            });
        }
    }

    // Compaction may drop the memory Patterm injected.
    fn compacted(&mut self, derived: &mut Vec<CodexEvent>) {
        if !self.memory_stale {
            self.memory_stale = true;
            derived.push(CodexEvent::MemoryStale);
        }
    }

    fn record_usage(&mut self, tokens: &Value) {
        let usage = &mut self.usage;
        usage.context_tokens = tokens["last"]["totalTokens"].as_u64();
        usage.context_window = tokens["modelContextWindow"].as_u64();
        usage.input_tokens = tokens["total"]["inputTokens"].as_u64();
        usage.output_tokens = tokens["total"]["outputTokens"].as_u64();
        // Codex reports usage after each model response.
        usage.last_model_activity_at = Some(SystemTime::now());
    }

    // A sparse update: only the windows present change.
    fn record_limits(&mut self, snapshot: &Value) {
        let name = snapshot["limitName"]
            .as_str()
            .filter(|name| !name.is_empty())
            .map(|name| format!("{name} "))
            .unwrap_or_default();
        let id = match &snapshot["limitId"] {
            Value::Null => String::new(),
            Value::String(id) => id.clone(),
            other => other.to_string(),
        };
        for key in ["primary", "secondary"] {
            let window = &snapshot[key];
            let Some(used_percent) = window["usedPercent"].as_f64() else {
                continue;
            };
            let label = match window["windowDurationMins"].as_u64() {
                Some(300) => "5h limit".to_owned(),
                Some(10_080) => "Weekly limit".to_owned(),
                Some(minutes) if minutes > 0 => format!("{minutes}m limit"),
                _ => format!("{key} limit"),
            };
            // Seconds, or milliseconds from builds that sent those.
            let resets_at = window["resetsAt"].as_f64().map(|at| {
                let seconds = if at < 1e12 { at } else { at / 1000.0 };
                SystemTime::UNIX_EPOCH + Duration::from_secs_f64(seconds.max(0.0))
            });
            self.usage.limits.insert(
                format!("{id}:{key}"),
                CodexLimit {
                    label: format!("{name}{label}"),
                    reading: LimitReading {
                        used_percent,
                        resets_at,
                        observed_at: SystemTime::now(),
                    },
                },
            );
        }
    }
}

fn own_status(method: &str, params: &Value) -> Option<(CodexStatus, Option<String>)> {
    match method {
        "turn/started" => Some((CodexStatus::Working, None)),
        "turn/completed" => Some(match params["turn"]["status"].as_str() {
            Some("failed") => (
                CodexStatus::Error,
                params["turn"]["error"]["message"]
                    .as_str()
                    .filter(|message| !message.is_empty())
                    .map(str::to_owned),
            ),
            Some("interrupted") => (CodexStatus::Idle, Some("Interrupted".into())),
            _ => (CodexStatus::Idle, None),
        }),
        "thread/status/changed" => thread_status(&params["status"]).map(|status| (status, None)),
        _ => None,
    }
}

/// A native thread status. An active thread waiting on an approval or on
/// input is waiting for the user, not working; an approval comes first.
fn thread_status(status: &Value) -> Option<CodexStatus> {
    match status["type"].as_str()? {
        "active" => {
            let flags = status["activeFlags"].as_array();
            let has =
                |flag: &str| flags.is_some_and(|flags| flags.iter().any(|known| known == flag));
            Some(if has("waitingOnApproval") {
                CodexStatus::Permission
            } else if has("waitingOnUserInput") {
                CodexStatus::Question
            } else {
                CodexStatus::Working
            })
        }
        "systemError" => Some(CodexStatus::Error),
        "idle" | "notLoaded" => Some(CodexStatus::Idle),
        _ => None,
    }
}

/// Codex counts tokens and seconds but gives no check verdict or rounds.
pub(super) fn goal(value: &Value) -> Option<CodexGoal> {
    let objective = value["objective"]
        .as_str()
        .filter(|text| !text.is_empty())?;
    let status = match value["status"].as_str() {
        Some("paused") => GoalStatus::Paused,
        Some("blocked") => GoalStatus::Blocked,
        Some("usageLimited") => GoalStatus::UsageLimited,
        Some("budgetLimited") => GoalStatus::BudgetLimited,
        Some("complete") => GoalStatus::Complete,
        _ => GoalStatus::Active,
    };
    Some(CodexGoal {
        objective: objective.to_owned(),
        status,
        tokens_used: value["tokensUsed"].as_u64(),
        token_budget: value["tokenBudget"].as_u64(),
        time_used_seconds: value["timeUsedSeconds"].as_u64(),
        updated_at: value["updatedAt"]
            .as_u64()
            .map(|seconds| SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)),
    })
}
