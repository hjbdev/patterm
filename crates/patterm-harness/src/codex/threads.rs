//! Turns, thread statuses and the notifications that change them.

use std::collections::{HashSet, VecDeque};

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
    // Immediate native thread parent edges, including edges waiting for
    // their own parent to be verified under this session's root.
    edges: HashMap<String, String>,
    // Only unresolved edges need the reverse index. Once a parent is
    // verified, consume its waiting children in arrival order.
    waiting: HashMap<String, VecDeque<String>>,
    pending_order: VecDeque<String>,
    // Every verified subagent thread under the agent, direct or nested,
    // oldest first.
    descendants: VecDeque<String>,
    descendant_set: HashSet<String>,
    start_waiters: Vec<(String, oneshot::Sender<()>)>,
}

const MAX_DESCENDANTS: usize = 4096;
// Waiting edges are bounded too. Verified descendants keep their edges until
// evicted, so the two budgets together cap the whole graph.
const MAX_PENDING_EDGES: usize = 1024;
#[cfg(test)]
const MAX_EDGES: usize = MAX_DESCENDANTS + MAX_PENDING_EDGES;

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
        self.descendant_set.contains(thread)
    }

    /// Records an immediate parent edge and resolves any waiting chain under
    /// `root`. Returns true when a newly verified descendant was added.
    pub(super) fn note_parent(&mut self, root: &str, thread: &str, parent: &str) -> bool {
        if root.is_empty()
            || thread.is_empty()
            || parent.is_empty()
            || thread == root
            || thread == parent
        {
            return false;
        }
        if self.edges.contains_key(thread) {
            // Conflicting parent evidence is not merged; an existing edge
            // needs no second resolution.
            return false;
        }
        let mut current = parent;
        for _ in 0..256 {
            if current == thread {
                return false;
            }
            if current == root {
                break;
            }
            match self.edges.get(current) {
                Some(next) => current = next,
                None => break,
            }
        }
        self.edges.insert(thread.to_owned(), parent.to_owned());
        if parent != root && !self.is_descendant(parent) {
            self.waiting
                .entry(parent.to_owned())
                .or_default()
                .push_back(thread.to_owned());
            self.pending_order.push_back(thread.to_owned());
            if self.pending_order.len() > MAX_PENDING_EDGES {
                self.evict_pending();
            }
            return false;
        }

        self.add_descendant(thread);
        if let Some(mut queue) = self.waiting.remove(thread) {
            while let Some(child) = queue.pop_front() {
                self.add_descendant(&child);
                if let Some(mut grandchildren) = self.waiting.remove(&child) {
                    queue.append(&mut grandchildren);
                }
            }
            self.pending_order
                .retain(|id| self.edges.contains_key(id) && !self.descendant_set.contains(id));
        }
        true
    }

    fn evict_pending(&mut self) {
        let index = self
            .pending_order
            .iter()
            .position(|id| !self.is_active(id))
            .unwrap_or(0);
        let Some(child) = self.pending_order.remove(index) else {
            return;
        };
        let Some(parent) = self.edges.remove(&child) else {
            return;
        };
        if let Some(siblings) = self.waiting.get_mut(&parent) {
            siblings.retain(|id| id != &child);
            if siblings.is_empty() {
                self.waiting.remove(&parent);
            }
        }
    }

    fn add_descendant(&mut self, thread: &str) {
        if self.descendants.len() >= MAX_DESCENDANTS {
            // Keep active children over old finished ones.
            let evict = self
                .descendants
                .iter()
                .position(|id| !self.is_active(id))
                .unwrap_or(0);
            if let Some(removed) = self.descendants.remove(evict) {
                self.edges.remove(&removed);
                self.descendant_set.remove(&removed);
            }
        }
        self.descendants.push_back(thread.to_owned());
        self.descendant_set.insert(thread.to_owned());
    }

    fn is_active(&self, thread: &str) -> bool {
        self.active.contains_key(thread)
            || matches!(
                self.statuses.get(thread),
                Some(CodexStatus::Working | CodexStatus::Permission | CodexStatus::Question)
            )
    }

    pub(super) fn observe_status(&mut self, thread: &str, status: CodexStatus) {
        if self.is_descendant(thread) {
            self.set_status(thread, status);
        }
    }

    pub(super) fn subagents(&self, root: &str) -> Vec<SubagentThread> {
        self.descendants
            .iter()
            .map(|thread| {
                let parent = self.edges.get(thread).map(String::as_str);
                SubagentThread {
                    thread_id: thread.clone(),
                    parent_native_id: parent.filter(|parent| *parent != root).map(str::to_owned),
                    status: self.statuses.get(thread).copied(),
                    active_turn: self.active.get(thread).cloned(),
                    last_turn: self.ended.get(thread).cloned(),
                }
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
                if let (Some(id), Some(parent)) = (
                    params["thread"]["id"].as_str(),
                    params["thread"]["parentThreadId"].as_str(),
                ) && self.threads.note_parent(&self.thread_id, id, parent)
                {
                    derived.push(CodexEvent::Subagents);
                }
            }
            ("item/started", Some(source)) => {
                for child in spawned_item(&params["item"]) {
                    if self.threads.note_parent(&self.thread_id, &child, source) {
                        derived.push(CodexEvent::Subagents);
                    }
                }
            }
            ("item/completed", Some(source)) => {
                // Collaboration and activity items also name spawned
                // threads. Keep the edge even while its source is waiting
                // to be verified, so a grandchild announced early resolves
                // with its parent.
                for child in spawned_item(&params["item"]) {
                    if self.threads.note_parent(&self.thread_id, &child, source) {
                        derived.push(CodexEvent::Subagents);
                    }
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
        for thread in self.threads.subagents(&self.thread_id) {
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

/// The child threads a native item names as spawned from its thread.
pub(super) fn spawned_item(item: &Value) -> Vec<String> {
    match item["type"].as_str() {
        Some("collabAgentToolCall") if item["tool"] == "spawnAgent" => item["receiverThreadIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|thread| !thread.is_empty())
            .map(str::to_owned)
            .collect(),
        Some("subAgentActivity") => item["agentThreadId"]
            .as_str()
            .filter(|thread| !thread.is_empty())
            .map(|thread| vec![thread.to_owned()])
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// A native thread status. An active thread waiting on an approval or on
/// input is waiting for the user, not working; an approval comes first.
pub(super) fn thread_status(status: &Value) -> Option<CodexStatus> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_edges_are_bounded_and_keep_active_and_recent_chains() {
        let mut threads = Threads::default();
        let total = MAX_EDGES + MAX_PENDING_EDGES * 2;
        for index in 0..total {
            let child = format!("pending-{index}");
            let parent = format!("missing-{index}");
            threads.note_parent("root", &child, &parent);
            assert!(threads.edges.len() <= MAX_EDGES);
            assert!(threads.waiting.len() <= MAX_PENDING_EDGES);
            assert!(threads.pending_order.len() <= MAX_PENDING_EDGES);
        }
        let recent = format!("pending-{}", total - 1);
        assert!(threads.edges.contains_key(&recent));
        assert!(!threads.edges.contains_key("pending-0"));

        // An active waiting child survives pending churn, and its late parent
        // still resolves the whole waiting chain.
        threads.turn_started("active-pending", "turn-active");
        threads.note_parent("root", "active-pending", "late-parent");
        for index in 0..(MAX_PENDING_EDGES * 2) {
            threads.note_parent("root", &format!("more-{index}"), &format!("other-{index}"));
        }
        assert_eq!(
            threads.edges.get("active-pending").map(String::as_str),
            Some("late-parent")
        );
        threads.note_parent("root", "grandchild", "active-pending");
        assert!(threads.note_parent("root", "late-parent", "root"));
        assert!(threads.is_descendant("grandchild"));
        assert!(!threads.waiting.contains_key("late-parent"));
        assert!(!threads.waiting.contains_key("active-pending"));
        assert!(threads.is_descendant("active-pending"));
        assert!(threads.is_descendant("late-parent"));
        let subagents = threads.subagents("root");
        let active = subagents
            .iter()
            .find(|thread| thread.thread_id == "active-pending")
            .expect("active waiting child resolves");
        assert_eq!(active.parent_native_id.as_deref(), Some("late-parent"));
        assert_eq!(active.status, Some(CodexStatus::Working));
        assert_eq!(active.active_turn.as_deref(), Some("turn-active"));
    }

    #[test]
    fn verified_descendants_are_bounded_and_keep_active_children() {
        let mut threads = Threads::default();
        assert!(threads.note_parent("root", "active-child", "root"));
        threads.turn_started("active-child", "turn-child");
        for index in 0..(MAX_DESCENDANTS + 500) {
            let child = format!("child-{index}");
            assert!(threads.note_parent("root", &child, "root"));
        }
        assert!(threads.descendants.len() <= MAX_DESCENDANTS);
        assert!(threads.edges.len() <= MAX_DESCENDANTS + MAX_PENDING_EDGES);
        assert!(threads.waiting.is_empty());
        assert!(threads.pending_order.len() <= MAX_PENDING_EDGES);
        assert!(threads.is_descendant("active-child"));
        assert!(!threads.is_descendant("child-0"));
        let last = format!("child-{}", MAX_DESCENDANTS + 499);
        assert!(threads.is_descendant(&last));
        // A late event on an evicted child is ignored, while the active and
        // newest children keep their state.
        threads.turn_started("child-0", "turn-old");
        threads.turn_started(&last, "turn-new");
        let subagents = threads.subagents("root");
        let active = subagents
            .iter()
            .find(|thread| thread.thread_id == "active-child")
            .expect("active child is retained");
        assert_eq!(active.status, Some(CodexStatus::Working));
        assert_eq!(active.active_turn.as_deref(), Some("turn-child"));
        let newest = subagents
            .iter()
            .find(|thread| thread.thread_id == last)
            .expect("newest child is retained");
        assert_eq!(newest.status, Some(CodexStatus::Working));
        assert_eq!(newest.active_turn.as_deref(), Some("turn-new"));
        assert!(subagents.iter().all(|thread| thread.thread_id != "child-0"));
    }
}
